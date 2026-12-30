//! A tunnel through the UPF for the packets that a phone left behind at its old gNB, if that one
//! does not reach the new one (TS 23.502 §4.9.1.3.2, step 11, indirect forwarding).
//!
//! A handover does not depend on it. If the UPF refuses or takes too long, the phone goes without
//! those packets, and nothing else of the session waits for the tunnel.

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    ngap::{self, HandoverCommandTransfer},
    pfcp::{CreatedPdr, Seid, Tunnel},
    sbi::nsmf::{Error, SmContextRef, ToGnb, Updated},
};
use rusty_core_node::{Ctx, TimerId};
use rusty_core_types::Qfi;
use serde::{Deserialize, Serialize};

use super::{Asker, DataSession, NotUpdated, handover::refused};
use crate::{Event, NotForwarded, Smf, Timer, rules};

/// How long a handover waits for the UPF. Our choice: longer than it takes to repeat a lost request
/// (`ANSWER_TIMEOUT` of the delivery), and shorter than the second after which our AMF gives up.
const LONGEST_WAIT: Duration = Duration::from_millis(700);
/// How long the UPF keeps the tunnel. Our choice: longer than a handover and what the old gNB sends
/// after it. Ours takes 15 s at most.
const LIFETIME: Duration = Duration::from_secs(30);

/// The tunnel of a session from its old gNB to the new one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Relay {
    stage: RelayStage,
    /// While the AMF waits for an answer, or until the tunnel has to go.
    timer: Option<TimerId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum RelayStage {
    /// The UPF was asked for it.
    Creating {
        /// The request of the AMF that waits for it, with the flows whose packets the new gNB wants.
        /// `None` if the handover went on or ended without.
        waiting: Option<(Asker, Vec<Qfi>)>,
        /// Whether the UPF has one from the handover before, which this one replaces.
        has_old: bool,
    },
    Ready,
    /// The UPF was asked to remove it.
    Removing,
}

/// The answer with what the old gNB is told. Encoding it never fails with what a gNB listed.
pub(super) fn commanded(command: &HandoverCommandTransfer) -> Result<Updated, NotUpdated> {
    let command = command
        .encode()
        .map_err(|_| refused(Error::SystemFailure))?;
    Ok(Updated {
        nas: None,
        gnb: Some(ToGnb::HandOver(command)),
    })
}

impl Smf {
    /// Tells the AMF how the phone can move.
    fn answer_with_tunnel(
        &mut self,
        (update, flows): (Asker, Vec<Qfi>),
        tunnel: Option<ngap::Tunnel>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let command = HandoverCommandTransfer {
            forwarding: tunnel,
            flows: tunnel.map_or_default(|_| flows),
            bearers: Vec::new(),
        };
        self.answer_update(update, commanded(&command), ctx);
    }

