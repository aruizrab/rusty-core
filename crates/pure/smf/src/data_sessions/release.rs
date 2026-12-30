//! Releases a data session (TS 23.502 §4.3.4.2, TS 24.501 §6.3.3 and §6.4.3).

use core::time::Duration;

use rusty_core_codec::{
    nas::sm::{ReleaseCommand, SmCause, Transaction},
    ngap::{Cause, CauseNas, CauseRadioNetwork, ReleaseCommandTransfer},
    sbi::{
        Request,
        namf::{self, N1N2MessageTransfer},
        nsmf::{self, SmContextRef, ToGnb, Updated},
    },
};
use rusty_core_node::Ctx;
use serde::{Deserialize, Serialize};

use super::{
    Asker, DataSession, End, Stage,
    open::{MAX_TRIES, RETRY_AFTER},
};
use crate::{Command, Event, Smf, policy::Refusal};

/// T3592 (TS 24.501 §10.3).
const PHONE_TIMEOUT: Duration = Duration::from_secs(16);
/// At this expiry the SMF gives up, instead of sending the command again
/// (TS 24.501 §6.3.3.5 a).
const LAST_EXPIRY: u8 = 5;

/// A release that is under way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Release {
    /// The request of the phone, or `None` if the network releases the session.
    transaction: Option<Transaction>,
    cause: SmCause,
    /// Whether the phone still has to say that it is done.
    phone: bool,
    /// The same for the gNB.
    gnb: bool,
    expiries: u8,
    /// How often the AMF had no time to send this, or the phone moved.
    #[serde(default)]
    refusals: u8,
    /// Whether it had none the last time, so that nobody was told.
    #[serde(default)]
    is_refused: bool,
}

impl Release {
    const fn new(transaction: Option<Transaction>, cause: SmCause) -> Self {
        Self {
            transaction,
            cause,
            phone: true,
            gnb: true,
            expiries: 0,
            refusals: 0,
            is_refused: false,
        }
    }

    /// Another gNB has the session now.
    pub(super) const fn moves(&mut self) {
        self.gnb = true;
    }
}

impl DataSession {
    /// What the phone and the gNB have to be told, if they are not done yet.
    fn release_messages(&self) -> Updated {
        let Stage::Releasing(release) = &self.stage else {
            return Updated::default();
        };
        let Release {
            transaction, cause, ..
        } = *release;
        let command = ReleaseCommand {
            cause,
            back_off: None,
        };
        let nas = release.phone.then(|| self.message(transaction, command));
        let gnb = release.gnb.then(|| {
            let cause = if cause == SmCause::RegularDeactivation {
                Cause::Nas(CauseNas::NormalRelease)
            } else {
                Cause::RadioNetwork(CauseRadioNetwork::ReleaseDueTo5gcGeneratedReason)
            };
            // Never fails.
            let transfer = ReleaseCommandTransfer { cause }.encode().ok()?;
            Some(ToGnb::Release(transfer))
        });
        Updated {
            nas: nas.flatten(),
            gnb: gnb.flatten(),
        }
    }
}

impl Smf {
    /// The phone wants to release its session (TS 24.501 §6.4.3.3).
    pub(super) fn release_requested(
        &mut self,
        id: SmContextRef,
        update: Asker,
        transaction: Option<Transaction>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let release = Release {
            gnb: self.is_at_gnb(id),
            ..Release::new(transaction, SmCause::RegularDeactivation)
        };
        let messages = self.release_data_session(id, release, ctx);
        self.answer_update(update, Ok(messages), ctx);
    }

    fn is_at_gnb(&self, id: SmContextRef) -> bool {
        let session = self.data_sessions.contexts.get(&id);
        session.is_some_and(|session| session.stage.is_at_gnb())
    }

    /// The phone does not have the session, but the gNB may.
    pub(super) fn release_at_gnb(
        &mut self,
        id: SmContextRef,
        update: Asker,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let release = Release {
            phone: false,
            ..Release::new(None, SmCause::NetworkFailure)
        };
        let is_at_gnb = self.is_at_gnb(id);
        let messages = self.release_data_session(id, release, ctx);
        if !is_at_gnb {
            return self.gnb_released(id, update, ctx);
        }
        self.answer_update(update, Ok(messages), ctx);
    }

