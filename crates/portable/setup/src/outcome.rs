//! Judges the state of a run at its end.

use std::{fmt, net::Ipv4Addr};

use rusty_core_codec::{nas::sm::PduAddress, pfcp::Seid, traffic::Amount};
use rusty_core_gnb::Gnb;
use rusty_core_node::NodeId;
use rusty_core_types::{
    Gather as _, PduSessionId,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_ue::{Phone, TrafficCounts};

use crate::{AnyNode, Missing, Simulation, outside_name};

impl Simulation {
    /// What there is at the end of a run, and what is not as it should be: a gNB that is not
    /// connected to the core, a phone or data session that is not registered or open and
    /// should be, or the other way around, a phone that got more or fewer answers to its
    /// pings than it should, or one that did not get all the traffic that it asked for, except
    /// what was lost while it went to another gNB, slept or had just opened its data session, or was at one that its UPF does not reach. If
    /// the list is empty, the run was a success.
    #[must_use]
    pub fn outcome(&self) -> (Totals, Vec<String>) {
        outcome(self)
    }

    /// The phones that wanted to use a data session at a gNB that its UPF does not reach, and what they
    /// missed. That is no failure, but the reason why they have less traffic than others.
    #[must_use]
    pub fn out_of_reach(&self) -> Vec<String> {
        let explained = Explained::new(self, &mut Totals::default());
        let away = explained.out_of_reach.iter().filter_map(|&id| {
            let Some(AnyNode::Phone(phone)) = self.sim.node(id) else {
                return None;
            };
            let name = name(&self.names, id);
            let missed = match explained.missed(id, phone) {
                0 => String::new(),
                missed => format!(", and missed {missed} packets of its traffic because of that"),
            };
            Some(format!(
                "{name} was at a gNB that its UPF does not reach{missed}"
            ))
        });
        away.collect()
    }

    /// The steps that did not happen as they should although they are not optional, and why. Before
    /// the end of the run, these are only those of which that is certain.
    #[must_use]
    pub fn wrong_steps(&self) -> Vec<String> {
        self.wrong_steps_after(&BTreeSet::new())
    }

    /// Like [`Self::wrong_steps`], but without the steps that had already failed to begin when
    /// [`Self::steps_over`] returned these.
    #[must_use]
    pub fn wrong_steps_after(&self, over: &BTreeSet<u32>) -> Vec<String> {
        let expected = self.expected();
        let over = self
            .steps
            .iter()
            .zip(0..)
            .filter(|(_, step)| over.contains(step));
        let over: BTreeSet<_> = over.map(|(step, _)| step.name.as_str()).gather();
        // Those that only wait for one of the others come last, because some places show just the first.
        let missed = expected.missed.iter();
        let mut missed: Vec<_> = missed
            .filter(|(step, _)| !over.contains(step.as_str()))
            .collect();
        missed.sort_by_key(|(_, why)| matches!(why, Missing::Step(_)));
        let missed = missed.into_iter();
        let missed = missed.map(|(step, why)| format!("step {step} never began, {why}"));
        let short = expected.cut_short.iter();
        let short = short.map(|(step, left)| (step.as_str(), *left));
        let short = short.chain(self.sim.hook().timeline.cut_short());
        let short = short.map(|(step, left)| format!("step {step} was {}", cut_short(left)));
        short.chain(missed).collect()
    }
}

/// What the end of the run did to a step.
#[must_use]
pub fn cut_short(left: u64) -> String {
    let times = if left == 1 { "time" } else { "times" };
    format!("cut short by the end of the run, with {left} {times} left to do it")
}

/// Why, after a comma.
impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Event { event, nth, seen } => {
                let what = event.name.as_deref().unwrap_or("what it waited for");
                match nth {
                    1 => write!(f, "because {what} did not happen in time"),
                    _ => write!(f, "because {what} happened {seen} of {nth} times in time"),
                }
            }
            Self::Step(step) => write!(f, "because step {step} never began"),
            Self::Time => f.write_str("because the run ended first"),
        }
    }
}

/// The names of the gNBs that are on, as this one is, and to which it should have a connection over Xn.
fn missing_neighbors(simulation: &Simulation, id: NodeId, gnb: &Gnb) -> Option<String> {
    let Simulation { sim, names, .. } = simulation;
    let missing = gnb.missing_xn();
    let missing = missing.filter(|&other| !sim.is_off(id) && !sim.is_off(other));
    let missing: Vec<_> = missing.map(|other| name(names, other)).collect();
    (!missing.is_empty()).then(|| missing.join(", "))
}

