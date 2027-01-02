//! Phones that rest (`RRC_INACTIVE`, TS 38.300 §9.2.2). A phone that is quiet lets go of the radio,
//! but keeps its sessions, and the gNB keeps the connections with the core. So a phone that comes back
//! needs nobody but its gNB.
//!
//! What arrives for a phone that rests waits here until the phone has come back, for which the gNB calls
//! it. If it does not come, or does not say now and then that it is there, the gNB asks the AMF to end
//! the connection (TS 23.501 §5.3.3.2.5).
//!
//! How a phone comes back at another gNB is in [`relocation`](crate::relocation).

use alloc::{boxed::Box, vec, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    ngap::{
        AmfUeNgapId, InactiveAssistance, InactiveReports, Message as Ngap, PeriodicUpdate,
        RanUeNgapId, RrcInactiveTransitionReport, RrcState,
    },
    rrc::InactiveRnti,
    traffic::TunnelDatagram,
    xnap::CauseRadioNetwork as OnXnCause,
};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_types::{
    PduSessionId,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use crate::{
    Command, Ctx, Downlink, DropReason, Event, Gnb, Message, ReleaseReason, ResumeCause, Timer,
    connections::Connection,
    context::Context,
    forwarding::amount_in,
    relocation::{Fetch, Waiting, cannot_resume},
};

/// How long a phone may take to answer a call. It is longer than the 2.56 s after which every phone has
/// listened once (TS 38.304 §7.1). TS 38.331 leaves it open.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(4);
/// How long after the command to rest the gNB still hears the phone. It is as long as the phone has to go on
/// after it got the command (TS 38.331 §5.3.8.3).
const LAST_MOMENT: Duration = Duration::from_millis(60);
/// How often a phone is called in a row. Our choice, the same as in our AMF.
const MAX_CALLS: u8 = 3;
/// How many packets wait for one phone. Our choice, the same as in our UPF.
pub(crate) const MAX_PACKETS: usize = 32;
/// The values of T380 in minutes (`PeriodicRNAU-TimerValue`, TS 38.331 §6.3.2).
const UPDATES: [u32; 8] = [5, 10, 20, 30, 60, 120, 360, 720];
/// How much longer than T380 the gNB waits. Our choice: TS 23.501 §5.3.3.2.5 only says that it does.
const LONGER: Duration = Duration::from_mins(1);

/// What the gNB knows about phones that rest or may do so.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Rests {
    /// What the AMF says about each phone, if the gNB lets phones rest at all.
    known: BTreeMap<RanUeNgapId, Known>,
    now: BTreeMap<RanUeNgapId, Resting>,
    /// The phones that rested somewhere else and want to come back here, by the numbers that they get.
    #[serde(default)]
    pub(crate) fetches: BTreeMap<RanUeNgapId, Fetch>,
    /// What waits for phones that came back at another gNB, until that one says where it wants it.
    #[serde(default)]
    pub(crate) leaving: BTreeMap<RanUeNgapId, Vec<Waiting>>,
    /// The phones of other gNBs that rest in this cell.
    #[serde(default)]
    pub(crate) visitors: BTreeSet<(InactiveRnti, NodeId)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Known {
    assistance: Option<Box<InactiveAssistance>>,
    reports: Option<InactiveReports>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Resting {
    /// When the gNB last told the phone to rest.
    since: Time,
    /// If the phone has not said by then that it is there, it is gone.
    guard: TimerId,
    held: Vec<Held>,
    /// While the gNB calls the phone, when it does so again, and how often it has.
    call: Option<(TimerId, u8)>,
    /// Whether [`Timer::Rest`] runs, because the phone did not wait for it.
    #[serde(default)]
    has_timer: bool,
}

/// What waits until a phone has come back.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum Held {
    /// A message of the AMF.
    N2(Vec<u8>),
    /// A packet for this session. Its tunnel can change meanwhile.
    N3(PduSessionId, TunnelDatagram),
    /// What the operator wants.
    Command(Command),
    /// The phone was quiet for so long that its connection has to end.
    LetGo,
}

impl Rests {
    pub(crate) fn has(&self, id: RanUeNgapId) -> bool {
        self.now.contains_key(&id)
    }

    /// The phone is gone, or comes back.
    fn end(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Option<Resting> {
        let resting = self.now.remove(&id)?;
        ctx.cancel_timer(resting.guard);
        if let Some((timer, _)) = resting.call {
            ctx.cancel_timer(timer);
        }
        Some(resting)
    }

    /// A phone of another gNB, which rests, is in this cell now.
    pub(crate) fn has_come(&mut self, identity: InactiveRnti, phone: NodeId) {
        self.visitors.insert((identity, phone));
    }

    pub(crate) fn has_gone(&mut self, identity: InactiveRnti, phone: NodeId) {
        self.visitors.remove(&(identity, phone));
    }

    /// What the AMF said about a phone that may rest.
    pub(crate) fn assistance(&self, id: RanUeNgapId) -> Option<&InactiveAssistance> {
        self.known.get(&id)?.assistance.as_deref()
    }

    /// The phones that rest and whose numbers have these last 20 bits.
    pub(crate) fn with_last_bits(&self, bits: u32) -> impl Iterator<Item = RanUeNgapId> {
        let last = self.now.last_key_value().map_or(0, |(id, _)| id.0);
        let all = (bits..=last).step_by(1 << 20).map(RanUeNgapId);
        all.filter(|id| self.has(*id))
    }

    /// Forgets what the AMF said about a phone that is not here.
    pub(crate) fn forget(&mut self, id: RanUeNgapId) {
        self.known.remove(&id);
    }
}

/// How often a phone has to say that it is there: as seldom as possible, but more often than it would have
/// to tell the core.
fn update_every(to_core: PeriodicUpdate) -> Duration {
    let is_shorter = |minutes: &u32| match to_core {
        PeriodicUpdate::Seconds(seconds) => minutes * 60 < seconds,
        PeriodicUpdate::Never => true,
    };
    let longest = UPDATES.into_iter().rfind(is_shorter);
    Duration::from_mins(longest.unwrap_or(UPDATES[0]).into())
}

/// The numbers of the phone that a message is for, if the gNB can only do with the phone what the
/// message says.
const fn needs_phone(message: &Ngap) -> Option<(AmfUeNgapId, RanUeNgapId)> {
    match message {
        Ngap::DownlinkNasTransport(it) => Some((it.amf_ue_id, it.ran_ue_id)),
        Ngap::PduSessionResourceSetupRequest(it) => Some((it.amf_ue_id, it.ran_ue_id)),
        Ngap::PduSessionResourceModifyRequest(it) => Some((it.amf_ue_id, it.ran_ue_id)),
        Ngap::PduSessionResourceReleaseCommand(it) => Some((it.amf_ue_id, it.ran_ue_id)),
        _ => None,
    }
}

impl Gnb {
    /// Notes what the AMF says about a phone that may rest here. What it does not say stays as it was.
    pub(crate) fn note_assistance(
        &mut self,
        id: RanUeNgapId,
        assistance: Option<&InactiveAssistance>,
        reports: Option<InactiveReports>,
    ) {
        if self.config.rest_after.is_none() || assistance.is_none() && reports.is_none() {
            return;
        }
        let known = self.rests.known.entry(id).or_insert(Known {
            assistance: None,
            reports: None,
        });
        if let Some(assistance) = assistance {
            known.assistance = Some(Box::new(assistance.clone()));
        }
        known.reports = reports.or(known.reports);
    }

    /// The answer to a [request for reports](InactiveReports) in a change of the context
    /// (TS 38.413 §8.3.4.2).
    pub(crate) fn rrc_state(&self, id: RanUeNgapId) -> RrcState {
        if self.rests.has(id) {
            RrcState::Inactive
        } else {
            RrcState::Connected
        }
    }

    /// A phone may have been quiet for long enough to rest.
    pub(crate) fn rest_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let Some(limit) = self.config.rest_after else {
            return;
        };
        if let Some(resting) = self.rests.now.get_mut(&id) {
            resting.has_timer = false;
            return;
        }
        let Some(last_used) = self.last_used(id, ctx) else {
            return;
        };
        let left = last_used.after(limit).since(ctx.now());
        if !left.is_zero() {
            ctx.set_timer(left, Timer::Rest(id));
        } else if !self.let_rest(id, false, ctx) {
            ctx.set_timer(limit, Timer::Rest(id));
        }
    }

    /// Lets a quiet phone rest, if the AMF gave what that needs, nothing is under way and the phone has a
    /// radio bearer for data (TS 38.331 §5.3.8.2). `has_timer` says whether [`Timer::Rest`] runs. Returns whether
    /// it does.
    pub(crate) fn let_rest(&mut self, id: RanUeNgapId, has_timer: bool, ctx: &mut Ctx<'_>) -> bool {
        // A phone that came over Xn waits by itself: until its path is switched, the AMF has said nothing.
        let is_busy = self.goodbye.is_some()
            || self.handovers.stage(id).is_some()
            || self.handovers.can_be_claimed(id, ctx.now())
            || self.seconds.is_used(id);
        let has_session = self.sessions.of(id).next().is_some();
        let phone = self.connections.of_ran_id(id).and_then(|it| it.phone);
        let Some((phone, every)) = phone
            .zip(self.may_rest(id))
            .filter(|_| has_session && !is_busy)
        else {
            return false;
        };
        // Both gNBs could keep what they have (TS 37.340 §10.8). Ours start over when there is traffic.
        self.end_second(id, OnXnCause::NormalRelease, ctx);
        self.send_to_rest(phone, id, every, ctx);
        let resting = Resting {
            since: ctx.now(),
            guard: ctx.set_timer(every + LONGER, Timer::RestGuard(id)),
            held: Vec::new(),
            call: None,
            has_timer,
        };
        self.rests.now.insert(id, resting);
        ctx.emit(|| Event::PhoneRests { phone });
        self.report_state(id, RrcState::Inactive, ctx);
        true
    }

    /// How often a phone has to say that it is there while it rests, or `None` if it may not rest. Without
    /// its area here, the phone is about to tell the core that it has moved.
    fn may_rest(&self, id: RanUeNgapId) -> Option<Duration> {
        let known = self.rests.assistance(id)?;
        let is_registered_here = known.areas.contains(&self.config.location().tai);
        is_registered_here.then(|| update_every(known.periodic_update))
    }

    fn identity_of(&self, id: RanUeNgapId) -> InactiveRnti {
        InactiveRnti::new(self.config.id.value(), id.0)
    }

    fn send_to_rest(&self, phone: NodeId, id: RanUeNgapId, every: Duration, ctx: &mut Ctx<'_>) {
        let context = self.handovers.contexts.get(&id);
        let rest = Downlink::Rest {
            identity: self.identity_of(id),
            update_every: every,
            neighbors: self.rest_area(id),
            chaining_count: context.map_or_default(Context::next_count),
        };
        ctx.send(phone, Message::Downlink(rest));
    }

    /// Tells the AMF about a phone, if it wants to know (TS 38.413 §8.3.5.2).
    fn report_state(&mut self, id: RanUeNgapId, state: RrcState, ctx: &mut Ctx<'_>) {
        let Some(known) = self.rests.known.get_mut(&id) else {
            return;
        };
        match known.reports {
            Some(InactiveReports::Each) => {}
            Some(InactiveReports::OnceConnected) if state == RrcState::Connected => {
                known.reports = None;
            }
            _ => return,
        }
        self.send_state(id, state, ctx);
    }

    fn send_state(&self, id: RanUeNgapId, state: RrcState, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_ran_id(id);
        if let Some(amf_ue_id) = connection.and_then(|it| it.amf_id) {
            let report = RrcInactiveTransitionReport {
                amf_ue_id,
                ran_ue_id: id,
                state: Some(state),
                location: Some(self.config.location()),
            };
            self.send_n2(report, ctx);
        }
    }

    /// The AMF wants reports about a phone that has just come from another gNB, and the first one at once
    /// (TS 38.413 §8.4.4.2), also if phones never rest here.
    pub(crate) fn report_arrival(
        &mut self,
        id: RanUeNgapId,
        reports: Option<InactiveReports>,
        ctx: &mut Ctx<'_>,
    ) {
        if matches!(
            reports,
            Some(InactiveReports::Each | InactiveReports::OnceConnected)
        ) {
            self.send_state(id, RrcState::Connected, ctx);
        }
        if let Some(known) = self.rests.known.get_mut(&id)
            && known.reports == Some(InactiveReports::OnceConnected)
        {
            known.reports = None;
        }
    }

    /// Keeps a message of the AMF if the phone that it is for has to come back first. Returns whether it
    /// does.
    pub(crate) fn keeps_for_resting(
        &mut self,
        message: &Ngap,
        octets: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some((amf_id, id)) = needs_phone(message) else {
            return false;
        };
        let connection = self.connections.of_ran_id(id);
        let is_meant = connection.is_some_and(|it| it.amf_id == Some(amf_id));
        is_meant && self.hold(id, || Held::N2(octets.to_vec()), ctx)
    }

    /// The same for a packet for this session.
    pub(crate) fn keeps_packet(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        datagram: &TunnelDatagram,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Some(resting) = self.rests.now.get(&id) else {
            return false;
        };
        let packets = resting.held.iter();
        let waiting = packets.filter(|it| matches!(it, Held::N3(..))).count();
        if waiting >= MAX_PACKETS {
            let phone = self.connections.of_ran_id(id).and_then(|it| it.phone);
            self.miss_packet(phone, datagram, DropReason::Resting, ctx);
            return true;
        }
        self.hold(id, || Held::N3(session, datagram.clone()), ctx)
    }

    /// The same for what the operator wants.
    pub(crate) fn keeps_command(&mut self, command: &Command, ctx: &mut Ctx<'_>) -> bool {
        let phone = match command {
            Command::HandOver { phone, .. }
            | Command::AddSecond { phone, .. }
            | Command::MoveSessions { phone, .. }
            | Command::ReleaseSecond { phone }
            | Command::ReplaceSecond { phone, .. } => *phone,
            Command::SwitchOff
            | Command::AddNeighbor { .. }
            | Command::TakePhones(_)
            | Command::Carry(_) => {
                return false;
            }
        };
        let connection = self.connections.of_phone(phone);
        connection.is_some_and(|it| self.hold(it.ran_id, || Held::Command(command.clone()), ctx))
    }

    /// Whether a quiet phone rests. Then it has to come back before its connection ends, so that it knows.
    pub(crate) fn wakes_to_let_go(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> bool {
        let resting = self.rests.now.get(&id);
        let is_known = resting.is_some_and(|it| it.held.iter().any(|it| matches!(it, Held::LetGo)));
        is_known || self.hold(id, || Held::LetGo, ctx)
    }

    /// Keeps something for a phone that rests, and calls the phone. Returns `false` if it does not rest.
    fn hold(&mut self, id: RanUeNgapId, held: impl FnOnce() -> Held, ctx: &mut Ctx<'_>) -> bool {
        let Some(resting) = self.rests.now.get_mut(&id) else {
            return false;
        };
        resting.held.push(held());
        if resting.call.is_none() {
            self.call_resting(id, 1, ctx);
        }
        true
    }

    /// Calls a phone that rests, in all cells where it may be (TS 38.300 §9.2.5).
    fn call_resting(&mut self, id: RanUeNgapId, round: u8, ctx: &mut Ctx<'_>) {
        let phone = self.connections.of_ran_id(id).and_then(|it| it.phone);
        let identity = self.identity_of(id);
        if let (Some(phone), Some(resting)) = (phone, self.rests.now.get_mut(&id)) {
            let timer = ctx.set_timer(ANSWER_TIMEOUT, Timer::CallResting(id));
            resting.call = Some((timer, round));
            ctx.send(phone, Message::Downlink(Downlink::CallResting(identity)));
            ctx.emit(|| Event::RestingPhoneCalled { phone });
            self.call_in_area(id, identity, ctx);
        }
    }

    /// The phone did not answer a call in time.
    pub(crate) fn call_expired(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let resting = self.rests.now.get(&id);
        match resting.and_then(|it| it.call) {
            Some((_, round)) if round < MAX_CALLS => self.call_resting(id, round + 1, ctx),
            Some(_) => self.not_reached(id, ctx),
            None => {}
        }
    }

    /// A phone that rests is gone, because it did not come or did not say that it is there.
    pub(crate) fn not_reached(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_ran_id(id);
        if let Some(phone) = connection.and_then(|it| it.phone) {
            self.lose(phone, ReleaseReason::NotReached, ctx);
        }
    }

    /// Something comes from a phone. If the phone should rest since longer than a moment, it has not heard that
    /// it has no radio any more, and loses its connection. Returns whether it does.
    pub(crate) fn has_missed_rest(&mut self, phone: NodeId, ctx: &mut Ctx<'_>) -> bool {
        let id = self.connections.of_phone(phone).map(|it| it.ran_id);
        let resting = id.and_then(|id| self.rests.now.get(&id));
        if resting.is_none_or(|it| ctx.now() <= it.since.after(LAST_MOMENT)) {
            return false;
        }
        ctx.send(phone, Message::Downlink(Downlink::NoConnection));
        self.lose(phone, ReleaseReason::MissedRest, ctx)
    }

    /// The connection of a phone ends, which may rest. Packets for it are lost (TS 23.501 §5.3.3.2.5). If the
    /// AMF still knows the connection, it learns which of its messages did not arrive. Returns what the
    /// operator wanted, which fails without the connection.
    pub(crate) fn end_rest(
        &mut self,
        connection: Connection,
        tells_amf: bool,
        ctx: &mut Ctx<'_>,
    ) -> Vec<Command> {
        let id = connection.ran_id;
        let resting = self.rests.end(id, ctx);
        self.rests.forget(id);
        self.lose_leaving(connection, ctx);
        let mut commands = Vec::new();
        for held in resting.into_iter().flat_map(|it| it.held) {
            match held {
                Held::N2(octets) => {
                    // It was read before.
                    if tells_amf
                        && let Ok(received) = Ngap::decode(&octets)
                        && let Ngap::DownlinkNasTransport(message) = received.message
                    {
                        self.report_not_delivered(connection, message.nas, ctx);
                    }
                }
                Held::N3(_, datagram) => {
                    self.miss_packet(connection.phone, &datagram, DropReason::NotReached, ctx);
                }
                Held::Command(command) => commands.push(command),
                Held::LetGo => {}
            }
        }
        commands
    }

    fn miss_packet(
        &mut self,
        phone: Option<NodeId>,
        datagram: &TunnelDatagram,
        why: DropReason,
        ctx: &mut Ctx<'_>,
    ) {
        if let Some(phone) = phone {
            let missed = self.missed_at_rest.entry(phone).or_default();
            *missed = missed.plus(amount_in(datagram));
        }
        ctx.emit(|| Event::PacketDropped(why));
    }

    /// A phone that rested wants to come back, or only to say that it is there (TS 38.331 §5.3.13).
    pub(crate) fn resume(
        &mut self,
        phone: NodeId,
        identity: InactiveRnti,
        (cause, code): (ResumeCause, Option<[u8; 2]>),
        ctx: &mut Ctx<'_>,
    ) {
        let connection = self.connections.of_phone(phone);
        let known = connection.filter(|it| self.identity_of(it.ran_id) == identity);
        let Some(Connection { ran_id: id, .. }) = known else {
            if !self.fetch(phone, identity, (cause, code), ctx) {
                cannot_resume(phone, ctx);
            }
            return;
        };
        if cause == ResumeCause::Update && self.goes_on_resting(phone, id, ctx) {
            return;
        }
        ctx.send(phone, Message::Downlink(Downlink::Resumed));
        // If the phone does not rest, it has not heard that it is back.
        let Some(Resting {
            held, has_timer, ..
        }) = self.rests.end(id, ctx)
        else {
            return;
        };
        self.use_connection(id, ctx);
        if let Some(limit) = self.config.rest_after.filter(|_| !has_timer) {
            ctx.set_timer(limit, Timer::Rest(id));
        }
        ctx.emit(|| Event::PhoneResumed {
            phone,
            cause,
            from: None,
        });
        self.report_state(id, RrcState::Connected, ctx);
        // Unless the phone or somebody else has something to send now.
        let is_quiet = !matches!(cause, ResumeCause::Data | ResumeCause::Signaling);
        let still_goes = is_quiet && held.len() == 1 && self.goodbye.is_none();
        for held in held {
            match held {
                Held::N2(octets) => self.handle_n2(&octets, ctx),
                Held::N3(session, datagram) => self.resend(id, vec![(session, datagram)], ctx),
                Held::Command(command) => self.obey(command, ctx),
                Held::LetGo if still_goes => self.let_quiet_phone_go(id, ctx),
                Held::LetGo => {}
            }
        }
        if self.goodbye.is_some() {
            self.say_goodbye(id, ctx);
        }
    }

    /// A phone that rested has come back at another gNB, so nothing waits for it here any more. The core and the
    /// operator learn that it is gone. Returns the packets, which can follow it.
    pub(crate) fn stop_waiting(&mut self, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> Vec<Waiting> {
        let resting = self.rests.end(id, ctx);
        let mut packets = Vec::new();
        for held in resting.into_iter().flat_map(|it| it.held) {
            match held {
                Held::N2(octets) => self.handle_n2(&octets, ctx),
                Held::N3(session, datagram) => packets.push((session, datagram)),
                Held::Command(command) => self.obey(command, ctx),
                // The new gNB counts for itself how long the phone is quiet.
                Held::LetGo => {}
            }
        }
        packets
    }

    /// A phone says that it is there. If nothing waits for it, it goes on resting. Returns whether it does.
    fn goes_on_resting(&mut self, phone: NodeId, id: RanUeNgapId, ctx: &mut Ctx<'_>) -> bool {
        let every = self.may_rest(id);
        let resting = self.rests.now.get_mut(&id);
        let resting = resting.filter(|it| it.held.is_empty());
        let (Some(resting), Some(every)) = (resting, every) else {
            return false;
        };
        let guard = ctx.set_timer(every + LONGER, Timer::RestGuard(id));
        ctx.cancel_timer(core::mem::replace(&mut resting.guard, guard));
        resting.since = ctx.now();
        self.send_to_rest(phone, id, every, ctx);
        ctx.emit(|| Event::PhoneStillRests { phone });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TS 23.501 §5.3.3.2.5.
    #[test]
    fn a_phone_says_that_it_is_there_before_it_would_have_to_tell_the_core() {
        for (to_core, minutes) in [
            (PeriodicUpdate::Seconds(60), 5),
            (PeriodicUpdate::Seconds(5 * 60), 5),
            (PeriodicUpdate::Seconds(10 * 60), 5),
            (PeriodicUpdate::Seconds(10 * 60 + 2), 10),
            (PeriodicUpdate::Seconds(3600), 30),
            (PeriodicUpdate::Seconds(1_116_000), 720),
            (PeriodicUpdate::Never, 720),
        ] {
            assert_eq!(
                update_every(to_core),
                Duration::from_mins(minutes),
                "{to_core:?}"
            );
        }
    }
}