    /// The network cannot keep a session that the phone or the gNB may already have.
    pub(super) fn release_from_network(
        &mut self,
        id: SmContextRef,
        cause: SmCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.release_everywhere(id, cause, self.is_at_gnb(id), ctx);
    }

    /// The same, but the gNB of the phone did not take the session.
    pub(super) fn release_without_gnb(
        &mut self,
        id: SmContextRef,
        cause: SmCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.release_everywhere(id, cause, false, ctx);
    }

    fn release_everywhere(
        &mut self,
        id: SmContextRef,
        cause: SmCause,
        gnb: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let release = Release {
            gnb,
            ..Release::new(None, cause)
        };
        let messages = self.release_data_session(id, release, ctx);
        self.send_release(id, messages, ctx);
    }

    /// The AMF wants a session to end that the phone may have (TS 29.502 §5.2.2.3.12). The answer
    /// says what to tell the phone and the gNB (TS 23.502 §4.3.4.2, step 3d).
    pub(super) fn release_for_amf(
        &mut self,
        id: SmContextRef,
        update: Asker,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get(&id);
        let is_offered = session.is_some_and(|session| session.stage.is_offered());
        if is_offered {
            // Which cause the phone gets is our choice (TS 24.501 §6.3.3.2). It learns from the
            // AMF that it lost the slice.
            return self.release_requested(id, update, None, ctx);
        }
        // If the release is under way, the AMF asks again after a registration, during which it could
        // tell nobody (TS 29.518 §5.2.2.3.1.2).
        let messages = session.map_or_else(Updated::default, DataSession::release_messages);
        self.answer_update(update, Ok(messages), ctx);
        self.end_unless_released(id, SmCause::RequestRejectedUnspecified, ctx);
    }

    /// Ends a session that the phone does not have yet, unless it ends already.
    fn end_unless_released(&mut self, id: SmContextRef, cause: SmCause, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        match session.map(|session| &session.stage) {
            Some(Stage::Checking { .. } | Stage::Authorizing { .. } | Stage::Charging { .. }) => {
                let error = nsmf::Error::SystemFailure;
                self.refuse(id, Refusal::new(error, cause), ctx);
            }
            Some(Stage::Creating { .. } | Stage::Waiting { .. } | Stage::Postponed(_)) => {
                self.reject_late(id, cause, ctx);
            }
            _ => {}
        }
    }

    /// The operator wants a session to end, whatever the phone does with it.
    pub(crate) fn commanded(&mut self, command: Command, ctx: &mut Ctx<'_, Self>) {
        let Command::ReleaseSession {
            supi,
            session,
            cause,
        } = command;
        let of_phone = self.data_sessions.by_phone.get(&supi);
        let id = of_phone.and_then(|sessions| sessions.get(&session));
        let found = id.and_then(|id| Some((*id, self.data_sessions.contexts.get(id)?)));
        let Some((id, _)) = found else {
            return ctx.emit(|| Event::NothingToRelease { supi, session });
        };
        self.end_session(id, cause, ctx);
    }

    /// The network ends a session, however far it is.
    pub(super) fn end_session(
        &mut self,
        id: SmContextRef,
        cause: SmCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(data) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        // TS 24.501 §6.4.1.4.1 has no such cause for a session that never was.
        let refusal = if cause == SmCause::RegularDeactivation {
            SmCause::RequestRejectedUnspecified
        } else {
            cause
        };
        if data.stage.is_offered() {
            self.release_from_network(id, cause, ctx);
        } else {
            self.end_unless_released(id, refusal, ctx);
        }
    }

