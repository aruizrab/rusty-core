//! What should be true at the end of a run, worked out from what phones were told so far.

use std::slice;

use rusty_core_node::{NodeId, Time};
use rusty_core_scenario::{Phone, Scenario, What};
use rusty_core_types::{
    Gather as _, PduSessionId, Snssai,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_ue::Command;
use serde::{Deserialize, Serialize};

use crate::{
    absences::Absences,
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
    /// misbehaved after they last registered, or because all of their slices go away at times.
    pub unpredictable: BTreeSet<NodeId>,
    /// The phones that have been registered. If one of them hears no gNB later, nobody can say what the core
    /// knows about it.
    pub(crate) had_network: BTreeSet<NodeId>,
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
    /// The data sessions that traffic uses, of the phones that have some. It runs while a phone has
    /// them.
    traffic: ByPhone<BTreeSet<PduSessionId>>,
    /// The phones that the core refuses.
    refused: ByPhone<()>,
    /// The phones whose slices go away at times, with the one that does.
    #[serde(with = "crate::pairs")]
    without_slices: BTreeMap<NodeId, Snssai>,
    /// Whether the network has limits, from the start or because of a step, so that nobody can say what happens.
    pub has_limits: bool,
    /// Whether packets of phones were dropped because of a rate, so that nobody can say how much of what they send and
    /// ask for arrives.
    pub(crate) has_dropped: bool,
    now: Now,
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
    opened: BTreeSet<(NodeId, PduSessionId)>,
    closed: BTreeSet<(NodeId, PduSessionId)>,
    /// How many pings should be answered.
    #[serde(with = "crate::pairs")]
    pings: BTreeMap<(NodeId, PduSessionId), u64>,
}

/// The most that a phone was told at one moment.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Told {
    Register,
    /// Something that needs a data session, or opens one.
    UseSession,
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
    pub(crate) hears_gnb: bool,
}

impl Told {
    const fn new(order: &Order) -> Self {
        match order {
            Order::Phone(Command::Register) => Self::Register,
            Order::Phone(Command::OpenSession { .. } | Command::Ping { .. }) => Self::UseSession,
            Order::Phone(
                Command::CloseSession(_)
                | Command::StopWanting(_)
                | Command::Move { .. }
                | Command::Deregister
                | Command::SwitchOff
                | Command::Vanish { .. }
                | Command::Misbehave { .. },
            )
            | Order::Move { .. }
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
        expected.expect_outages(scenario);
        expected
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
        self.traffic.extend(traffic);
        self.expect_outages(all);
        if self.now.time == now {
            // Nobody knows how far the phones got with what they were told before.
            self.now.is_mixed = true;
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
        if matches!(order, Order::Move { .. } | Order::ChangeData(_)) {
            // Neither its registration nor its sessions depend on that.
            return;
        }
        if time != self.now.time {
            self.now = Now {
                time,
                ..Now::default()
            };
        }
        self.now.is_mixed |= is_reaction;
        let new = Told::new(order);
        let before = self.now.told.get(&node).copied();
        self.now
            .told
            .insert(node, before.map_or(new, |before| before.max(new)));
        if self.now.is_mixed
            && let Some(before) = before
        {
            if before == Told::Other || new != Told::UseSession {
                // Nobody can say how far the phone and the network were with the other orders.
                self.expect_anything(node);
                self.uncounted_pings.insert(node);
                self.uncounted_traffic.insert(node);
                return;
            }
            if before == Told::UseSession {
                // Nor whether its data session was open yet.
                self.uncounted_pings.insert(node);
                self.uncounted_traffic.insert(node);
            }
        }
        let is_called = contact.has_to_be_called
            && matches!(
                order,
                Order::NetworkDeregister | Order::NetworkCloseSession(_)
            );
        // After it was away, the core may still try to reach it where it was, or believe that it is connected.
        let may_miss = is_called && self.absences.had_one(node) && self.had_network.contains(&node);
        if !contact.hears_gnb || may_miss {
            if matches!(order, Order::Phone(Command::Ping { .. })) {
                // It sends the ping when it hears a gNB again, if that is soon.
            } else if self.had_network.contains(&node) {
                // The core, the phone, or both hear of it only later, and what they had can be over by then.
                self.expect_anything(node);
                self.uncounted_pings.insert(node);
                self.uncounted_traffic.insert(node);
                return;
            } else if let Order::NetworkDeregister | Order::NetworkCloseSession(_) = order {
                // The core does not know it yet.
                return;
            }
        }
        let is_registering = self.now.registering.contains(&node);
        match order {
            Order::Phone(Command::Register) => {
                self.unpredictable.remove(&node);
                // It starts without any session.
                self.expect_gone(node);
                self.now.registering.insert(node);
                if self.refused.get(node).is_none() {
                    self.registered.insert(node);
                }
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
            Order::Phone(Command::Move { .. } | Command::StopWanting(_))
            | Order::Move { .. }
            | Order::ChangeData(_) => {}
            Order::Phone(Command::Misbehave { .. }) | Order::Misbehave { .. } => {
                self.expect_anything(node);
            }
        }
        self.expect_lost_answers(node);
        if self.without_slices.contains_key(&node) {
            self.expect_anything(node);
        }
    }

    /// A gNB of the phone goes off, or is on again. What the phone sent meanwhile may be lost.
    pub(crate) fn loses_signal(&mut self, phone: NodeId) {
        self.uncounted_pings.insert(phone);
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

    /// The phone has registered, so it has a network.
    pub(crate) fn registered(&mut self, phone: NodeId) {
        self.had_network.insert(phone);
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

    /// The phone loses this data session. If it had traffic there, some may still be on its way.
    fn expect_lost_traffic(&mut self, session: (NodeId, PduSessionId)) {
        if self.has_traffic(session) {
            self.uncounted_traffic.insert(session.0);
        }
    }

    fn has_traffic(&self, (phone, session): (NodeId, PduSessionId)) -> bool {
        let sessions = self.traffic.get(phone);
        sessions.is_some_and(|sessions| sessions.contains(&session))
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
