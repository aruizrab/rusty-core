//! The links between gNBs, core and data networks.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroU64,
    time::Duration,
};

use rusty_core_limits::Link;
use rusty_core_node::{NodeId, Time};
use rusty_core_sim::{Carried, Report, Reports, pairs};
use rusty_core_types::Random;
use serde::{Deserialize, Serialize};

use super::{
    Limit, LimitEvent, LinkKind, LinkLimits, NetworkLimits, UNLIMITED,
    changes::{self, Changes},
    fullness::{self, Fullness, Where},
    load::{Load, cut, sent_over},
};
use crate::{Event, Message};

/// SCTP waits for so long before it sends something again, and each time twice as long, up to the highest
/// value (RFC 9260 §6.3.1, §6.3.3, §16).
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// One direction of a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct Place {
    pub(super) kind: LinkKind,
    pub(super) from: NodeId,
    pub(super) to: NodeId,
}

/// The links that have limits, and what waits for them.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Links {
    of_kind: BTreeMap<LinkKind, LinkLimits>,
    of_gnbs: BTreeMap<NodeId, BTreeMap<LinkKind, LinkLimits>>,
    of_upfs: BTreeMap<NodeId, BTreeMap<LinkKind, LinkLimits>>,
    /// Between a gNB and a UPF.
    #[serde(with = "pairs")]
    of_pairs: BTreeMap<(NodeId, NodeId), LinkLimits>,
    /// Those on which something was sent.
    #[serde(with = "pairs")]
    used: BTreeMap<Place, Wire>,
    /// When which of them has to act next.
    wakes: BTreeSet<(Time, Place)>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Wire {
    link: Link<Waiting>,
    limits: LinkLimits,
    fullness: Fullness,
    /// Signaling that found no room, and what came after it.
    unsent: VecDeque<Unsent>,
    /// When the first of these is sent again, and how long it waits for that. Without a time, it goes as soon as
    /// there is room.
    again: Option<(Time, Duration)>,
    /// Its entry in the wakes.
    wake: Option<Time>,
}

/// Signaling that SCTP sends again.
#[derive(Clone, Serialize, Deserialize)]
struct Unsent {
    carried: Carried<Message>,
    since: Time,
}

#[derive(Clone, Serialize, Deserialize)]
struct Waiting {
    carried: Carried<Message>,
    /// When it was sent for the first time.
    since: Time,
    /// How long it would have taken alone, or a single packet of it.
    alone: Duration,
    header: u64,
    too_long: Time,
}

impl Links {
    pub(super) fn new(limits: &NetworkLimits) -> Self {
        Self {
            of_kind: limits.links.clone(),
            of_gnbs: limits.of_gnbs.clone(),
            of_upfs: limits.of_upfs.clone(),
            of_pairs: limits.of_pairs.clone(),
            ..Self::default()
        }
    }

    /// The link on which a message is sent, and its limits now. `None` if no link ever has some.
    pub(super) fn of(
        &self,
        carried: &Carried<Message>,
        changes: &Changes,
    ) -> Option<(Place, LinkLimits)> {
        let has_usual = !self.of_kind.is_empty() || !self.of_gnbs.is_empty();
        if !has_usual && self.of_upfs.is_empty() && changes.is_empty() {
            return None;
        }
        let kind = kind(&carried.message)?;
        let Carried { from, to, .. } = *carried;
        let place = Place { kind, from, to };
        Some((place, changes.link(place, self.usual(place))))
    }

    /// What a link carries without any step.
    fn usual(&self, Place { kind, from, to }: Place) -> LinkLimits {
        if kind == LinkKind::N3
            && !self.of_pairs.is_empty()
            && let Some(limits) = [(from, to), (to, from)]
                .iter()
                .find_map(|ends| self.of_pairs.get(ends))
        {
            return *limits;
        }
        let of_gnb = || self.of_gnbs.get(&from).or_else(|| self.of_gnbs.get(&to));
        let of_upf = || self.of_upfs.get(&from).or_else(|| self.of_upfs.get(&to));
        let own = match kind {
            LinkKind::N2 => of_gnb(),
            LinkKind::N3 => of_upf().or_else(of_gnb),
            LinkKind::Xn => self.of_gnbs.get(&from),
            LinkKind::N4 | LinkKind::N6 => of_upf(),
            LinkKind::Sbi => None,
        };
        let limits = own.unwrap_or(&self.of_kind).get(&kind);
        limits.copied().unwrap_or_default()
    }

