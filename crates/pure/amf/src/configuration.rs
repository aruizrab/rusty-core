//! Tells registered phones that they get other slices from now on (TS 24.501 §5.4.4, TS 23.501
//! §5.15.5.2.2), and ends their sessions in the slices that they lose.
//!
//! A phone without a connection learns it when it comes back.

use alloc::{boxed::Box, collections::BTreeSet, vec, vec::Vec};

use rusty_core_codec::{
    nas::{ConfigurationUpdateCommand, RefusedSlice},
    ngap::{AmfUeNgapId, Cause, CauseNas},
    sbi::{SubscribedSlices, nsmf},
};
use rusty_core_node::{Ctx, TimerId};
use rusty_core_types::{PduSessionId, Snssai, Supi, Tai};
use serde::{Deserialize, Serialize};

use crate::{
    Amf, Event, Timer,
    phones::Reach,
    slices,
    waiting::{LAST_EXPIRY, PHONE_TIMEOUT},
};

/// What decides the slices of a registered phone, besides which slices there are. It is kept only
/// if there is an NSSF, because only that changes them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entitlement {
    /// Those that the phone wants: what it asked for last, and before that, what it was refused and
    /// may not ask for at the moment. At most [`SubscribedSlices::MAX_ALLOWED`].
    pub wanted: Vec<Snssai>,
    /// Those that it may use.
    pub subscribed: SubscribedSlices,
    /// Its registration area, as the network told it last.
    pub area: Tai,
    /// Whether the phone may have other slices or another area than it was told last, because it
    /// has not confirmed them.
    pub is_in_doubt: bool,
}

/// Other slices for a phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct NewSlices {
    /// Where the phone is.
    area: Tai,
    /// Whether that can be outside of what the phone knows as its registration area.
    names_area: bool,
    /// Empty if the AMF has none for the phone, which has to register again then.
    allowed: Vec<Snssai>,
    refused: Vec<RefusedSlice>,
}

/// A change that the phone has not confirmed yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SliceChange {
    slices: NewSlices,
    /// T3555.
    timer: TimerId,
    expiries: u8,
}

impl NewSlices {
    fn command(&self) -> ConfigurationUpdateCommand {
        if self.allowed.is_empty() {
            // Without any other content (§5.4.4.2).
            return ConfigurationUpdateCommand {
                acknowledge: true,
                register: true,
                ..ConfigurationUpdateCommand::default()
            };
        }
        ConfigurationUpdateCommand {
            acknowledge: true,
            register: false,
            // Without this, the phone would relate the refusals to the area that it left (TS 24.501
            // §4.6.2.2).
            tracking_areas: self.names_area.then(|| vec![self.area]),
            allowed_slices: Some(self.allowed.clone()),
            refused_slices: self.refused.clone(),
        }
    }
}

impl Amf {
    /// Tells all connected phones what changed for them.
    pub(crate) fn update_slices_of_all(&mut self, ctx: &mut Ctx<'_, Self>) {
        for id in self.phones.with_entitlement() {
            self.update_slices(id, ctx);
        }
    }

    /// Tells a phone which slices it gets now, if they are not the ones that it has. If it is
    /// busy with something else, this happens again after that.
    pub(crate) fn update_slices(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        // An answer does not say to which command it belongs, so there is one at a time.
        let is_changing = (self.phones.slice_change(id)).is_none_or(|change| change.is_some());
        if is_changing || !self.can_be_told(id) {
            return;
        }
        let Some(slices) = self.new_slices(id) else {
            return;
        };
        self.send_with_slices(id, slices.command(), &slices.allowed, ctx);
        // Without a count for that, the connection ends.
        if self.phones.is_released(id) {
            return;
        }
        if let Some(change) = self.phones.slice_change(id) {
            *change = Some(Box::new(SliceChange {
                slices,
                timer: start_timer(id, ctx),
                expiries: 0,
            }));
        }
    }

