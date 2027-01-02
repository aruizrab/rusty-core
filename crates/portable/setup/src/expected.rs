//! What should be true at the end of a run, worked out from what phones were told so far.

use std::slice;

use rusty_core_gnb::Uplink;
use rusty_core_node::{EventKind, NodeId, RunEvent, Time};
use rusty_core_scenario::{Phone, Scenario, What};
use rusty_core_types::{
    Gather as _, PduSessionId, Snssai, Supi,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_ue::{self as ue, Command};
use serde::{Deserialize, Serialize};

use crate::{
    Event, Message, Timer,
    absences::Absences,
    settling::{self, Settling},
    simulation::phone_node,
    timeline::{ByPhone, Order},
    waiting::Missing,
};

/// The lowest number of a data session.
const FIRST_SESSION: PduSessionId = match PduSessionId::new(1) {
    Ok(session) => session,
    Err(_) => panic!("1 is a valid number"),
};

/// What should be true now, or at the end if nobody is told anything else, once every message has
/// arrived. It is saved with the run.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Expected {
    /// The phones that should be registered. No other phone should be.
    pub registered: BTreeSet<NodeId>,
    /// The data sessions that should be open, with their phones. No other one should be.
    pub sessions: BTreeSet<(NodeId, PduSessionId)>,
    /// How many pings of each phone should be answered: those over a data session that is
    /// open then, and that the phone does not lose at the same moment. A phone without any is
    /// absent.
    pub answered_pings: BTreeMap<NodeId, u64>,
    /// The phones of which nobody can say in which state they are, because they
    /// misbehaved after they last registered or do so by themselves at times, or because all of their slices go away at times.
    pub unpredictable: BTreeSet<NodeId>,
    /// The phones that ever asked a gNB for a connection, also if it turned them away. If one of them hears none later, nobody can say what the core knows
    /// about it.
    had_contact: BTreeSet<NodeId>,
    /// The phones that should register but never reached a gNB. If one still hears none at the end, that is wrong,
    /// however its orders met, also if it was told to leave. One that is off keeps what it heard last.
    awaited: BTreeSet<NodeId>,
    pub(crate) absences: Absences,
    /// The phones of which nobody can say how many pings are answered, because they sent some
    /// in such a state, because of their slices, while a gNB was off, or at the very moment when they started to misbehave.
    pub uncounted_pings: BTreeSet<NodeId>,
    /// The phones of which nobody can say how much of their traffic arrives, because they left the
    /// network, lost the data session or their gNB, or misbehaved while they had some, or before it started.
    pub uncounted_traffic: BTreeSet<NodeId>,
    /// The steps that never began although they are not optional, and why.
    pub missed: BTreeMap<String, Missing>,
    /// The steps that the end of the run cut short although they are not optional, and how many
    /// times somebody would still have done them.
    pub cut_short: BTreeMap<String, u64>,
    /// The phones that got other traffic from a step.
    changed_traffic: BTreeSet<NodeId>,
    /// The data sessions that traffic uses, of the phones that have some. It runs while a phone has
    /// them.
    traffic: ByPhone<BTreeSet<PduSessionId>>,
    /// The phones that the core refuses.
    refused: ByPhone<()>,
    /// The phones whose slices go away at times, with the one that does.
    #[serde(with = "crate::pairs")]
    without_slices: BTreeMap<NodeId, Snssai>,
    /// The phones that misbehave by themselves at times, which nobody can foresee here.
    misbehave: BTreeSet<NodeId>,
    /// Whether the network has limits, from the start or because of a step, so that nobody can say what happens. Short
    /// delays are none.
    pub has_limits: bool,
    /// Whether packets of phones were dropped because of a rate, so that nobody can say how much of what they send and
    /// ask for arrives.
    pub(crate) has_dropped: bool,
    /// The phones that found a slice full, or that got no data session there. Nobody can say here who
    /// comes too late, nor when there is room again.
    turned_away: BTreeSet<NodeId>,
    now: Now,
    pub(crate) settling: Settling,
    /// The phones of which nobody can say what they are able to do, because orders to them met on the way, or they
    /// came too early, since they were last told to register.
    interrupted: BTreeSet<NodeId>,
    /// When each phone was last told something. Only with short delays.
    told_lately: BTreeMap<NodeId, Lately>,
    /// When each phone was last told to open each session. Only with short delays.
    #[serde(with = "crate::pairs")]
    opened_lately: BTreeMap<(NodeId, PduSessionId), Time>,
    /// When the core was last told to remove each phone, or to end a session of it. Only with short delays.
    changed_by_core: BTreeMap<NodeId, Time>,
}

/// What phones were told at this moment, because some of it has another effect if it comes at the
/// same time.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Now {
    time: Time,
    /// Whether nodes may have done something since the first order of this moment, so that nobody
    /// can say here whether they were done with that.
    is_mixed: bool,
    /// Who was told something.
    told: BTreeMap<NodeId, Told>,
    registering: BTreeSet<NodeId>,
    /// Those who start anew after they were [interrupted](Expected::interrupted).
    recovering: BTreeSet<NodeId>,
    opened: BTreeSet<(NodeId, PduSessionId)>,
    closed: BTreeSet<(NodeId, PduSessionId)>,
    /// How many pings should be answered.
    #[serde(with = "crate::pairs")]
    pings: BTreeMap<(NodeId, PduSessionId), u64>,
}