    /// The rate at which a link sends. If there is no limit any more, that is `None` once nothing is left of what waited.
    pub(super) fn rate_of(&mut self, place: Place, limits: LinkLimits) -> Option<NonZeroU64> {
        limits.rate.or_else(|| {
            let wire = self.used.get(&place)?;
            if wire.fullness.count() == 0 && wire.unsent.is_empty() {
                self.used.remove(&place);
                return None;
            }
            Some(UNLIMITED)
        })
    }

    /// A step changed the limits of some links. What waits goes on with the new ones.
    pub(super) fn change(&mut self, now: Time, links: changes::Links, changes: &Changes) {
        let places = self.used.keys().copied();
        let places: Vec<_> = places.filter(|&place| links.have(place)).collect();
        for place in places {
            let limits = changes.link(place, self.usual(place));
            if let Some(wire) = self.used.get_mut(&place) {
                wire.limits = limits;
                wire.link.set_rate(now, limits.rate.unwrap_or(UNLIMITED));
            }
            self.wake_later(place);
        }
    }

    /// How many messages wait.
    pub(super) fn keeps(&self) -> usize {
        let wires = self.used.values();
        wires
            .map(|wire| wire.fullness.count() + wire.unsent.len())
            .sum()
    }

    pub(super) fn next_time(&self) -> Option<Time> {
        self.wakes.first().map(|&(time, _)| time)
    }

    /// Sends a message on a link with this rate.
    pub(super) fn push(
        &mut self,
        now: Time,
        place: Place,
        (rate, limits): (NonZeroU64, LinkLimits),
        full_after: Duration,
        carried: Carried<Message>,
        reports: &mut Reports<'_, Event>,
    ) {
        let wire = self.used.entry(place).or_insert_with(|| Wire {
            link: Link::new(rate),
            limits,
            fullness: Fullness::default(),
            unsent: VecDeque::new(),
            again: None,
            wake: None,
        });
        if matches!(carried.message, Message::N2(_) | Message::Xn(_)) {
            let since = now;
            wire.unsent.push_back(Unsent { carried, since });
            if wire.unsent.len() == 1 {
                wire.send_unsent(now, place, full_after, true, reports);
            }
        } else {
            wire.send_once(now, place, full_after, carried, reports);
        }
        self.wake_later(place);
    }

    /// Lets the first link act that has something to do. The answer is what is sent, and how long it still takes.
    pub(super) fn act(
        &mut self,
        now: Time,
        full_after: Duration,
        reports: &mut Reports<'_, Event>,
    ) -> Option<(Random, Carried<Message>)> {
        let &(_, place) = self.wakes.first()?;
        let wire = self.used.get_mut(&place)?;
        let passed = wire.act(now, place, full_after, reports);
        let delay = wire.limits.delay;
        self.wake_later(place);
        passed.map(|carried| (delay, carried))
    }

    /// A node forgets what it wanted to send again.
    pub(super) fn restarted(
        &mut self,
        node: NodeId,
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        self.take(|place| place.from == node, None, reports)
    }

    /// Two nodes lost their connection. The answer is what waited between them, in the order in which it was sent.
    pub(super) fn give_up(
        &mut self,
        now: Time,
        ends: [NodeId; 2],
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        let between = |place: Place| is_between(ends, [place.from, place.to]);
        self.take(between, Some(now), reports)
    }