/// Whether it is clear if this phone should be registered. Nobody can say when the core gives up one that hears no gNB,
/// also because that is off.
fn is_predictable(simulation: &Simulation, (id, phone): (NodeId, &Phone)) -> bool {
    let expected = simulation.expected();
    let now = simulation.sim.now();
    let may_still_register = !phone.is_registered() && expected.absences.was_away_lately(id, now);
    phone.is_in_reach() && !may_still_register && !expected.unpredictable.contains(&id)
}

/// What is wrong if a phone is registered although it should not be, or the other way round.
fn wrong_registration(
    simulation: &Simulation,
    (id, phone): (NodeId, &Phone),
    (is_registered, is_predictable): (bool, bool),
) -> Option<String> {
    let expected = simulation.expected();
    let problem = match (is_registered, expected.registered.contains(&id)) {
        // That is certain, whatever else it was told, and also if its gNB is off.
        _ if !phone.is_in_reach() && expected.is_awaited(id) => {
            "never had a network, because it heard no gNB that it may use"
        }
        _ if !is_predictable => return None,
        (false, true) if phone.is_registered() => "is not registered in the core any more",
        (false, true) => "is not registered",
        (true, false) => "is registered",
        (true, true) | (false, false) => return None,
    };
    Some(format!("{} {problem}", name(&simulation.names, id)))
}

/// What is wrong if a phone has more or fewer answers to its pings than it should.
fn wrong_answers(simulation: &Simulation, (id, phone): (NodeId, &Phone)) -> Option<String> {
    let expected = simulation.expected();
    let answers = phone.answered_pings();
    let wanted = expected.answered_pings.get(&id).copied().unwrap_or(0);
    let waiting = phone.waiting_pings();
    let excused = (expected.absences).excused_pings(id, waiting, simulation.sim.now());
    let is_right = (wanted.saturating_sub(excused)..=wanted).contains(&answers);
    let is_wrong = !is_right && !expected.uncounted_pings.contains(&id);
    is_wrong.then(|| {
        let name = name(&simulation.names, id);
        format!("{name} has {answers} of {wanted} answers to its pings")
    })
}

fn outcome(simulation: &Simulation) -> (Totals, Vec<String>) {
    let Simulation { sim, names, .. } = simulation;
    let expected = simulation.expected();
    let now = sim.now();
    let exchanging = expected.settling.exchanging(sim.inputs());
    let mut totals = Totals::default();
    let in_core = simulation.sessions_in_core();
    let mut sessions = BTreeSet::new();
    let mut failed = Vec::new();
    let explained = Explained::new(simulation, &mut totals);
    for (id, node) in sim.nodes() {
        let name = || name(names, id);
        match node {
            AnyNode::Gnb(gnb) => {
                totals.gnbs += 1;
                totals.connected += u32::from(gnb.is_ready() && !sim.is_off(id));
                if !expected.settling.is_connecting(now) {
                    failed.extend(missing_links(simulation, id, gnb));
                }
            }
            AnyNode::Phone(phone) => {
                totals.phones += 1;
                let is_registered = simulation.is_registered(phone);
                totals.registered += u32::from(is_registered);
                let is_settled = !expected.is_unsettled(id, now);
                let is_counted = is_settled && !exchanging.contains(&id) && !expected.has_dropped;
                let is_predictable = is_settled && is_predictable(simulation, (id, phone));
                let state = (is_registered, is_predictable);
                failed.extend(wrong_registration(simulation, (id, phone), state));
                let open = phone.data_sessions().filter(|_| is_registered);
                if !is_predictable {
                    sessions.extend(expected.sessions_of(id));
                }
                for (session, _) in open {
                    let is_known = in_core.contains(&(phone.supi(), session));
                    totals.sessions += usize::from(is_known);
                    if !is_predictable {
                        continue;
                    }
                    let is_expected = expected.sessions.contains(&(id, session));
                    // Without a connection, a phone cannot hear that the network ended a session.
                    if is_known || is_expected || phone.asks_at_once() {
                        sessions.insert((id, session));
                    }
                    if !is_known && is_expected {
                        failed.push(format!(
                            "the core does not have data session {session} of {} any more",
                            name()
                        ));
                    }
                }
                totals.answers += phone.answered_pings();
                totals.pings_not_sent += phone.pings_not_sent();
                let may_lack_one = explained.between_gnbs.contains(&id);
                if is_counted
                    && !may_lack_one
                    && let Some(problem) = wrong_answers(simulation, (id, phone))
                {
                    failed.push(problem);
                }
                let traffic = phone.traffic();
                totals.add_traffic(&traffic);
                if explained.out_of_reach.contains(&id) {
                    totals.out_of_reach += 1;
                    totals.missed += explained.missed(id, phone);
                }
                if is_counted
                    && !explained.arrived(id, phone)
                    && !expected.uncounted_traffic.contains(&id)
                {
                    let name = name();
                    failed.push(format!(
                        "{name} got {} of {} packets of the traffic that it asked for",
                        traffic.received.packets, traffic.wanted.packets
                    ));
                }
            }
            AnyNode::Amf(_)
            | AnyNode::Ausf(_)
            | AnyNode::Udm(_)
            | AnyNode::Nssf(_)
            | AnyNode::Pcf(_)
            | AnyNode::Eir(_)
            | AnyNode::Nsacf(_)
            | AnyNode::Smf(_)
            | AnyNode::Upf(_)
            | AnyNode::DataNetwork(_) => {}
        }
    }
    failed.extend(wrong_sessions(&expected.sessions, &sessions, names));
    (totals, failed)
}