/// When a phone was last told something.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Lately {
    time: Time,
    /// Whether it was something that ends what the phone has. What it is told shortly afterwards meets that, and then
    /// nothing is certain until it registers again.
    is_ending: bool,
}

/// The most that a phone was told at one moment.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Told {
    /// Something that needs a data session, but leaves everything as it is.
    Ping,
    Register,
    OpenSession,
    /// Something that ends what the phone has.
    Other,
}

/// How a phone stands to the network when it is told something.
#[derive(Clone, Copy)]
pub(crate) struct Contact {
    /// Whether it can ask for data sessions now, or has to connect or register first.
    pub(crate) asks_at_once: bool,
    /// Whether the network has to call it first, because it has no connection or rests.
    pub(crate) has_to_be_called: bool,
    pub(crate) reach: Reach,
}

/// Whether a phone reaches the network.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// It hears no gNB that it may use.
    Away,
    /// It hears one, but is not registered.
    Near,
    Registered,
}

impl Told {
    const fn new(order: &Order) -> Self {
        match order {
            Order::Phone(Command::Register) => Self::Register,
            Order::Phone(Command::OpenSession { .. }) => Self::OpenSession,
            Order::Phone(Command::Ping { .. }) => Self::Ping,
            Order::Phone(
                Command::CloseSession(_)
                | Command::ChangeTraffic { .. }
                | Command::EndTraffic { .. }
                | Command::StopWanting(_)
                | Command::Move { .. }
                | Command::Deregister
                | Command::SwitchOff
                | Command::Vanish { .. }
                | Command::Misbehave { .. },
            )
            | Order::Move { .. }
            | Order::ChangeTraffic { .. }
            | Order::NetworkDeregister
            | Order::NetworkCloseSession(_)
            | Order::ChangeData(_)
            | Order::Misbehave { .. } => Self::Other,
        }
    }
}

impl Expected {
    /// `refused` has the phones that the core refuses, and `traffic` those that have some.
    pub(crate) fn new(
        scenario: &Scenario,
        refused: ByPhone<()>,
        traffic: ByPhone<BTreeSet<PduSessionId>>,
    ) -> Self {
        let mut expected = Self {
            traffic,
            refused,
            has_limits: scenario.has_limits(),
            ..Self::default()
        };
        expected.settle(scenario);
        expected.expect_outages(scenario);
        expected.expect_misbehavior(scenario);
        expected
    }

    /// Also if a step limits the network later, because what happens before that is judged.
    fn settle(&mut self, scenario: &Scenario) {
        let before = self.settling.within();
        self.settling.set(scenario.settles_within());
        if before.is_zero() && !self.settling.within().is_zero() {
            let time = self.now.time;
            let told = self.now.told.iter().map(|(&node, &told)| {
                let is_ending = told == Told::Other;
                (node, Lately { time, is_ending })
            });
            self.told_lately = told.gather();
            let opened = self.now.opened.iter().map(|&session| (session, time));
            self.opened_lately = opened.gather();
        }
    }

    /// Something is added to the run now. `all` has everything, and the others are about the new
    /// phones.
    pub(crate) fn change(
        &mut self,
        all: &Scenario,
        refused: ByPhone<()>,
        traffic: ByPhone<BTreeSet<PduSessionId>>,
        now: Time,
    ) {
        self.refused.extend(refused);
        self.has_limits |= all.has_limits();
        self.settle(all);
        self.traffic.extend(traffic);
        self.expect_outages(all);
        self.expect_misbehavior(all);
        if self.now.time == now {
            // Nobody knows how far the phones got with what they were told before.
            self.now.is_mixed = true;
        }
    }

    /// Whether neither the registration of a phone nor its sessions depend on this order.
    fn is_apart(&mut self, node: NodeId, order: &Order) -> bool {
        match order {
            Order::Move { .. } | Order::ChangeData(_) => true,
            Order::ChangeTraffic { .. }
            | Order::Phone(Command::ChangeTraffic { .. } | Command::EndTraffic { .. }) => {
                // Any of its sessions can have traffic from now on.
                self.changed_traffic.insert(node);
                true
            }
            _ => false,
        }
    }