    /// Takes away what is sent again on some links, and with a time also what waits in them then.
    fn take(
        &mut self,
        of: impl Fn(Place) -> bool,
        in_link_at: Option<Time>,
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        let mut taken = Vec::new();
        let places: Vec<_> = self.used.keys().copied().filter(|&it| of(it)).collect();
        for place in places {
            let Some(wire) = self.used.get_mut(&place) else {
                continue;
            };
            for (before, waiting) in in_link_at
                .into_iter()
                .flat_map(|now| wire.link.remove_all(now))
            {
                let mut carried = waiting.carried;
                wire.fullness.leaves(waiting.too_long, carried.cause);
                cut(&mut carried.message, waiting.header, before, u64::MAX);
                taken.push((waiting.since, carried));
            }
            wire.again = None;
            let unsent = wire.unsent.drain(..);
            taken.extend(unsent.map(|Unsent { carried, since }| (since, carried)));
            wire.free(place, reports);
            self.wake_later(place);
        }
        taken.sort_by_key(|&(since, _)| since);
        taken.into_iter().map(|(_, carried)| carried).collect()
    }

    /// Notes when a link has to act next.
    fn wake_later(&mut self, place: Place) {
        let Some(wire) = self.used.get_mut(&place) else {
            return;
        };
        let next = wire.next_time();
        let before = std::mem::replace(&mut wire.wake, next);
        if next != before {
            if let Some(time) = before {
                self.wakes.remove(&(time, place));
            }
            self.wakes.extend(next.map(|time| (time, place)));
        }
    }
}

impl Wire {
    /// When something is through, has waited for too long, or is sent again.
    fn next_time(&self) -> Option<Time> {
        let too_long = self.fullness.next_time();
        let again = self.again.map(|(time, _)| time);
        (self
            .link
            .next_time()
            .into_iter()
            .chain(too_long)
            .chain(again))
        .min()
    }

    fn act(
        &mut self,
        now: Time,
        place: Place,
        full_after: Duration,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        let at = place.into();
        let Some(sent) = self.link.pop(now) else {
            if self.again.is_some_and(|(time, _)| time <= now) {
                self.send_unsent(now, place, full_after, true, reports);
            } else {
                self.fullness.wait_too_long(now, at, reports);
            }
            return None;
        };
        let Waiting {
            mut carried,
            since,
            alone,
            header,
            too_long,
        } = sent.item;
        let more = sent.after > 0;
        if !more {
            self.fullness.leaves(too_long, carried.cause);
        }
        if more || sent.before > 0 {
            cut(&mut carried.message, header, sent.before, sent.octets);
        }
        sent_over(&mut carried.message, sent.over);
        let waited = now.since(since).saturating_sub(alone);
        fullness::went_on(at, &carried, waited, (sent.before, more), reports);
        if self.again.is_none() {
            self.send_unsent(now, place, full_after, false, reports);
        }
        self.free(place, reports);
        Some(carried)
    }

    /// Sends something that is lost if it finds no room, or the part of it that finds none.
    fn send_once(
        &mut self,
        now: Time,
        place: Place,
        full_after: Duration,
        carried: Carried<Message>,
        reports: &mut Reports<'_, Event>,
    ) {
        let load = Load::of(&carried.message);
        let room = self.room(now, load);
        let to = (place.into(), place.to);
        if let Some((octets, carried)) = self.fullness.admit(to, carried, load, room, reports) {
            self.enter(
                now,
                load,
                octets,
                full_after,
                Unsent {
                    carried,
                    since: now,
                },
            );
        } else {
            // Nothing else may be there.
            self.free(place, reports);
        }
    }