    /// Whether the phone listens to such a command at the moment.
    fn can_be_told(&self, id: AmfUeNgapId) -> bool {
        let supi = self.phones.supi(id);
        supi.is_some_and(|supi| self.phones.reach(supi) == Reach::Registered(id))
            // What is left is for new keys.
            && !self.phones.saves_counts(id)
    }

    /// The slices that a registered phone would get now (TS 23.501 §5.15.5.2.1), if they are not
    /// the ones that it has.
    fn new_slices(&mut self, id: AmfUeNgapId) -> Option<NewSlices> {
        let area = self.phones.connection(id)?.tracking_area;
        if !self.availability.is_known(area.tac) {
            // The NSSF can have chosen others for the phone than those that the AMF would.
            return None;
        }
        let available = self.slices_at(id);
        let in_network = &self.config.slices;
        let entitlement = self.phones.entitlement(id)?;
        let Entitlement {
            wanted,
            subscribed,
            area: known_area,
            is_in_doubt,
        } = entitlement;
        let is_in_doubt = *is_in_doubt;
        let names_area = is_in_doubt || *known_area != area;
        let allowed = subscribed.select(wanted, &available);
        let refused = slices::refused(
            wanted,
            &slices::in_network(subscribed, in_network),
            &available,
        );
        let has: BTreeSet<_> = (self.phones.registration_at(id)?.allowed_slices)
            .iter()
            .copied()
            .collect();
        let is_same = allowed.iter().copied().collect::<BTreeSet<_>>() == has;
        (!is_same || is_in_doubt).then_some(NewSlices {
            area,
            names_area,
            allowed,
            refused,
        })
    }

    /// T3555 expired, so the command or the answer may be lost.
    pub(crate) fn configuration_expired(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let can_be_told = self.can_be_told(id);
        let Some(slot) = self.phones.slice_change(id) else {
            return;
        };
        let Some(mut change) = slot.take() else {
            return;
        };
        change.expiries += 1;
        if change.expiries >= LAST_EXPIRY {
            // What the phone has now is not certain. It is told again after the next change, or once
            // the AMF hears from it.
            if let Some(entitlement) = self.phones.entitlement(id) {
                entitlement.is_in_doubt = true;
            }
            ctx.emit(|| Event::SlicesNotConfirmed(id));
            return self.take_lost_slices(id, &change.slices.allowed, ctx);
        }
        change.timer = start_timer(id, ctx);
        let (command, allowed) = (change.slices.command(), change.slices.allowed.clone());
        *slot = Some(change);
        if can_be_told {
            self.send_with_slices(id, command, &allowed, ctx);
        }
    }

    /// A phone sent something. If it did not confirm its slices before, it may be able to do so now.
    pub(crate) fn remind_of_slices(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let entitlement = self.phones.entitlement(id);
        if entitlement.is_some_and(|entitlement| entitlement.is_in_doubt) {
            self.update_slices(id, ctx);
        }
    }

    /// The slices of a phone for the gNB that it moves to. If it was told of others and has not
    /// confirmed them yet, it can do that there, and nothing would tell the new gNB of them.
    pub(crate) fn slices_for_next_gnb(&mut self, id: AmfUeNgapId) -> Vec<Snssai> {
        let change = self.phones.slice_change(id).and_then(|it| it.as_ref());
        let new = change.map(|change| change.slices.allowed.clone());
        new.filter(|slices| !slices.is_empty()).unwrap_or_else(|| {
            let registration = self.phones.registration_at(id);
            registration.map_or_default(|it| it.allowed_slices.clone())
        })
    }

    /// The phone has another number since a handover. What it was told still counts, and it gets
    /// the whole time to answer at its new gNB.
    pub(crate) fn follow_slice_change(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        if let Some(Some(change)) = self.phones.slice_change(id) {
            let timer = start_timer(id, ctx);
            ctx.cancel_timer(core::mem::replace(&mut change.timer, timer));
        }
    }