    /// A phone, or the network about it, is told this. `is_reaction` says whether that is because
    /// of something that happened at this very moment.
    pub(crate) fn told(
        &mut self,
        (time, is_reaction): (Time, bool),
        (node, contact): (NodeId, Contact),
        order: &Order,
    ) {
        if self.is_apart(node, order) {
            return;
        }
        self.await_contact(node, order);
        if time != self.now.time {
            self.now = Now {
                time,
                ..Now::default()
            };
        }
        self.now.is_mixed |= is_reaction;
        let new = Told::new(order);
        // What it was told a moment ago may still be on its way.
        self.now.is_mixed |= !self.settling.within().is_zero();
        let before = if self.settling.within().is_zero() {
            let before = self.now.told.get(&node).copied();
            let most = before.map_or(new, |before| before.max(new));
            self.now.told.insert(node, most);
            before
        } else {
            self.told_before(time, node, order)
        };
        if self.now.is_mixed
            && let Some(before) = before
        {
            if before == Told::Other || matches!(new, Told::Register | Told::Other) {
                // Nobody can say how far the phone and the network were with the other orders.
                self.interrupt(node);
                return;
            }
            if before == Told::OpenSession {
                // Nor whether its data session was open yet.
                self.uncount(node);
            }
        }
        let is_by_core = matches!(
            order,
            Order::NetworkDeregister | Order::NetworkCloseSession(_)
        );
        if is_by_core && !self.settling.within().is_zero() {
            // One part of the core may get a request of the phone before it hears of this. A phone that was removed has to
            // register anew then, and one without its session may never hear of that.
            self.changed_by_core.insert(node, time);
            if self.settling.is_changing(node, time) {
                self.interrupt(node);
                return;
            }
        }
        let asks = matches!(
            order,
            Order::Phone(Command::OpenSession { .. } | Command::CloseSession(_))
        );
        if asks && !self.settling.within().is_zero() && self.settling.asks(node, time) {
            self.interrupt(node);
            return;
        }
        if self.is_lost(time, (node, contact), order) {
            return;
        }
        let is_registering = self.now.registering.contains(&node);
        match order {
            Order::Phone(Command::Register) => {
                if contact.reach != Reach::Away {
                    self.absences.starts_anew(node, time);
                }
                self.expect_registration(node);
            }
            // The AMF hears of the removal before a registration that starts at the
            // same time, which then goes on (TS 24.501 §5.5.2.3.5 d).
            Order::NetworkDeregister if is_registering => {}
            Order::Phone(Command::Deregister | Command::SwitchOff | Command::Vanish { .. })
            | Order::NetworkDeregister => {
                self.expect_gone(node);
            }
            Order::Phone(Command::OpenSession { session, .. }) => {
                self.expect_open((node, *session));
            }
            // The phone has not asked for it yet, and does not any more.
            Order::Phone(Command::CloseSession(session))
                if is_registering
                    || !contact.asks_at_once && self.now.opened.contains(&(node, *session)) =>
            {
                self.sessions.remove(&(node, *session));
                self.now.opened.remove(&(node, *session));
            }
            // A phone does not close a session that it only just asked for. And the SMF hears of
            // a release before a request that a phone sends at the same time.
            Order::Phone(Command::CloseSession(session)) | Order::NetworkCloseSession(session) => {
                self.expect_closed((node, *session));
            }
            Order::Phone(Command::Ping { session, .. }) => self.expect_answer((node, *session)),
            Order::Phone(
                Command::Move { .. }
                | Command::StopWanting(_)
                | Command::ChangeTraffic { .. }
                | Command::EndTraffic { .. },
            )
            | Order::Move { .. }
            | Order::ChangeTraffic { .. }
            | Order::ChangeData(_) => {}
            Order::Phone(Command::Misbehave { .. }) | Order::Misbehave { .. } => {
                self.expect_anything(node);
            }
        }
        self.expect_lost_answers(node);
        if self.without_slices.contains_key(&node) || self.misbehave.contains(&node) {
            self.expect_anything(node);
        }
    }

    fn await_contact(&mut self, phone: NodeId, order: &Order) {
        let is_new = self.refused.get(phone).is_none() && !self.had_contact.contains(&phone);
        if is_new && matches!(order, Order::Phone(Command::Register)) {
            self.awaited.insert(phone);
        }
    }

    /// The phone has connected to a gNB, or was turned away.
    pub(crate) fn reaches_gnb(&mut self, phone: NodeId) {
        self.had_contact.insert(phone);
        self.awaited.remove(&phone);
    }

    /// Whether the phone should have registered, but never reached a gNB.
    pub(crate) fn is_awaited(&self, phone: NodeId) -> bool {
        self.awaited.contains(&phone)
    }

    fn expect_registration(&mut self, phone: NodeId) {
        self.unpredictable.remove(&phone);
        if self.interrupted.remove(&phone) {
            self.now.recovering.insert(phone);
        }
        // It starts without any session.
        self.expect_gone(phone);
        self.now.registering.insert(phone);
        if self.refused.get(phone).is_none() {
            self.registered.insert(phone);
        }
    }

    /// Whether this order changes nothing that is expected for certain, because the phone hears no gNB or did not for a while.
    fn is_lost(&mut self, now: Time, (node, contact): (NodeId, Contact), order: &Order) -> bool {
        let is_by_core = matches!(
            order,
            Order::NetworkDeregister | Order::NetworkCloseSession(_)
        );
        let had_contact = self.had_contact.contains(&node);
        // After it was away, the core may still try to reach it where it was, or believe that it is connected.
        let is_called = contact.has_to_be_called && is_by_core;
        let may_miss = is_called && self.absences.had_one(node);
        let is_ping = matches!(order, Order::Phone(Command::Ping { .. }));
        if is_ping {
            // It sends the ping when it hears a gNB again, if that is soon. If not, the absence excuses it.
            return false;
        }
        let back = self.absences.catches_up_since(node);
        // If it lost the gNB while it registered, it tries again only after ten seconds.
        let is_late = self.absences.is_behind(node, now)
            && self.registered.contains(&node)
            && contact.reach == Reach::Near
            && !matches!(order, Order::Phone(Command::Register));
        if is_late || back.is_some_and(|back| self.settling.may_go_on(back, now)) {
            // With delays, it is still busy with what it wanted to do while it was away.
            self.expect_anything(node);
            return true;
        }
        if contact.reach != Reach::Away && !may_miss {
            return false;
        }
        if had_contact {
            // The core, the phone, or both hear of it only later, and what they had can be over by then.
            self.expect_anything(node);
            self.uncount(node);
            return true;
        }
        // The core does not know it yet.
        is_by_core
    }