    /// Asks the UPF for a tunnel to that one of the new gNB. The AMF gets its answer once the UPF
    /// has answered, or after a while. Returns whether that is possible.
    pub(super) fn relay(
        &mut self,
        id: SmContextRef,
        update: Asker,
        (there, flows): (Tunnel, &[Qfi]),
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return false;
        };
        let Some(seid) = session.user_plane else {
            self.does_not_forward(id, NotForwarded::Busy, ctx);
            return false;
        };
        // One from the handover before is of no use any more.
        let has_old = match session.relay.as_ref().map(|relay| &relay.stage) {
            None => false,
            Some(RelayStage::Ready) => true,
            // The UPF is slow, so it is no use to wait.
            Some(RelayStage::Creating { .. } | RelayStage::Removing) => {
                self.does_not_forward(id, NotForwarded::Busy, ctx);
                return false;
            }
        };
        let request = rules::relay(there, has_old);
        if self.change_relay(seid, request, ctx).is_err() {
            self.does_not_forward(id, NotForwarded::Busy, ctx);
            return false;
        }
        let relay = Relay {
            stage: RelayStage::Creating {
                waiting: Some((update, flows.to_vec())),
                has_old,
            },
            timer: Some(ctx.set_timer(LONGEST_WAIT, Timer::Relay(id))),
        };
        self.set_relay(id, Some(relay), ctx);
        true
    }

    /// The phone moves without the packets that it left behind.
    pub(super) fn does_not_forward(
        &self,
        id: SmContextRef,
        reason: NotForwarded,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(data) = self.data_sessions.contexts.get(&id) {
            let (supi, session) = (data.supi, data.session);
            ctx.emit(|| Event::NotForwarded {
                supi,
                session,
                reason,
            });
        }
    }

    /// Notes how far the tunnel is. The timer of the one before is of no use any more.
    fn set_relay(&mut self, id: SmContextRef, relay: Option<Relay>, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let old = core::mem::replace(&mut session.relay, relay.map(Box::new));
        if let Some(timer) = old.and_then(|old| old.timer) {
            ctx.cancel_timer(timer);
        }
    }

    /// The UPF answered a change of the tunnel. `created` is absent if it refused. Then it still has
    /// what it had (TS 29.244 §6.3.3.3).
    pub(crate) fn relay_answered(
        &mut self,
        seid: Seid,
        created: Option<&[CreatedPdr]>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let plane = self.data_sessions.user_planes.get(&seid);
        let Some(id) = plane.and_then(|plane| plane.context) else {
            return;
        };
        let session = self.data_sessions.contexts.get_mut(&id);
        let Some(relay) = session.and_then(|session| session.relay.as_mut()) else {
            return;
        };
        let (waiting, has_tunnel, is_late) = match &mut relay.stage {
            RelayStage::Creating { waiting, has_old } => {
                let waiting = waiting.take();
                let is_late = waiting.is_none();
                (waiting, created.is_some() || *has_old, is_late)
            }
            RelayStage::Removing => (None, created.is_none(), false),
            RelayStage::Ready => return,
        };
        let ready = has_tunnel.then(|| Relay {
            stage: RelayStage::Ready,
            timer: Some(ctx.set_timer(LIFETIME, Timer::Relay(id))),
        });
        self.set_relay(id, ready, ctx);
        if let Some(waiting) = waiting {
            let tunnel = created.and_then(rules::relay_tunnel);
            if tunnel.is_none() {
                let reason = match created {
                    None => NotForwarded::Refused,
                    Some(_) => NotForwarded::Unusable,
                };
                self.does_not_forward(id, reason, ctx);
            }
            self.answer_with_tunnel(waiting, tunnel, ctx);
        }
        if is_late {
            self.relay_not_needed(id, ctx);
        }
    }

    /// The UPF takes too long, or the old gNB sends nothing any more (TS 23.502 §4.9.1.3.3, step 15).
    pub(crate) fn relay_expired(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let stage = session.and_then(|session| Some(&session.relay.as_ref()?.stage));
        if matches!(stage, Some(RelayStage::Creating { .. })) {
            self.does_not_forward(id, NotForwarded::TooSlow, ctx);
        }
        self.relay_not_needed(id, ctx);
    }

    /// Nobody waits for the tunnel or uses it any more. While it is there, the new gNB can send as the
    /// phone, so it goes as soon as possible.
    pub(super) fn relay_not_needed(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get_mut(&id);
        let Some(relay) = session.and_then(|session| session.relay.as_mut()) else {
            return;
        };
        match &mut relay.stage {
            RelayStage::Creating { waiting, .. } => {
                let waiting = waiting.take();
                if let Some(timer) = relay.timer.take() {
                    ctx.cancel_timer(timer);
                }
                if let Some(waiting) = waiting {
                    self.answer_with_tunnel(waiting, None, ctx);
                }
            }
            RelayStage::Ready => self.remove_relay(id, ctx),
            RelayStage::Removing => {}
        }
    }

    fn remove_relay(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let Some(seid) = session.and_then(|session| session.user_plane) else {
            return;
        };
        // Without an association, the UPF has nothing of the session any more.
        let is_asked = self.change_relay(seid, rules::end_relay(), ctx).is_ok();
        let removing = is_asked.then_some(Relay {
            stage: RelayStage::Removing,
            timer: None,
        });
        self.set_relay(id, removing, ctx);
    }
}

impl Smf {
    /// Forgets the tunnel between the gNBs of a session. If a handover waits for it, it fails.
    pub(super) fn relay_lost(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get_mut(&id);
        if let Some(update) = session.and_then(|session| session.end_relay(ctx)) {
            self.answer_update(update, Err(refused(Error::UpfNotResponding)), ctx);
        }
    }
}

impl DataSession {
    /// Forgets the tunnel between the gNBs, because the UPF has nothing of the session any more.
    /// Returns the update that waited for it.
    #[must_use]
    fn end_relay(&mut self, ctx: &mut Ctx<'_, Smf>) -> Option<Asker> {
        let relay = self.relay.take()?;
        if let Some(timer) = relay.timer {
            ctx.cancel_timer(timer);
        }
        match relay.stage {
            RelayStage::Creating { waiting, .. } => waiting.map(|(update, _)| update),
            RelayStage::Ready | RelayStage::Removing => None,
        }
    }
}