/// That a gNB is not connected to the core, or not to other gNBs, although it should be.
fn missing_links(simulation: &Simulation, id: NodeId, gnb: &Gnb) -> impl Iterator<Item = String> {
    let name = name(&simulation.names, id);
    // A scenario that ends before the gNB is back wants it so.
    let is_missing = !gnb.is_ready() && !simulation.sim.hook().timeline.is_cut_off(id);
    let core = is_missing.then(|| format!("{name} is not connected to the core"));
    let others = missing_neighbors(simulation, id, gnb);
    let over_xn = others.map(|others| format!("{name} is not connected over Xn to {others}"));
    core.into_iter().chain(over_xn)
}

/// Packets of traffic that did not arrive although nothing went wrong.
#[derive(Default)]
struct Explained {
    /// For phones that had just left for another gNB, or rested.
    left: BTreeMap<NodeId, Amount>,
    /// The phones that missed packets because they had just left for another gNB. These can be pings, but only with
    /// delays: without, none is on its way while a phone moves.
    between_gnbs: BTreeSet<NodeId>,
    /// For phones that slept or had just opened their session, by their address.
    no_room: BTreeMap<Ipv4Addr, Amount>,
    /// The phones that were at a gNB that the UPF of their session does not reach.
    out_of_reach: BTreeSet<NodeId>,
    /// What waited for phones until the core gave it up, by their address. It explains only what those
    /// phones miss.
    not_wanted: BTreeMap<Ipv4Addr, Amount>,
}

impl Explained {
    fn new(simulation: &Simulation, totals: &mut Totals) -> Self {
        let nodes = || simulation.sim.nodes().map(|(_, node)| node);
        let gnbs = nodes().filter_map(|node| match node {
            AnyNode::Gnb(gnb) => Some(gnb),
            _ => None,
        });
        let mut found = Self {
            out_of_reach: gnbs.flat_map(|gnb| gnb.out_of_reach()).gather(),
            ..Self::default()
        };
        let behind = addresses_behind_upfs(simulation);
        let has_delays = !simulation.expected().settling.within().is_zero();
        for (id, node) in simulation.sim.nodes() {
            if let AnyNode::Gnb(gnb) = node {
                for (phone, amount) in gnb.lost_between_gnbs() {
                    if has_delays {
                        found.between_gnbs.insert(phone);
                    }
                    let of_phone = found.left.entry(phone).or_default();
                    *of_phone = of_phone.plus(amount);
                    totals.lost += amount.packets;
                }
                for (phone, amount) in gnb.missed_at_rest() {
                    let of_phone = found.left.entry(phone).or_default();
                    *of_phone = of_phone.plus(amount);
                    totals.lost_at_rest += amount.packets;
                }
                // Only a fault keeps a phone from coming, so this explains nothing in a run without.
                totals.lost += gnb.lost_before_arrival().packets;
            }
            if let AnyNode::Upf(upf) = node {
                for (_, session) in upf.sessions() {
                    let known = behind.get(&(id, session.smf(), session.remote()));
                    let phones = || session.rules().phones().into_iter().chain(known.copied());
                    let amount = session.traffic().not_wanted;
                    if amount != Amount::default() {
                        found
                            .not_wanted
                            .extend(phones().map(|address| (address, amount)));
                    }
                    let amount = session.traffic().no_room;
                    if amount != Amount::default() {
                        found
                            .no_room
                            .extend(phones().map(|address| (address, amount)));
                        totals.no_room += amount.packets;
                    }
                }
            }
        }
        found
    }