    /// The most of what the phone was told shortly before and what this order can meet, and remembers the order.
    fn told_before(&mut self, now: Time, node: NodeId, order: &Order) -> Option<Told> {
        let new = Told::new(order);
        let is_recent = |since: Time| self.settling.may_go_on(since, now);
        let lately = Lately {
            time: now,
            is_ending: new == Told::Other,
        };
        let before = self.told_lately.insert(node, lately);
        let before = before.filter(|before| is_recent(before.time));
        let session = match order {
            Order::Phone(Command::OpenSession { session, .. } | Command::Ping { session, .. }) => {
                Some((node, *session))
            }
            _ => None,
        };
        let opened = session.and_then(|session| self.opened_lately.get(&session));
        let most = if before.is_some_and(|before| before.is_ending) {
            Some(Told::Other)
        } else if opened.copied().is_some_and(is_recent) {
            Some(Told::OpenSession)
        } else {
            // What else it was told changes nothing for a session.
            before.map(|_| Told::Ping)
        };
        if let Some(session) = session.filter(|_| new == Told::OpenSession) {
            self.opened_lately.insert(session, now);
        }
        most
    }

    /// Something happens in the run. The answer is whether it is a report of a phone that could not do what it was told
    /// because orders met on their way, because it came too early, or because it heard no gNB before.
    pub(crate) fn observe(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> bool {
        if let Some(phone) = self.settling.observe(event) {
            self.uncount(phone);
        }
        let EventKind::Reported(Event::Phone(report)) = &event.kind else {
            self.observe_others(event);
            return false;
        };
        let phone = event.node;
        let is_undone = settling::is_undone(report);
        let is_behind = self.absences.is_behind(phone, event.time);
        if is_behind
            && let ue::Event::SessionNotClosed { reason, .. } = report
            && !matches!(reason, ue::SessionFailure::NotOpen)
        {
            // It was told to, but has the session still, and does not try again.
            self.expect_anything(phone);
        }
        if self.settling.within().is_zero() {
            return is_undone && is_behind;
        }
        if settling::is_too_early(report) && self.settling.may_go_on(Time::ZERO, event.time) {
            self.interrupt(phone);
        }
        is_undone && self.has_met(phone, report, event.time)
    }

    /// Something happens that is no report of a phone.
    fn observe_others(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if self.settling.within().is_zero() {
            return;
        }
        if let Some(phone) = self.settling.loses_signaling(event) {
            self.interrupt(phone);
        }
        if let EventKind::Sent { message, .. } = &event.kind
            && matches!(message.with_keys(), Message::Uplink(Uplink::Connect { .. }))
            && let Some(&changed) = self.changed_by_core.get(&event.node)
            && self.settling.may_go_on(changed, event.time)
        {
            // It does not know yet what the core has done.
            self.interrupt(event.node);
        }
    }

    /// Whether the phone could not do this because of another order that was still on its way, or of what followed.
    fn has_met(&self, phone: NodeId, report: &ue::Event, now: Time) -> bool {
        let is_recovering = self.now.time == now && self.now.recovering.contains(&phone);
        let opened = match report {
            ue::Event::PingNotSent { session, .. } => self.opened_lately.get(&(phone, *session)),
            _ => None,
        };
        is_recovering
            || self.interrupted.contains(&phone)
            || self.absences.is_behind(phone, now)
            || opened.is_some_and(|&since| self.settling.may_go_on(since, now))
    }

    /// Orders to the phone met, so nothing is certain until it registers again.
    fn interrupt(&mut self, phone: NodeId) {
        self.expect_anything(phone);
        self.interrupted.insert(phone);
        self.uncount(phone);
    }

    /// Nobody can say how many pings and packets this phone gets, also because a gNB of it goes off, or is on again.
    pub(crate) fn uncount(&mut self, phone: NodeId) {
        self.uncounted_pings.insert(phone);
        self.uncounted_traffic.insert(phone);
    }

    /// A gNB of this phone goes off or is on again. Nobody can say how many packets that costs. Pings without an answer
    /// are excused only for some time.
    pub(crate) fn gnb_comes_or_goes(&mut self, phone: NodeId, now: Time) {
        self.absences.blinks(phone, now);
        self.uncounted_traffic.insert(phone);
    }

    /// The phone hears no gNB from now on.
    pub(crate) fn goes_away(&mut self, phone: NodeId) {
        self.uncounted_traffic.insert(phone);
        self.absences.begin(phone);
    }

    /// The connection of the phone failed, because its gNB is too far away or too weak.
    pub(crate) fn loses_link(&mut self, phone: NodeId, now: Time) {
        self.uncounted_traffic.insert(phone);
        self.absences.end(phone, now);
    }

    /// The phone has registered.
    pub(crate) fn registered(&mut self, phone: NodeId, now: Time) {
        let told = self.told_lately.get(&phone);
        let is_told = told.is_some_and(|told| self.settling.may_go_on(told.time, now));
        if !is_told && !self.settling.within().is_zero() {
            self.absences.registered(phone, now);
        }
    }

    /// Whether the phone may still be in the middle of something, because messages need time, so that nobody can
    /// say how it should be now.
    pub(crate) fn is_unsettled(&self, phone: NodeId, now: Time) -> bool {
        let told = self.told_lately.get(&phone);
        told.is_some_and(|told| self.settling.may_go_on(told.time, now))
            || self.settling.is_changing(phone, now)
            || self.was_turned_away(phone)
    }

    pub(crate) fn sessions_of(
        &self,
        phone: NodeId,
    ) -> impl Iterator<Item = (NodeId, PduSessionId)> {
        let from = self.sessions.range((phone, FIRST_SESSION)..);
        from.take_while(move |(other, _)| *other == phone).copied()
    }

    /// Whether the core refuses this phone, because its subscription is not valid or its device
    /// is not allowed.
    #[must_use]
    pub fn is_refused(&self, phone: NodeId) -> bool {
        self.refused.get(phone).is_some()
    }

    /// The slice of the phone that goes away at times, so that nobody can say what it can do
    /// then.
    #[must_use]
    pub fn slice_that_goes_away(&self, phone: NodeId) -> Option<Snssai> {
        self.without_slices.get(&phone).copied()
    }

    /// Whether a slice was full for the phone at some time, so that nobody can say what it could do.
    #[must_use]
    pub fn was_turned_away(&self, phone: NodeId) -> bool {
        self.turned_away.contains(&phone)
    }

    /// A slice has no room for this phone or its data session.
    pub(crate) fn turned_away(&mut self, phone: Supi) {
        self.turned_away.insert(phone_node(phone));
    }

    /// Whether this data session ends at this moment, of a phone that does not start anew at the same time.
    pub(crate) fn just_ended(&self, session: (NodeId, PduSessionId)) -> bool {
        self.now.closed.contains(&session) && !self.now.registering.contains(&session.0)
    }

    fn expect_open(&mut self, session: (NodeId, PduSessionId)) {
        if self.has_traffic(session) && self.unpredictable.contains(&session.0) {
            self.uncounted_traffic.insert(session.0);
        }
        // A phone does not open a session again that it has, also if it loses it at the same
        // time. If it only just started to register, it has none.
        if self.registered.contains(&session.0)
            && !self.just_ended(session)
            && self.sessions.insert(session)
        {
            self.now.opened.insert(session);
        }
    }

    /// A phone loses its data sessions when their slice goes away, and cannot register while none
    /// of its slices is there. Nobody can say here when that happens. If the slice in which the
    /// phone opens sessions never goes away, neither happens.
    fn expect_outages(&mut self, scenario: &Scenario) {
        let steps = scenario.timeline.values();
        let affected = steps.filter_map(|step| match &step.what {
            What::WithdrawSlice(withdrawal) => Some(withdrawal.slice),
            _ => None,
        });
        let affected: BTreeSet<_> = affected.gather();
        if affected.is_empty() {
            return;
        }
        for Phone {
            supi,
            slice,
            requested_slices,
            ..
        } in scenario.every_phone().into_values()
        {
            let subscribed = slice.as_ref().map(slice::from_ref);
            let subscribed = subscribed.unwrap_or(&scenario.network.slices);
            let default = subscribed.first();
            let requested = requested_slices.iter();
            let requested = requested.filter(|slice| subscribed.contains(slice));
            // The default one if the phone gets it, or else the lowest one.
            let first = requested.min_by_key(|slice| (default != Some(slice), **slice));
            let gone = first.or(default).filter(|slice| affected.contains(slice));
            if let Some(&slice) = gone {
                let node = phone_node(supi);
                self.expect_anything(node);
                self.uncounted_pings.insert(node);
                self.without_slices.insert(node, slice);
            }
        }
    }

    /// Whether the phone misbehaves at times without being told to. Then nobody can say what it can do, also after it was
    /// told to register.
    #[must_use]
    pub fn misbehaves_by_itself(&self, phone: NodeId) -> bool {
        self.misbehave.contains(&phone)
    }

    /// Some phones misbehave now and then because of their habits, and register again afterwards.
    fn expect_misbehavior(&mut self, scenario: &Scenario) {
        for phone in scenario.misbehaving_phones().map(phone_node) {
            self.expect_anything(phone);
            self.uncounted_pings.insert(phone);
            self.uncounted_traffic.insert(phone);
            self.misbehave.insert(phone);
        }
    }

    /// The phone loses this data session. If it had traffic there, some may still be on its way.
    fn expect_lost_traffic(&mut self, session: (NodeId, PduSessionId)) {
        if self.has_traffic(session) {
            self.uncounted_traffic.insert(session.0);
        }
    }

    fn has_traffic(&self, (phone, session): (NodeId, PduSessionId)) -> bool {
        let sessions = self.traffic.get(phone);
        self.changed_traffic.contains(&phone)
            || sessions.is_some_and(|sessions| sessions.contains(&session))
    }

    /// The phone or the network closes a data session, unless it is only just being opened.
    fn expect_closed(&mut self, session: (NodeId, PduSessionId)) {
        if !self.now.opened.contains(&session) && self.sessions.remove(&session) {
            self.now.closed.insert(session);
            self.expect_lost_traffic(session);
        }
    }

    /// The phone sends a ping. An answer comes if it has the data session, and nothing gets in the
    /// way.
    fn expect_answer(&mut self, session: (NodeId, PduSessionId)) {
        let (phone, _) = session;
        if self.unpredictable.contains(&phone) {
            self.uncounted_pings.insert(phone);
        }
        // A session that the phone only just asked for is not open yet.
        if self.sessions.contains(&session) && !self.now.opened.contains(&session) {
            *self.now.pings.entry(session).or_default() += 1;
            *self.answered_pings.entry(phone).or_default() += 1;
        }
    }

    /// Forgets the pings of this moment whose data session the phone has lost since.
    /// The phone does everything that it is told at one moment before any answer arrives.
    fn expect_lost_answers(&mut self, phone: NodeId) {
        let own = self.now.pings.range((phone, FIRST_SESSION)..);
        let own = own.take_while(|((other, _), _)| *other == phone);
        let lost = own.filter(|(session, _)| !self.sessions.contains(session));
        let lost: Vec<_> = lost.map(|(session, count)| (*session, *count)).collect();
        for (session, count) in lost {
            self.now.pings.remove(&session);
            let answered = self.answered_pings.entry(phone).or_default();
            *answered = answered.saturating_sub(count);
            if *answered == 0 {
                self.answered_pings.remove(&phone);
            }
            // Only some misbehavior makes the phone lose the answer.
            if self.unpredictable.contains(&phone) {
                self.uncounted_pings.insert(phone);
            }
        }
    }

    /// The phone misbehaves, so nothing is certain until it registers again.
    fn expect_anything(&mut self, phone: NodeId) {
        self.expect_gone(phone);
        self.unpredictable.insert(phone);
    }

    /// The phone is not registered after a step, and has no session.
    ///
    /// It does not look at the data sessions of the others, because there can be hundreds of
    /// thousands.
    fn expect_gone(&mut self, phone: NodeId) {
        self.registered.remove(&phone);
        let sessions = self.sessions.range((phone, FIRST_SESSION)..);
        let own = sessions.take_while(|(other, _)| *other == phone);
        let own: Vec<_> = own.copied().collect();
        for session in own {
            self.sessions.remove(&session);
            self.expect_lost_traffic(session);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;
    use std::time::Duration;

    use rusty_core_codec::{
        nas::sm::{PduAddress, SmCause},
        ngap::{NasPdu, RrcEstablishmentCause},
        session::SessionType,
        traffic::IpPacket,
    };
    use rusty_core_gnb as gnb;
    use rusty_core_node::{EventId, Input, Observed};

    use super::*;

    const PHONE: NodeId = NodeId::new(200, 1);
    const CONTACT: Contact = Contact {
        asks_at_once: true,
        has_to_be_called: false,
        reach: Reach::Registered,
    };

    fn session() -> PduSessionId {
        PduSessionId::new(1).unwrap()
    }

    fn open() -> Command {
        Command::OpenSession {
            session: session(),
            session_type: SessionType::Ipv4,
            dnn: None,
        }
    }

    fn ping() -> Command {
        Command::Ping {
            session: session(),
            to: Ipv4Addr::new(198, 51, 100, 1),
        }
    }

    /// What to expect after these orders, each with its time in milliseconds, if it takes so many seconds until
    /// everything is done.
    fn after(within: u64, orders: &[(u64, Command)]) -> Expected {
        let mut expected = Expected::default();
        expected.settling.set(Duration::from_secs(within));
        for (millis, order) in orders {
            let time = Time::from_nanos(millis * 1_000_000);
            expected.told(
                (time, false),
                (PHONE, CONTACT),
                &Order::Phone(order.clone()),
            );
        }
        expected
    }

    /// Only a phone that lost its gNB may still be registering, long after it was told to.
    #[test]
    fn a_phone_that_registers_late_is_open() {
        let late = Contact {
            reach: Reach::Near,
            ..CONTACT
        };
        let close = || Command::CloseSession(session());
        let (register, leave) = (Command::Register, Command::Deregister);
        for (first, loses_link, contact, order, is_late) in [
            (&register, true, late, close(), true),
            (&register, false, late, close(), false),
            (&register, true, CONTACT, close(), false),
            (&register, true, late, Command::Register, false),
            (&leave, true, late, close(), false),
        ] {
            let mut expected = after(0, &[(0, first.clone())]);
            if loses_link {
                expected.loses_link(PHONE, Time::ZERO);
            }
            let what = format!("{first:?}, {loses_link}, {order:?}");
            let now = Time::from_nanos(8_000_000_000);
            expected.told((now, false), (PHONE, contact), &Order::Phone(order));
            let is_open = expected.unpredictable.contains(&PHONE);
            assert_eq!(is_open, is_late, "{what}");
        }
    }

    /// Whether nobody can say how the phone is in the end, and how many answers it gets.
    fn is_open(expected: &Expected) -> [bool; 2] {
        let of = |phones: &BTreeSet<NodeId>| phones.contains(&PHONE);
        assert_eq!(
            of(&expected.uncounted_pings),
            of(&expected.uncounted_traffic)
        );
        [of(&expected.unpredictable), of(&expected.uncounted_pings)]
    }

    #[test]
    fn orders_meet_on_their_way_if_messages_need_time() {
        let (register, leave) = (|| Command::Register, || Command::Deregister);
        for (first, second, met) in [
            (register(), open(), [false, false]),
            (register(), ping(), [false, false]),
            (open(), ping(), [false, true]),
            (ping(), ping(), [false, false]),
            (ping(), open(), [false, false]),
            (open(), register(), [true, true]),
            (ping(), register(), [true, true]),
            (ping(), leave(), [true, true]),
            (leave(), ping(), [true, true]),
            (leave(), register(), [true, true]),
        ] {
            let orders = |millis: u64| [(5000, first.clone()), (5000 + millis, second.clone())];
            let what = format!("{first:?}, {second:?}");
            assert_eq!(is_open(&after(1, &orders(1000))), met, "{what}");
            // This is what holds without delays.
            let apart = is_open(&after(0, &orders(1000)));
            assert_eq!(is_open(&after(1, &orders(1001))), apart, "{what}");
        }
    }

    /// The most that it was told still counts, although something else came between.
    #[test]
    fn what_was_told_before_the_last_order_counts_too() {
        let orders = [(0, Command::Deregister), (900, ping()), (1800, ping())];
        assert_eq!(is_open(&after(1, &orders)), [true, true]);
        let other_session = |order| match order {
            Command::Ping { to, .. } => Command::Ping {
                session: PduSessionId::new(2).unwrap(),
                to,
            },
            order => order,
        };
        let orders = [(0, open()), (900, other_session(ping())), (1000, ping())];
        assert_eq!(is_open(&after(1, &orders)), [false, true]);
    }

    /// Pings that follow each other closely do not make the time longer, and one over another session does not meet it.
    #[test]
    fn what_was_told_long_ago_does_not_count() {
        let pings = [900, 1800, 2700].map(|millis| (millis, ping()));
        let left = [(0, Command::Deregister)];
        let after_left = after(1, &[&left[..], &pings[1..]].concat());
        assert_eq!(is_open(&after_left), is_open(&after(0, &left)));
        let opened = [(0, Command::Register), (1, open())];
        let orders = [&opened[..], &pings[1..]].concat();
        assert_eq!(is_open(&after(1, &orders)), [false, false]);
        let other = Command::OpenSession {
            session: PduSessionId::new(2).unwrap(),
            session_type: SessionType::Ipv4,
            dnn: None,
        };
        let orders = [&[(500, other)], &pings[..]].concat();
        assert_eq!(is_open(&after(1, &orders)), [false, false]);
    }

    /// A packet that met a change on the way makes only the pings and the traffic of its phone uncertain.
    #[test]
    fn a_late_packet_is_not_counted() {
        let (gnb, upf) = (NodeId::new(100, 0), NodeId::new(1, 0));
        let address = Ipv4Addr::new(10, 0, 0, 1);
        let opened = Event::from(ue::Event::SessionOpened {
            session: session(),
            session_type: SessionType::Ipv4,
            address: Some(PduAddress::V4(address)),
            dnn: None,
        });
        let signaling = Message::Uplink(Uplink::Nas(NasPdu(vec![])));
        // Version and length, and that it has 20 octets.
        let mut octets = vec![0x45, 0, 0, 20, 0, 0, 0, 0, 0, 17, 0, 0];
        octets.extend(
            [Ipv4Addr::new(198, 51, 100, 1), address]
                .map(|it| it.octets())
                .concat(),
        );
        let packet = Message::N6(IpPacket {
            octets,
            stands_for: None,
            departure: None,
        });
        let dropped = Event::from(gnb::Event::PacketDropped(gnb::DropReason::UnknownSession));
        let mut expected = after(1, &[]);
        for (node, kind) in [
            (PHONE, EventKind::Reported(&opened)),
            (
                PHONE,
                EventKind::Sent {
                    to: gnb,
                    message: Observed::new(&signaling),
                },
            ),
            (
                gnb,
                EventKind::Input(Input::Message {
                    from: upf,
                    message: Observed::new(&packet),
                }),
            ),
            (gnb, EventKind::Reported(&dropped)),
        ] {
            assert_eq!(is_open(&expected), [false, false]);
            expected.observe(&RunEvent {
                id: EventId::default(),
                cause: None,
                time: Time::from_nanos(5_000_000_000),
                node,
                kind,
                is_excused: false,
            });
        }
        assert_eq!(is_open(&expected), [false, true]);
    }

    /// What the phone reports after these orders, if it takes one second until everything is done. The second answer is whether
    /// the last report has an excuse.
    fn reports(
        orders: &[(u64, Command)],
        reports: impl IntoIterator<Item = (u64, ue::Event)>,
    ) -> (Expected, bool) {
        let mut expected = after(1, orders);
        let mut is_excused = false;
        for (millis, report) in reports {
            is_excused = expected.observe(&RunEvent {
                id: EventId::default(),
                cause: None,
                time: Time::from_nanos(millis * 1_000_000),
                node: PHONE,
                kind: EventKind::Reported(&report.into()),
                is_excused: false,
            });
        }
        (expected, is_excused)
    }

    /// What a phone could not do because of orders that met is not wrong until it has registered again.
    #[test]
    fn orders_that_met_explain_what_a_phone_cannot_do() {
        let session = session();
        let not_open = ue::Event::PingNotSent {
            session,
            reason: ue::SendFailure::NotOpen,
        };
        let reason = ue::SessionFailure::InUse;
        let not_opened = || ue::Event::SessionNotOpened { session, reason };
        let not_closed = ue::Event::SessionNotClosed { session, reason };
        let (leave, close) = (Command::Deregister, Command::CloseSession(session));
        let register = |millis| (millis, Command::Register);
        let met = [(5000, open()), (5500, close)];
        let again = [met.clone().as_slice(), &[register(8000)]].concat();
        let opening = [(5000, open()), (5500, ping())];
        let other_session = ue::Event::PingNotSent {
            session: PduSessionId::new(2).unwrap(),
            reason: ue::SendFailure::NotOpen,
        };
        let registering = [register(5000), (5500, ping())];
        let left = [(5000, leave.clone()), (5500, leave)];
        for (orders, report, is_explained) in [
            (&met[..], (5500, not_opened()), true),
            (&met, (9000, not_opened()), true),
            (&met, (9000, not_closed), true),
            (&met, (9000, not_open.clone()), true),
            (&met[..1], (5500, not_opened()), false),
            // It says only now that it gave up what it was told before.
            (&again, (8000, not_opened()), true),
            (&again, (8001, not_opened()), false),
            (&opening, (6000, not_open.clone()), true),
            // Another ping since then changes nothing.
            (&opening, (6001, not_open.clone()), false),
            (&opening, (5500, other_session), false),
            (&opening, (6000, not_opened()), false),
            (&registering, (5500, not_open), false),
            (&left, (5500, ue::Event::NothingToLeave), true),
        ] {
            let what = format!("{orders:?}, {report:?}");
            let (_, is_excused) = reports(orders, [report]);
            assert_eq!(is_excused, is_explained, "{what}");
        }
    }

    /// Shortly after the start, a gNB may not have reached the core yet, and the SMF not its UPF.
    #[test]
    fn a_phone_can_come_too_early() {
        let turned_away = || ue::Event::RegistrationFailed(ue::Failure::NoConnection);
        let refused = |cause| ue::Event::SessionNotOpened {
            session: session(),
            reason: ue::SessionFailure::Rejected(cause),
        };
        let no_upf = || refused(SmCause::InsufficientResources);
        for (millis, report, is_too_early) in [
            (1000, turned_away(), true),
            (1001, turned_away(), false),
            (1000, no_upf(), true),
            (1001, no_upf(), false),
            (1000, refused(SmCause::MissingOrUnknownDnn), false),
        ] {
            let what = format!("{report:?} after {millis} ms");
            let (expected, _) = reports(&[(0, Command::Register)], [(millis, report)]);
            assert_eq!(is_open(&expected), [is_too_early; 2], "{what}");
        }
    }

    #[test]
    fn a_phone_is_unsettled_for_a_while() {
        let expected = after(1, &[(5000, Command::Register)]);
        let at = |millis: u64| Time::from_nanos(millis * 1_000_000);
        assert!(expected.is_unsettled(PHONE, at(6000)));
        assert!(!expected.is_unsettled(PHONE, at(6001)));
        let expected = after(0, &[(5000, Command::Register)]);
        assert!(!expected.is_unsettled(PHONE, at(5000)));
    }

    /// If the core removes a phone that signals, it may get a request of the phone afterwards. Of another order, this makes
    /// nothing uncertain.
    #[test]
    fn a_phone_that_signals_can_meet_its_removal() {
        let message = Message::Uplink(Uplink::Nas(NasPdu(vec![])));
        let time = |millis: u64| Time::from_nanos(millis * 1_000_000);
        for (order, millis, met) in [
            (Order::NetworkDeregister, 6000, true),
            (Order::NetworkDeregister, 6001, false),
            (Order::Phone(ping()), 6000, false),
        ] {
            let mut expected = after(1, &[(0, Command::Register)]);
            expected.settling.observe(&RunEvent {
                id: EventId::default(),
                cause: None,
                time: time(5000),
                node: PHONE,
                kind: EventKind::Sent {
                    to: NodeId::new(100, 0),
                    message: Observed::new(&message),
                },
                is_excused: false,
            });
            expected.told((time(millis), false), (PHONE, CONTACT), &order);
            assert_eq!(is_open(&expected), [met; 2], "{order:?} at {millis} ms");
        }
    }

    /// A sleeping phone may be called when the core removes it, and only connects afterwards.
    #[test]
    fn a_phone_that_connects_can_meet_its_removal() {
        let connect = || Uplink::Connect {
            cause: RrcEstablishmentCause::MtAccess,
            s_tmsi: None,
            nas: NasPdu(vec![]),
            attempt: None,
            can_use_two: false,
        };
        let time = |millis: u64| Time::from_nanos(millis * 1_000_000);
        for (order, uplink, millis, met) in [
            (Order::NetworkDeregister, connect(), 6000, true),
            (Order::NetworkDeregister, connect(), 6001, false),
            // It says that it leaves.
            (
                Order::NetworkDeregister,
                Uplink::Nas(NasPdu(vec![])),
                5500,
                false,
            ),
            (Order::Phone(ping()), connect(), 5500, false),
        ] {
            let mut expected = after(1, &[(0, Command::Register)]);
            expected.told((time(5000), false), (PHONE, CONTACT), &order);
            let what = format!("{order:?}, {uplink:?} at {millis} ms");
            expected.observe(&RunEvent {
                id: EventId::default(),
                cause: None,
                time: time(millis),
                node: PHONE,
                kind: EventKind::Sent {
                    to: NodeId::new(100, 0),
                    message: Observed::new(&Message::Uplink(uplink)),
                },
                is_excused: false,
            });
            assert_eq!(is_open(&expected), [met; 2], "{what}");
        }
    }

    /// Phones also signal without an order, for example when they move to another gNB.
    #[test]
    fn a_phone_that_signals_is_unsettled() {
        let mut expected = after(1, &[]);
        let time = |millis: u64| Time::from_nanos(millis * 1_000_000);
        let message = Message::Uplink(Uplink::Nas(NasPdu(vec![])));
        expected.settling.observe(&RunEvent {
            id: EventId::default(),
            cause: None,
            time: time(5000),
            node: PHONE,
            kind: EventKind::Sent {
                to: NodeId::new(100, 0),
                message: Observed::new(&message),
            },
            is_excused: false,
        });
        assert!(expected.is_unsettled(PHONE, time(6000)));
        assert!(!expected.is_unsettled(PHONE, time(6001)));
    }
}