    /// Stops waiting for the answer, because the phone registers again, leaves or loses its
    /// connection (§5.4.4.6 b to d). If it comes back, it is told again, since nobody knows whether
    /// it has the new slices.
    pub(crate) fn stop_slice_change(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        if let Some(change) = self.phones.slice_change(id).and_then(Option::take) {
            ctx.cancel_timer(change.timer);
            if let Some(entitlement) = self.phones.entitlement(id) {
                entitlement.is_in_doubt = true;
            }
        }
    }

    /// The phone has the new slices (§5.4.4.4). Its sessions in others end.
    pub(crate) fn configuration_confirmed(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let change = self.phones.slice_change(id).and_then(Option::take);
        let (Some(change), Some(supi)) = (change, self.phones.supi(id)) else {
            return ctx.emit(|| Event::UnexpectedNas(id));
        };
        ctx.cancel_timer(change.timer);
        let allowed = change.slices.allowed;
        ctx.emit(|| Event::SlicesChanged {
            phone: id,
            allowed: allowed.clone(),
        });
        if let Some(entitlement) = self.phones.entitlement(id) {
            entitlement.area = change.slices.area;
            entitlement.is_in_doubt = false;
        }
        self.change_slices(id, supi, allowed, ctx);
        // The slices can have changed again since the command.
        self.update_slices(id, ctx);
    }

    /// The phone has the answer to its registration, and so the slices and the area in it.
    pub(crate) fn slices_confirmed(&mut self, id: AmfUeNgapId) {
        if let Some(entitlement) = self.phones.entitlement(id) {
            entitlement.is_in_doubt = false;
        }
    }

    /// The phone does not say that it has the new slices. What it lost is gone all the same, and it
    /// gets nothing new.
    fn take_lost_slices(&mut self, id: AmfUeNgapId, new: &[Snssai], ctx: &mut Ctx<'_, Self>) {
        let (Some(supi), Some(registration)) =
            (self.phones.supi(id), self.phones.registration_at(id))
        else {
            return;
        };
        let mut left = registration.allowed_slices.clone();
        left.retain(|slice| new.contains(slice));
        self.change_slices(id, supi, left, ctx);
    }

    /// Goes on with these slices, and ends the sessions in others.
    fn change_slices(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        allowed: Vec<Snssai>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let entitlement = self.phones.entitlement(id);
        let default = entitlement.and_then(|it| slices::for_sessions(&allowed, &it.subscribed));
        let Some(default_slice) = default else {
            // The phone registers again without a connection. It learns from the answer to that
            // which sessions are left.
            self.end_sessions(supi, ctx);
            return self.release(id, Cause::Nas(CauseNas::NormalRelease), ctx);
        };
        if let Some(registration) = self.phones.registration_at(id) {
            registration.allowed_slices = allowed;
            registration.default_slice = default_slice;
        }
        self.end_lost_sessions(id, ctx);
    }

    /// Has the SMFs release the sessions in slices that the phone may not use any more
    /// (TS 23.502 §4.3.4.2, step 1f). An SMF that has not named its context yet is told once it
    /// does.
    pub(crate) fn end_lost_sessions(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        for session in self.sessions.of(supi) {
            self.end_if_slice_is_lost(id, supi, session, ctx);
        }
    }

    pub(crate) fn end_if_slice_is_lost(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        session: PduSessionId,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let route = self.sessions.route(supi, session);
        let owner = route.and_then(|route| Some((route.slice, route.owner()?)));
        let (Some((slice, owner)), Some(registration)) = (owner, self.phones.registration_at(id))
        else {
            return;
        };
        if !registration.allowed_slices.contains(&slice) {
            let cause = nsmf::ReleaseCause::SliceNotAvailable;
            self.ask_for_release(owner, supi, session, cause, ctx);
        }
    }
}

/// Starts T3555.
fn start_timer(id: AmfUeNgapId, ctx: &mut Ctx<'_, Amf>) -> TimerId {
    ctx.set_timer(PHONE_TIMEOUT, Timer::Configuration(id))
}