    /// Starts a release, and returns what to send. It frees the user plane first
    /// (TS 23.502 §4.3.4.2, step 2).
    fn release_data_session(
        &mut self,
        id: SmContextRef,
        release: Release,
        ctx: &mut Ctx<'_, Self>,
    ) -> Updated {
        self.drop_user_plane(id, ctx);
        let session = self.data_sessions.contexts.get(&id);
        // A phone that moved needs its connection to hear of the release.
        let updates = session.map(|session| session.stage.updates());
        for (update, switch) in updates.into_iter().flatten() {
            let session = self.data_sessions.contexts.get(&id);
            let gnb = switch.and_then(|switch| session?.path_switched(switch));
            self.answer_update(update, Ok(Updated { nas: None, gnb }), ctx);
        }
        self.enter(id, Stage::Releasing(release), Some(PHONE_TIMEOUT), ctx);
        let session = self.data_sessions.contexts.get(&id);
        session.map_or_else(Updated::default, DataSession::release_messages)
    }

    /// Has the AMF tell the phone and the gNB. A phone that is not connected does not need
    /// it, because it finds out when it comes back (TS 23.502 §4.3.4.2, step 3b).
    fn send_release(&mut self, id: SmContextRef, messages: Updated, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let amf = session.amf;
        let Updated { nas, gnb } = messages;
        let operation = N1N2MessageTransfer {
            supi: session.supi,
            session: session.session,
            context: id,
            slice: session.slice,
            nas,
            gnb,
            skip_if_idle: true,
            notify: None,
            recovery_time: self.recovery_time,
        };
        let request = |id| namf::Message::N1N2MessageTransfer(Request { id, operation }).into();
        self.ask(id, amf, request, ctx);
    }

    /// Whether a release with this transaction is under way.
    pub(super) fn is_releasing(&self, id: SmContextRef, of: Option<Transaction>) -> bool {
        let session = self.data_sessions.contexts.get(&id);
        let stage = session.map(|session| &session.stage);
        matches!(stage, Some(Stage::Releasing(Release { transaction, .. })) if *transaction == of)
    }

    pub(super) fn phone_released(
        &mut self,
        id: SmContextRef,
        update: Asker,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.released_by(id, update, |release| release.phone = false, ctx);
    }

    pub(super) fn gnb_released(
        &mut self,
        id: SmContextRef,
        update: Asker,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.released_by(id, update, |release| release.gnb = false, ctx);
    }

    /// Ends the session once nobody has it any more.
    fn released_by(
        &mut self,
        id: SmContextRef,
        update: Asker,
        note: impl FnOnce(&mut Release),
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.answer_update(update, Ok(Updated::default()), ctx);
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(Stage::Releasing(release)) = session.map(|session| &mut session.stage) {
            note(release);
            if !release.phone && !release.gnb {
                self.close(id, End::Released, ctx);
            } else if !release.phone && release.is_refused {
                // The phone can open the session again now, so the gNB should not have it any more.
                self.release_is_late(id, ctx);
            }
        }
    }

    /// The AMF has no time, because the phone registers for example. It is asked again soon (TS 23.502
    /// §4.2.3.3, step 3b), but not for ever. The same if the phone moved to another gNB meanwhile
    /// (§4.9.1.2.1).
    pub(super) fn tell_of_release_soon(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let Some(Stage::Releasing(mut release)) = session.map(|session| session.stage.clone())
        else {
            return;
        };
        if release.refusals < MAX_TRIES {
            release.refusals += 1;
            release.is_refused = true;
            self.enter(id, Stage::Releasing(release), Some(RETRY_AFTER), ctx);
        }
    }

    /// Sends again what was not answered, until it is no use any more. A gNB alone does not
    /// get another chance.
    pub(super) fn release_is_late(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let Stage::Releasing(mut release) = session.stage else {
            return;
        };
        // T3592 only runs once the command is sent.
        if !core::mem::take(&mut release.is_refused) {
            release.expiries += 1;
            if !release.phone || release.expiries >= LAST_EXPIRY {
                return self.close(id, End::Released, ctx);
            }
        }
        self.enter(id, Stage::Releasing(release), Some(PHONE_TIMEOUT), ctx);
        let session = self.data_sessions.contexts.get(&id);
        let messages = session.map_or_else(Updated::default, DataSession::release_messages);
        self.send_release(id, messages, ctx);
    }
}
