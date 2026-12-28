//! Judges the state of a run at its end.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rusty_core_codec::traffic::Amount;
use rusty_core_node::NodeId;
use rusty_core_types::PduSessionId;
use rusty_core_ue::TrafficCounts;

use crate::{AMF, AnyNode, Simulation, outside_name};

impl Simulation {
    /// What there is at the end of a run, and what is not as it should be: a gNB that is not
    /// connected to the core, a phone or data session that is not registered or open and
    /// should be, or the other way around, a phone that got more or fewer answers to its
    /// pings than it should, or one that did not get all the traffic that it asked for, except
    /// what was lost while it went to another gNB. If the list is empty, the run was a success.
    #[must_use]
    pub fn outcome(&self) -> (Totals, Vec<String>) {
        outcome(self)
    }
}

fn outcome(simulation: &Simulation) -> (Totals, Vec<String>) {
    let Simulation {
        sim,
        names,
        registered_at_end,
        sessions_at_end,
        answered_pings: expected_answers,
        unpredictable,
        uncounted_pings,
        uncounted_traffic,
        ..
    } = simulation;
    let mut totals = Totals::default();
    let mut sessions = BTreeSet::new();
    let mut failed = Vec::new();
    let mut lost = BTreeMap::<NodeId, Amount>::new();
    for (_, node) in sim.nodes() {
        if let AnyNode::Gnb(gnb) = node {
            for (phone, amount) in gnb.lost_between_gnbs() {
                let of_phone = lost.entry(phone).or_default();
                *of_phone = of_phone.plus(amount);
                totals.lost += amount.packets;
            }
            // Only a fault keeps a phone from coming, so this explains nothing in a run without.
            totals.lost += gnb.lost_before_arrival().packets;
        }
    }
    let amf = match sim.node(AMF) {
        Some(AnyNode::Amf(amf)) => Some(amf),
        _ => None,
    };
    for (id, node) in sim.nodes() {
        let name = || name(names, id);
        match node {
            AnyNode::Gnb(gnb) => {
                totals.gnbs += 1;
                totals.connected += u32::from(gnb.is_ready());
                if !gnb.is_ready() {
                    failed.push(format!("{} is not connected to the core", name()));
                }
                let missing = gnb.missing_xn().map(|other| self::name(names, other));
                let missing: Vec<_> = missing.collect();
                if !missing.is_empty() {
                    let others = missing.join(", ");
                    failed.push(format!("{} is not connected over Xn to {others}", name()));
                }
            }
            AnyNode::Phone(phone) => {
                totals.phones += 1;
                // A phone that the core gave up takes itself for registered until it hears of it.
                let is_registered =
                    phone.is_registered() && amf.is_some_and(|amf| amf.is_registered(phone.supi()));
                totals.registered += u32::from(is_registered);
                let is_predictable = !unpredictable.contains(&id);
                match (is_registered, registered_at_end.contains(&id)) {
                    _ if !is_predictable => {}
                    (false, true) if phone.is_registered() => {
                        failed.push(format!("the core has given up {}", name()));
                    }
                    (false, true) => failed.push(format!("{} is not registered", name())),
                    (true, false) => failed.push(format!("{} is registered", name())),
                    (true, true) | (false, false) => {}
                }
                let open = phone.data_sessions().filter(|_| is_registered);
                let open = open.map(|(session, _)| (id, session));
                let open: Vec<_> = open.collect();
                totals.sessions += open.len();
                if is_predictable {
                    sessions.extend(open);
                }
                let answers = phone.answered_pings();
                totals.answers += answers;
                let expected = expected_answers.get(&id).copied().unwrap_or(0);
                if answers != expected && !uncounted_pings.contains(&id) {
                    let name = name();
                    failed.push(format!(
                        "{name} has {answers} of {expected} answers to its pings"
                    ));
                }
                let traffic = phone.traffic();
                totals.add_traffic(&traffic);
                let (got, all) = (traffic.received, traffic.wanted);
                let lost = lost.get(&id).copied().unwrap_or_default();
                if got != all && got.plus(lost) != all && !uncounted_traffic.contains(&id) {
                    let name = name();
                    failed.push(format!(
                        "{name} got {} of {} packets of the traffic that it asked for",
                        got.packets, all.packets
                    ));
                }
            }
            AnyNode::Amf(_)
            | AnyNode::Ausf(_)
            | AnyNode::Udm(_)
            | AnyNode::Nssf(_)
            | AnyNode::Pcf(_)
            | AnyNode::Smf(_)
            | AnyNode::Upf(_)
            | AnyNode::DataNetwork(_) => {}
        }
    }
    failed.extend(wrong_sessions(sessions_at_end, &sessions, names));
    (totals, failed)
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
    /// Packets for phones that had just left for another gNB.
    lost: u64,
    bursts_not_sent: u64,
}

impl Totals {
    const fn add_traffic(&mut self, traffic: &TrafficCounts) {
        self.sent = self.sent.saturating_add(traffic.sent.packets);
        self.received = self.received.saturating_add(traffic.received.packets);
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
            lost,
            bursts_not_sent,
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
                ", {sent} packets of traffic sent and {received} received"
            )?;
        }
        if *lost > 0 {
            write!(f, ", {lost} packets lost in handovers")?;
        }
        if *bursts_not_sent > 0 {
            write!(f, ", {bursts_not_sent} bursts not sent")?;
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
}
