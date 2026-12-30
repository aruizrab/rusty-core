//! What should be true at the end of a run, worked out from what phones were told so far.

use std::collections::{BTreeMap, BTreeSet};
use std::slice;

use rusty_core_node::{NodeId, Time};
use rusty_core_scenario::{Gnb, Phone, Scenario, What};
use rusty_core_types::{PduSessionId, Snssai};
use rusty_core_ue::Command;
use serde::{Deserialize, Serialize};

use crate::{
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
    /// The phones of which nobody can say how many pings are answered, because they sent some
    /// in such a state, because of their slices, or at the very moment when they started to misbehave.
    pub uncounted_pings: BTreeSet<NodeId>,
    /// The phones of which nobody can say how much of their traffic arrives, because they left the
    /// network, lost the data session or misbehaved while they had some, or before it started.
    pub uncounted_traffic: BTreeSet<NodeId>,
    /// The steps that never began although they are not optional, and why.
    pub missed: BTreeMap<String, Missing>,
    /// The steps that the end of the run cut short although they are not optional, and how many
    /// times somebody would still have done them.
    pub cut_short: BTreeMap<String, u64>,
    /// In which data session a phone has traffic.
    traffic: BTreeMap<NodeId, PduSessionId>,
    /// The phones that the core refuses.
    refused: ByPhone<()>,
    /// The phones whose slices go away at times, with the one that does.
    #[serde(with = "crate::pairs")]
    without_slices: BTreeMap<NodeId, Snssai>,
    /// The phones with a contract that leaves out areas of this network.
    left_out: BTreeMap<NodeId, LeftOut>,
    /// Whether the network has limits, from the start or because of a step, so that nobody can say what happens.
    pub has_limits: bool,
    /// Whether packets of phones were dropped because of a rate, so that nobody can say how much of what they send and
    /// ask for arrives.
    pub(crate) has_dropped: bool,
    now: Now,
}

/// What the contract of a phone leaves out.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum LeftOut {
    /// The place where it always is.
    Here,
    /// Some place that it may come to, so that nobody can say here when its data sessions open.
    Elsewhere,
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

impl Told {
    const fn new(order: &Order) -> Self {
        match order {
            Order::Phone(Command::Register) => Self::Register,
            Order::Phone(
                Command::OpenSession { .. } | Command::Ping { .. } | Command::StartTraffic { .. },
            ) => Self::UseSession,
            Order::Phone(
                Command::CloseSession(_)
                | Command::Deregister
                | Command::SwitchOff
                | Command::Vanish { .. }
                | Command::Misbehave { .. },
            )
            | Order::NetworkDeregister
            | Order::NetworkCloseSession(_)
            | Order::ChangeAccount(_)
            | Order::Misbehave { .. } => Self::Other,
        }
    }
}

impl Expected {
    /// `refused` has the phones that the core refuses.
    pub(crate) fn new(scenario: &Scenario, refused: ByPhone<()>) -> Self {
        let mut expected = Self {
            refused,
            has_limits: scenario.has_limits(),
            ..Self::default()
        };
        expected.expect_outages(scenario);
        expected.expect_left_out(scenario);
        expected
    }

    /// Something is added to the run now. `all` has everything, and `refused` the new phones that
    /// the core refuses.
    pub(crate) fn change(&mut self, all: &Scenario, refused: ByPhone<()>, now: Time) {
        self.refused.extend(refused);
        self.has_limits |= all.has_limits();
        self.expect_outages(all);
        self.expect_left_out(all);
        if self.now.time == now {
            // Nobody knows how far the phones got with what they were told before.
            self.now.is_mixed = true;
        }
    }

    /// A phone, or the network about it, is told this. `is_reaction` says whether that is because
    /// of something that happened at this very moment.
    pub(crate) fn told(&mut self, time: Time, is_reaction: bool, node: NodeId, order: &Order) {
        if matches!(order, Order::ChangeAccount(_)) {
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
            Order::ChangeAccount(_) => {}
            Order::Phone(Command::Deregister | Command::SwitchOff | Command::Vanish { .. })
            | Order::NetworkDeregister => {
                self.expect_gone(node);
            }
            Order::Phone(Command::OpenSession { session, .. }) => {
                self.expect_open((node, *session));
            }
            // The phone has not asked for it yet, and does not any more.
            Order::Phone(Command::CloseSession(session)) if is_registering => {
                self.sessions.remove(&(node, *session));
            }
            // A phone does not close a session that it only just asked for. And the SMF hears of
            // a release before a request that a phone sends at the same time.
            Order::Phone(Command::CloseSession(session)) | Order::NetworkCloseSession(session) => {
                self.expect_closed((node, *session));
            }
            Order::Phone(Command::Ping { session, .. }) => self.expect_answer((node, *session)),
            Order::Phone(Command::StartTraffic { session, .. }) => {
                self.traffic.insert(node, *session);
                if self.unpredictable.contains(&node) {
                    self.uncounted_traffic.insert(node);
                }
            }
            Order::Phone(Command::Misbehave { .. }) | Order::Misbehave { .. } => {
                self.expect_anything(node);
            }
        }
        self.expect_lost_answers(node);
        if let Some(session) = self.traffic.get(&node)
            && interrupts(order, *session)
        {
            self.uncounted_traffic.insert(node);
        }
        if self.without_slices.contains_key(&node) {
            self.expect_anything(node);
        }
    }