    /// Sends signaling in its order, as much as finds room now.
    ///
    /// The first one `is_sent` whether there is room or not, and if there is none, it is sent again later. Once it gets
    /// through, the rest goes on without another loss, because SCTP then sends only as fast as the other end confirms
    /// (RFC 9260 §6.3.3, §7.2.1).
    fn send_unsent(
        &mut self,
        now: Time,
        place: Place,
        full_after: Duration,
        mut is_sent: bool,
        reports: &mut Reports<'_, Event>,
    ) {
        let last = self.again.take();
        let wait = last.map_or(FIRST_WAIT, |(_, last)| (last * 2).min(LONGEST_WAIT));
        while let Some(mut first) = self.unsent.pop_front() {
            let load = Load::of(&first.carried.message);
            // Something longer than the queue goes too once nothing else is there, or it never would.
            let is_alone = self.link.is_empty();
            if is_alone || load.octets() <= self.room(now, load) {
                self.enter(now, load, load.octets(), full_after, first);
                is_sent = false;
                continue;
            }
            if !is_sent && !self.link.is_empty() {
                self.unsent.push_front(first);
                return;
            }
            let at = now.after(wait);
            first.carried.cause = reports.add(Report {
                node: place.from,
                cause: Some(first.carried.cause),
                event: Event::Limit(LimitEvent::SentAgain {
                    limit: place.kind.into(),
                    peer: place.to,
                    at,
                }),
            });
            self.fullness.fill(place.into(), reports);
            self.unsent.push_front(first);
            self.again = Some((at, wait));
            return;
        }
    }

    /// Says that it is not full any more, once nothing is there and nothing has to be sent again.
    fn free(&mut self, place: Place, reports: &mut Reports<'_, Event>) {
        if self.unsent.is_empty() {
            self.fullness.free(place.into(), reports);
        }
    }

    fn room(&mut self, now: Time, load: Load) -> u64 {
        let queue = self.limits.queue;
        queue.map_or(u64::MAX, |queue| self.link.room(now, load.arrival(), queue))
    }

    /// Puts so many octets of something into the link.
    fn enter(
        &mut self,
        now: Time,
        load: Load,
        octets: u64,
        full_after: Duration,
        Unsent { carried, since }: Unsent,
    ) {
        let alone = self.link.time_alone(load.of_one());
        let too_long = now.after(alone).after(full_after);
        self.fullness.enters(too_long, carried.cause);
        let waiting = Waiting {
            carried,
            since,
            alone,
            header: load.header,
            too_long,
        };
        self.link.push(now, load.arrival(), octets, waiting);
    }
}

impl From<Place> for Where {
    fn from(Place { kind, from, to }: Place) -> Self {
        Self {
            node: from,
            limit: kind.into(),
            peer: Some(to),
        }
    }
}

impl From<LinkKind> for Limit {
    fn from(kind: LinkKind) -> Self {
        match kind {
            LinkKind::N2 => Self::N2,
            LinkKind::N3 => Self::N3,
            LinkKind::N4 => Self::N4,
            LinkKind::N6 => Self::N6,
            LinkKind::Xn => Self::Xn,
            LinkKind::Sbi => Self::Sbi,
        }
    }
}