    /// Whether the phone got all traffic that it asked for, except this.
    fn arrived(&self, id: NodeId, phone: &Phone) -> bool {
        let TrafficCounts {
            wanted, received, ..
        } = phone.traffic();
        let left = self.left.get(&id).copied().unwrap_or_default();
        if received == wanted {
            return true;
        }
        let no_room = of_phone(&self.no_room, phone);
        let not_wanted = of_phone(&self.not_wanted, phone);
        let not_wanted = not_wanted.filter(|_| self.out_of_reach.contains(&id));
        let dropped = no_room.into_iter().chain(not_wanted);
        is_everything([wanted, received, left], dropped.reduce(Amount::plus))
    }

    /// How many packets of its traffic a phone missed because it was at a gNB that its UPF does not
    /// reach.
    fn missed(&self, id: NodeId, phone: &Phone) -> u64 {
        let TrafficCounts {
            wanted, received, ..
        } = phone.traffic();
        let left = self.left.get(&id).copied().unwrap_or_default();
        let no_room = of_phone(&self.no_room, phone).unwrap_or_default();
        let known = received.plus(left).plus(no_room);
        let not_wanted = of_phone(&self.not_wanted, phone).unwrap_or_default();
        let missing = wanted.packets.saturating_sub(known.packets);
        missing.min(not_wanted.packets)
    }
}

/// The address of the phone for each session in a UPF, by the UPF, the SMF, and what that calls it. A UPF does not
/// know it itself if another one is between it and the data network.
fn addresses_behind_upfs(simulation: &Simulation) -> BTreeMap<(NodeId, NodeId, Seid), Ipv4Addr> {
    let nodes = simulation.sim.nodes();
    let sessions = nodes.filter_map(|(id, node)| match node {
        AnyNode::Smf(smf) => Some(smf.known_sessions().map(move |known| (id, known))),
        _ => None,
    });
    let addresses = sessions.flatten().flat_map(|(smf, known)| {
        let address = known.address;
        let in_upfs = known.in_upfs.into_iter();
        in_upfs.filter_map(move |it| Some(((it.upf, smf, it.local), address?)))
    });
    addresses.gather()
}

/// What is recorded for the addresses that a phone has.
fn of_phone(amounts: &BTreeMap<Ipv4Addr, Amount>, phone: &Phone) -> Option<Amount> {
    let addresses = phone
        .data_sessions()
        .filter_map(|(_, it)| match it.address? {
            PduAddress::V4(address) | PduAddress::V4v6(address, _) => Some(address),
            PduAddress::V6(_) => None,
        });
    let amounts = addresses.filter_map(|address| amounts.get(&address));
    amounts.copied().reduce(Amount::plus)
}

/// Whether what a phone received and what was lost on the way is all that it wanted.
fn is_everything([wanted, received, left]: [Amount; 3], dropped: Option<Amount>) -> bool {
    let known = received.plus(left);
    known == wanted
        // Some that were dropped can have been for a phone that had the address before.
        || dropped.is_some_and(|dropped| known.plus(dropped).packets >= wanted.packets)
}

/// What there is at the end of a run.
#[derive(Default)]
pub struct Totals {
    gnbs: u32,
    connected: u32,
    phones: u32,
    registered: u32,
    sessions: usize,
    answers: u64,
    /// Packets of traffic.
    sent: u64,
    received: u64,
    /// Packets that came once more.
    repeated: u64,
    /// Packets that came so late that nobody knows whether they came before.
    too_late: u64,
    /// Packets for phones that had just left for another gNB.
    lost: u64,
    /// Packets that waited at a gNB for phones that rested, or had no room there.
    lost_at_rest: u64,
    /// Packets for phones that slept or had just opened their session, when too many waited already.
    no_room: u64,
    /// Phones that were at a gNB that the UPF of their session does not reach, and packets that they
    /// missed because of that.
    out_of_reach: u32,
    missed: u64,
    bursts_not_sent: u64,
    pings_not_sent: u64,
}