    /// Whether the core refuses this phone, because its subscription is not valid or its device
    /// is not allowed.
    #[must_use]
    pub fn is_refused(&self, phone: NodeId) -> bool {
        self.refused.get(phone).is_some()
    }

    /// Whether nobody can say which data sessions this phone has open, because it moves and its
    /// contract leaves out areas.
    #[must_use]
    pub fn has_unknown_sessions(&self, phone: NodeId) -> bool {
        self.left_out.get(&phone) == Some(&LeftOut::Elsewhere)
    }

    /// Whether its contract leaves out areas where the phone is or may come to, so that it cannot use data sessions
    /// there.
    #[must_use]
    pub fn is_left_out(&self, phone: NodeId) -> bool {
        self.left_out.contains_key(&phone)
    }

    /// The slice of the phone that goes away at times, so that nobody can say what it can do
    /// then.
    #[must_use]
    pub fn slice_that_goes_away(&self, phone: NodeId) -> Option<Snssai> {
        self.without_slices.get(&phone).copied()
    }

    fn expect_open(&mut self, session: (NodeId, PduSessionId)) {
        // A phone does not open a session again that it has, also if it loses it at the same
        // time. If it only just started to register, it has none.
        if self.registered.contains(&session.0)
            && !self.left_out.contains_key(&session.0)
            && (self.now.registering.contains(&session.0) || !self.now.closed.contains(&session))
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
        let affected: BTreeSet<_> = affected.collect();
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

    /// A phone opens no data session where its contract leaves it out.
    fn expect_left_out(&mut self, scenario: &Scenario) {
        let mut contracts = scenario.contracts.values();
        if contracts.all(|contract| contract.areas.is_none()) {
            return;
        }
        for phone in scenario.every_phone().into_values() {
            let contract = phone
                .contract
                .and_then(|name| scenario.contracts.get(&name));
            let Some(areas) = contract.and_then(|contract| contract.areas.as_ref()) else {
                continue;
            };
            let serves = |gnb: &Gnb| areas.serves(gnb.tracking_area);
            let mut gnbs = scenario.gnbs.values();
            let is_served = if phone.movement.is_none() || !gnbs.clone().any(serves) {
                scenario.gnbs.get(&phone.gnb).is_some_and(serves)
            } else if gnbs.all(serves) {
                true
            } else {
                let node = phone_node(phone.supi);
                self.left_out.insert(node, LeftOut::Elsewhere);
                self.uncounted_pings.insert(node);
                self.uncounted_traffic.insert(node);
                continue;
            };
            if !is_served {
                self.left_out.insert(phone_node(phone.supi), LeftOut::Here);
            }
        }
    }

    /// The phone or the network closes a data session, unless it is only just being opened.
    fn expect_closed(&mut self, session: (NodeId, PduSessionId)) {
        if !self.now.opened.contains(&session) && self.sessions.remove(&session) {
            self.now.closed.insert(session);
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
        }
    }
}

/// Whether traffic in this data session can get lost because of what the phone is told.
fn interrupts(order: &Order, session: PduSessionId) -> bool {
    match order {
        Order::NetworkDeregister | Order::Misbehave { .. } => true,
        Order::NetworkCloseSession(closed) => *closed == session,
        Order::ChangeAccount(_) => false,
        Order::Phone(command) => match command {
            Command::Register
            | Command::Deregister
            | Command::SwitchOff
            | Command::Vanish { .. }
            | Command::Misbehave { .. } => true,
            Command::CloseSession(closed) => *closed == session,
            Command::OpenSession { .. } | Command::Ping { .. } | Command::StartTraffic { .. } => {
                false
            }
        },
    }
}