pub(super) const fn kind(message: &Message) -> Option<LinkKind> {
    Some(match message {
        Message::N2(_) => LinkKind::N2,
        Message::N3(_) => LinkKind::N3,
        Message::N4(_) => LinkKind::N4,
        Message::N6(_) => LinkKind::N6,
        Message::Xn(_) | Message::XnU(_) => LinkKind::Xn,
        Message::Namf(_)
        | Message::Nausf(_)
        | Message::Neir(_)
        | Message::Nnssf(_)
        | Message::Npcf(_)
        | Message::Nsmf(_)
        | Message::Nudm(_) => LinkKind::Sbi,
        Message::Uplink(_)
        | Message::Downlink(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::N2Lost
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::PcfCommand(_)
        | Message::GnbCommand(_) => return None,
    })
}

/// Whether these are the same two nodes, in any order.
pub(super) fn is_between(ends: [NodeId; 2], [from, to]: [NodeId; 2]) -> bool {
    ends == [from, to] || ends == [to, from]
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::traffic::{Amount, IpPacket, TunnelDatagram};
    use rusty_core_node::{EventKind, FaultEffect, Input, Observer, RunEvent};
    use rusty_core_sim::Sim;

    use super::*;
    use crate::{AnyNode, Between, Timer, limits::Limits};

    const GNB: NodeId = NodeId::new(100, 0);
    const OTHER: NodeId = NodeId::new(100, 1);
    const CORE: NodeId = NodeId::new(1, 0);

    const KINDS: [LinkKind; 5] = [
        LinkKind::N2,
        LinkKind::N3,
        LinkKind::N4,
        LinkKind::N6,
        LinkKind::Xn,
    ];

    /// At one megabit per second, an octet takes 8 microseconds.
    const LIMITS: LinkLimits = LinkLimits {
        rate: NonZeroU64::new(1_000_000),
        delay: Random::Fixed(3_000_000),
        queue: Some(1000),
    };

    /// What arrives and what the links say, each with its time in microseconds.
    #[derive(Default)]
    struct Log(Vec<(u64, String)>);

    impl Observer<AnyNode> for Log {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            let size = |message: &Message| match message {
                Message::N6(packet) => format!("{} packets", packet.amount().packets),
                message => format!("{} octets", Load::of(message).amount.octets),
            };
            let text = match &event.kind {
                // The nodes do not exist, so what arrives is lost.
                EventKind::Lost(Input::Message { message, .. }) => size(message.with_keys()),
                EventKind::Fault {
                    effect: FaultEffect::LostUnderWay { message, .. },
                    ..
                } => format!("lost {}", size(message.with_keys())),
                EventKind::Reported(Event::Limit(event)) => match event {
                    LimitEvent::Dropped { amount, .. } => format!("dropped {}", amount.packets),
                    LimitEvent::SentAgain { at, .. } => {
                        format!("again at {}", at.as_nanos() / 1000)
                    }
                    LimitEvent::Full { .. } => "full".to_owned(),
                    LimitEvent::Free { .. } => "free".to_owned(),
                    LimitEvent::Waited { nanos, .. } => format!("waited {}", nanos / 1000),
                    LimitEvent::Returned { .. } => "returned".to_owned(),
                },
                _ => return,
            };
            self.0.push((event.time.as_nanos() / 1000, text));
        }
    }

    fn sim_with(limits: LinkLimits) -> Sim<AnyNode, Between> {
        let limits = NetworkLimits {
            links: KINDS.map(|kind| (kind, limits)).into(),
            ..NetworkLimits::default()
        };
        let between = Between {
            limits: Limits::new(&limits, Duration::from_millis(100), 1),
            ..Between::default()
        };
        Sim::with_hook(1, between)
    }

    fn sim() -> Sim<AnyNode, Between> {
        sim_with(LIMITS)
    }

    fn n2(octets: usize) -> Message {
        Message::N2(vec![0; octets])
    }

    fn burst(packets: u64) -> Message {
        let amount = Amount {
            packets,
            octets: packets * 100,
        };
        Message::N6(IpPacket {
            octets: vec![0; 100],
            stands_for: Some(amount.into()),
        })
    }

    fn until(sim: &mut Sim<AnyNode, Between>, micros: u64, log: &mut Log) {
        sim.run_until(Time::from_nanos(micros * 1000), log);
    }

    fn said<const N: usize>(texts: [(u64, &str); N]) -> Vec<(u64, String)> {
        texts.map(|(time, text)| (time, text.to_owned())).into()
    }

    /// Without the rows about being full.
    fn others(log: Log) -> Vec<(u64, String)> {
        let events = log.0.into_iter();
        events
            .filter(|(_, text)| text != "full" && text != "free")
            .collect()
    }

    #[test]
    fn one_message_goes_after_the_other() {
        let (mut sim, mut log) = (sim(), Log::default());
        sim.send(GNB, CORE, n2(100), &mut log);
        sim.send(GNB, CORE, n2(200), &mut log);
        // The other direction and other links have nothing to do with it.
        sim.send(CORE, GNB, n2(50), &mut log);
        sim.send(OTHER, CORE, n2(60), &mut log);
        until(&mut sim, 1_000_000, &mut log);
        let expected = [
            (2400, "waited 800"),
            (3400, "50 octets"),
            (3480, "60 octets"),
            (3800, "100 octets"),
            (5400, "200 octets"),
        ];
        assert_eq!(log.0, said(expected));
    }

    #[test]
    fn signaling_that_finds_no_room_is_sent_again() {
        let (mut sim, mut log) = (sim(), Log::default());
        for octets in [900, 200, 50] {
            sim.send(GNB, CORE, n2(octets), &mut log);
        }
        assert_eq!(sim.waiting(), 3);
        until(&mut sim, 500_000, &mut log);
        // The last one has room, but waits for the one before it. So does this.
        sim.send(GNB, CORE, n2(10), &mut log);
        until(&mut sim, 2_000_000, &mut log);
        let expected = [
            (0, "again at 1000000"),
            (0, "full"),
            (10_200, "900 octets"),
            (1_001_600, "waited 1000000"),
            (1_002_000, "waited 1001600"),
            (1_002_080, "waited 502000"),
            (1_002_080, "free"),
            (1_004_600, "200 octets"),
            (1_005_000, "50 octets"),
            (1_005_080, "10 octets"),
        ];
        assert_eq!(log.0, said(expected));
        assert_eq!(sim.waiting(), 0);
    }

    /// Otherwise a link would carry one queue in a second, however fast it is.
    #[test]
    fn what_is_left_after_a_loss_uses_the_whole_link() {
        let (mut sim, mut log) = (sim(), Log::default());
        for _ in 0..11 {
            sim.send(GNB, CORE, n2(500), &mut log);
        }
        until(&mut sim, 2_000_000, &mut log);
        let arrived = log.0.iter().filter(|(_, text)| text == "500 octets");
        let arrived: Vec<_> = arrived.map(|&(time, _)| time).collect();
        let after = (1..=9).map(|count| 1_003_000 + count * 4000);
        let expected: Vec<_> = [7000, 11_000].into_iter().chain(after).collect();
        assert_eq!(arrived, expected);
        let again = log.0.iter().filter(|(_, text)| text.starts_with("again"));
        assert_eq!(again.count(), 1);
    }

    #[test]
    fn each_failure_waits_twice_as_long() {
        let slow = LinkLimits {
            rate: NonZeroU64::new(1),
            ..LIMITS
        };
        let (mut sim, mut log) = (sim_with(slow), Log::default());
        sim.send(GNB, CORE, n2(900), &mut log);
        sim.send(GNB, CORE, n2(200), &mut log);
        until(&mut sim, 250_000_000, &mut log);
        let expected = [1, 3, 7, 15, 31, 63, 123, 183, 243, 303];
        let again = log.0.iter().filter_map(|(_, text)| {
            let at = text.strip_prefix("again at ")?.parse::<u64>().unwrap();
            Some(at / 1_000_000)
        });
        assert_eq!(again.collect::<Vec<_>>(), expected);
    }

    #[test]
    fn packets_that_find_no_room_are_lost() {
        let (mut sim, mut log) = (sim(), Log::default());
        sim.send(CORE, GNB, burst(8), &mut log);
        sim.send(CORE, GNB, burst(5), &mut log);
        sim.send(
            CORE,
            GNB,
            Message::N3(TunnelDatagram::new(vec![0; 10])),
            &mut log,
        );
        until(&mut sim, 1_000_000, &mut log);
        let expected = [
            (0, "dropped 3"),
            // N3 is another link, and has the headers of IP and UDP too.
            (3304, "10 octets"),
            (6400, "waited 5600"),
            (8000, "waited 7200"),
            (9400, "8 packets"),
            (11_000, "2 packets"),
        ];
        assert_eq!(others(log), said(expected));
    }

    #[test]
    fn packets_between_gnbs_do_not_wait_for_what_is_sent_again() {
        let (mut sim, mut log) = (sim(), Log::default());
        sim.send(GNB, OTHER, Message::Xn(vec![0; 900]), &mut log);
        sim.send(GNB, OTHER, Message::Xn(vec![0; 200]), &mut log);
        let packet = TunnelDatagram::new(vec![0; 40]);
        sim.send(GNB, OTHER, Message::XnU(packet), &mut log);
        until(&mut sim, 2_000_000, &mut log);
        let expected = [
            (0, "again at 1000000"),
            // Both use the same link, so it waits for the first one.
            (7744, "waited 7200"),
            (10_200, "900 octets"),
            (10_744, "40 octets"),
            (1_001_600, "waited 1000000"),
            (1_004_600, "200 octets"),
        ];
        assert_eq!(others(log), said(expected));
    }

    /// Also if a packet comes that is longer than the queue.
    #[test]
    fn a_link_is_full_while_something_has_to_be_sent_again() {
        let (mut sim, mut log) = (sim(), Log::default());
        sim.send(GNB, OTHER, Message::Xn(vec![0; 900]), &mut log);
        sim.send(GNB, OTHER, Message::Xn(vec![0; 200]), &mut log);
        until(&mut sim, 500_000, &mut log);
        let packet = TunnelDatagram::new(vec![0; 1400]);
        sim.send(GNB, OTHER, Message::XnU(packet), &mut log);
        until(&mut sim, 2_000_000, &mut log);
        let expected = [
            (0, "again at 1000000"),
            (0, "full"),
            (10_200, "900 octets"),
            (500_000, "dropped 1"),
            (1_001_600, "waited 1000000"),
            (1_001_600, "free"),
            (1_004_600, "200 octets"),
        ];
        assert_eq!(log.0, said(expected));
    }

    /// The size of each message says when it was sent, in milliseconds. A step makes the delay fall from about a second
    /// to a few milliseconds, and it varies before and after that.
    #[test]
    fn nothing_overtakes_where_the_delay_varies() {
        let varies = |average| LinkLimits {
            rate: None,
            delay: Random::Exponential {
                average,
                at_most: None,
            },
            queue: None,
        };
        let messages: [fn(usize) -> Message; 2] = [n2, |octets| Message::Xn(vec![0; octets])];
        for message in messages {
            let (mut sim, mut log) = (sim_with(varies(1_000_000_000)), Log::default());
            for number in 1..=3000 {
                until(&mut sim, number * 1000, &mut log);
                if number == 1000 {
                    let limits = &mut sim.hook_mut().limits;
                    limits.links.of_kind = KINDS.map(|kind| (kind, varies(5_000_000))).into();
                }
                sim.send(
                    GNB,
                    OTHER,
                    message(usize::try_from(number).unwrap()),
                    &mut log,
                );
            }
            until(&mut sim, 100_000_000, &mut log);
            let arrived: Vec<_> = log.0.iter().map(|(_, text)| text.clone()).collect();
            let sent: Vec<_> = (1..=3000).map(|size| format!("{size} octets")).collect();
            assert_eq!(arrived, sent);
            // Without order, some would have been faster than those before them.
            let together = log.0.windows(2).filter(|two| two[0].0 == two[1].0).count();
            assert!(together > 10, "{together}");
        }
    }

    #[test]
    fn a_link_of_its_own_counts_instead_of_its_kind() {
        let own = LinkLimits {
            rate: None,
            delay: Random::Fixed(7_000_000),
            queue: None,
        };
        let limits = NetworkLimits {
            links: [(LinkKind::N2, LIMITS)].into(),
            of_gnbs: [(OTHER, [(LinkKind::N2, own)].into())].into(),
            ..NetworkLimits::default()
        };
        let mut sim = sim();
        sim.hook_mut().limits = Limits::new(&limits, Duration::from_millis(100), 1);
        let mut log = Log::default();
        sim.send(GNB, CORE, n2(100), &mut log);
        sim.send(OTHER, CORE, n2(101), &mut log);
        sim.send(CORE, OTHER, n2(102), &mut log);
        sim.send(CORE, GNB, burst(1), &mut log);
        until(&mut sim, 1_000_000, &mut log);
        let expected = [
            (0, "1 packets"),
            (3800, "100 octets"),
            (7000, "101 octets"),
            (7000, "102 octets"),
        ];
        assert_eq!(log.0, said(expected));
    }
}