impl Totals {
    const fn add_traffic(&mut self, traffic: &TrafficCounts) {
        self.sent = self.sent.saturating_add(traffic.sent.packets);
        self.received = self.received.saturating_add(traffic.received.packets);
        self.repeated = self.repeated.saturating_add(traffic.repeated.packets);
        self.too_late = self.too_late.saturating_add(traffic.too_late.packets);
        self.bursts_not_sent = self.bursts_not_sent.saturating_add(traffic.bursts_not_sent);
    }
}

impl fmt::Display for Totals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            gnbs,
            connected,
            phones,
            registered,
            sessions,
            answers,
            sent,
            received,
            repeated,
            too_late,
            lost,
            lost_at_rest,
            no_room,
            out_of_reach,
            missed,
            bursts_not_sent,
            pings_not_sent,
        } = self;
        write!(f, "{connected} of {gnbs} gNBs connected")?;
        if *phones > 0 {
            write!(f, ", {registered} of {phones} phones registered")?;
        }
        if *sessions > 0 {
            write!(f, ", {sessions} data sessions open")?;
        }
        if *answers > 0 {
            write!(f, ", {answers} pings answered")?;
        }
        if *sent > 0 {
            write!(
                f,
                ", {sent} packets of traffic sent by phones and {received} received"
            )?;
        }
        if *repeated > 0 {
            write!(f, ", {repeated} packets received again")?;
        }
        if *too_late > 0 {
            write!(
                f,
                ", {too_late} packets too late to know whether they came again"
            )?;
        }
        if *lost > 0 {
            write!(f, ", {lost} packets lost in handovers")?;
        }
        if *lost_at_rest > 0 {
            write!(f, ", {lost_at_rest} packets dropped for phones that rested")?;
        }
        if *no_room > 0 {
            write!(
                f,
                ", {no_room} packets dropped because too many waited for a phone in the UPF"
            )?;
        }
        if *out_of_reach > 0 {
            write!(
                f,
                ", {out_of_reach} phones were at gNBs that their UPF does not reach"
            )?;
        }
        if *missed > 0 {
            write!(f, " and missed {missed} packets because of that")?;
        }
        if *bursts_not_sent > 0 {
            write!(f, ", {bursts_not_sent} bursts not sent")?;
        }
        if *pings_not_sent > 0 {
            write!(f, ", {pings_not_sent} pings not sent")?;
        }
        Ok(())
    }
}

/// The name of a node, or its number if it has none.
fn name(names: &BTreeMap<NodeId, String>, id: NodeId) -> String {
    names
        .get(&id)
        .cloned()
        .or_else(|| outside_name(id))
        .unwrap_or_else(|| id.to_string())
}

/// The data sessions that are missing and those that should not be there.
fn wrong_sessions(
    expected: &BTreeSet<(NodeId, PduSessionId)>,
    open: &BTreeSet<(NodeId, PduSessionId)>,
    names: &BTreeMap<NodeId, String>,
) -> Vec<String> {
    let missing = expected.difference(open).map(|(phone, session)| {
        let name = name(names, *phone);
        format!("{name} does not have data session {session}")
    });
    let extra = open.difference(expected).map(|(phone, session)| {
        let name = name(names, *phone);
        format!("{name} has data session {session}")
    });
    missing.chain(extra).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_data_sessions_that_are_not_as_they_should_be() {
        let phone = NodeId::new(1000, 1);
        let names = [(phone, "phone-1".to_owned())].into();
        let sessions = |numbers: [u8; 2]| {
            let id = |number| PduSessionId::new(number).unwrap();
            numbers.map(|number| (phone, id(number))).into()
        };
        assert_eq!(
            wrong_sessions(&sessions([1, 2]), &sessions([2, 3]), &names),
            [
                "phone-1 does not have data session 1",
                "phone-1 has data session 3"
            ]
        );
    }

    #[test]
    fn what_a_phone_misses_needs_a_reason() {
        let amount = |packets| Amount {
            packets,
            octets: packets * 100,
        };
        for (received, left, no_room, expected) in [
            (10, 0, None, true),
            (9, 0, None, false),
            (9, 1, None, true),
            (9, 2, None, false),
            (8, 1, Some(1), true),
            (7, 1, Some(1), false),
            (7, 0, Some(4), true),
        ] {
            let amounts = [10, received, left].map(amount);
            let found = is_everything(amounts, no_room.map(amount));
            assert_eq!(found, expected, "{received} {left} {no_room:?}");
        }
    }
}
