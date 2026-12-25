//! Runs a scenario on virtual time and tells what happens, one line per event.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use rusty_core_node::{NodeId, Observer, RunEvent, Time};
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::PduSessionId;

use crate::describe::describe;

/// Runs until `end` and writes what happens to `out`, while `observer` watches too.
///
/// The list says what is not as it should be at the end: a gNB that is not
/// connected to the core, a phone or data session that is not registered or open and
/// should be, or the other way around, or a phone that got more or fewer answers to its
/// pings than it should. If it is empty, the run was a success.
///
/// # Errors
///
/// If `out` cannot be written to.
pub(crate) fn run(
    simulation: &mut Simulation,
    end: Time,
    out: impl Write,
    observer: impl Observer<AnyNode>,
) -> io::Result<Vec<String>> {
    let Simulation {
        sim,
        names,
        registered_at_end,
        sessions_at_end,
        answered_pings: expected_answers,
        ..
    } = simulation;
    let printer = Printer {
        names,
        width: names.values().map(String::len).max().unwrap_or(0),
        out,
        result: Ok(()),
    };
    let mut observers = (printer, observer);
    sim.run_until(end, &mut observers);
    let Printer {
        mut out, result, ..
    } = observers.0;
    result?;

    let (mut gnbs, mut connected, mut phones, mut registered) = (0, 0, 0, 0);
    let mut sessions = BTreeSet::new();
    let mut all_answers = 0;
    let mut failed = Vec::new();
    for (id, node) in sim.nodes() {
        let name = || name(names, id);
        match node {
            AnyNode::Gnb(gnb) => {
                gnbs += 1;
                connected += u32::from(gnb.is_ready());
                if !gnb.is_ready() {
                    failed.push(format!("{} is not connected to the core", name()));
                }
            }
            AnyNode::Phone(phone) => {
                phones += 1;
                registered += u32::from(phone.is_registered());
                match (phone.is_registered(), registered_at_end.contains(&id)) {
                    (false, true) => failed.push(format!("{} is not registered", name())),
                    (true, false) => failed.push(format!("{} is registered", name())),
                    (true, true) | (false, false) => {}
                }
                sessions.extend(phone.data_sessions().map(|(session, _)| (id, session)));
                let answers = phone.answered_pings();
                all_answers += answers;
                let expected = expected_answers.get(&id).copied().unwrap_or(0);
                if answers != expected {
                    let name = name();
                    failed.push(format!(
                        "{name} has {answers} of {expected} answers to its pings"
                    ));
                }
            }
            AnyNode::Amf(_)
            | AnyNode::Ausf(_)
            | AnyNode::Udm(_)
            | AnyNode::Smf(_)
            | AnyNode::Upf(_)
            | AnyNode::DataNetwork(_)
            | AnyNode::Timeline(_) => {}
        }
    }
    failed.extend(wrong_sessions(sessions_at_end, &sessions, names));
    write!(out, "{end}  end: {connected} of {gnbs} gNBs connected")?;
    if phones > 0 {
        write!(out, ", {registered} of {phones} phones registered")?;
    }
    if !sessions.is_empty() {
        write!(out, ", {} data sessions open", sessions.len())?;
    }
    if all_answers > 0 {
        write!(out, ", {all_answers} pings answered")?;
    }
    writeln!(out)?;
    out.flush()?;
    Ok(failed)
}

/// The name of a node, or its number if it has none.
pub(crate) fn name(names: &BTreeMap<NodeId, String>, id: NodeId) -> String {
    names.get(&id).cloned().unwrap_or_else(|| id.to_string())
}

struct Printer<'a, W> {
    names: &'a BTreeMap<NodeId, String>,
    /// Length of the longest name.
    width: usize,
    out: W,
    /// The first error. Nothing is written after it.
    result: io::Result<()>,
}

impl<W: Write> Observer<AnyNode> for Printer<'_, W> {
    fn wants_events(&self) -> bool {
        self.result.is_ok()
    }

    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        // One input can cause several events, so the answer of `wants_events` may
        // be out of date.
        if self.result.is_err() {
            return;
        }
        if let Some(text) = describe(&event.kind, self.names) {
            let (time, name) = (event.time, name(self.names, event.node));
            let width = self.width;
            self.result = writeln!(self.out, "{time}  {name:width$}  {text}");
        }
    }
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
    use rusty_core_scenario::Scenario;
    use rusty_core_sim::Sim;

    use super::*;

    const EXAMPLE: &str = include_str!("../../../../scenarios/one-registration.yaml");
    const END: Time = Time::from_nanos(2_000_000_000);

    fn example() -> Simulation {
        let scenario = Scenario::parse(EXAMPLE).expect("a valid scenario");
        Simulation::new(&scenario).expect("a scenario that can run")
    }

    /// No scenario leads to this, so the test removes the AMF by hand.
    #[test]
    fn names_what_does_not_connect_or_register() {
        let mut simulation = example();
        let mut without_amf = Sim::new(1);
        for (id, node) in simulation.sim.nodes() {
            if !matches!(node, AnyNode::Amf(_)) {
                without_amf.insert(id, node.clone(), Time::ZERO).unwrap();
            }
        }
        simulation.sim = without_amf;
        let mut out = Vec::new();

        let failed = run(&mut simulation, END, &mut out, ()).unwrap();

        let expected = [
            "gnb-1 is not connected to the core",
            "phone-1 is not registered",
        ];
        assert_eq!(failed, expected);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("a message for it was lost"), "{text}");
        let end = "end: 0 of 1 gNBs connected, 0 of 1 phones registered\n";
        assert!(text.ends_with(end), "{text}");
    }

    /// No scenario leads to this either, so the test changes what should happen.
    #[test]
    fn names_a_phone_that_should_not_be_registered() {
        let mut simulation = example();
        simulation.registered_at_end.clear();
        let failed = run(&mut simulation, END, Vec::new(), ()).unwrap();
        assert_eq!(failed, ["phone-1 is registered"]);
    }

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
    fn names_a_phone_with_too_few_or_too_many_answers() {
        let mut simulation = example();
        let phone = *simulation.registered_at_end.first().unwrap();
        simulation.answered_pings.insert(phone, 2);
        let failed = run(&mut simulation, END, Vec::new(), ()).unwrap();
        assert_eq!(failed, ["phone-1 has 0 of 2 answers to its pings"]);

        let ping = include_str!("../../../../scenarios/one-ping.yaml");
        let mut simulation = Simulation::new(&Scenario::parse(ping).unwrap()).unwrap();
        simulation.answered_pings.clear();
        let end = Time::from_nanos(5_000_000_000);
        let failed = run(&mut simulation, end, Vec::new(), ()).unwrap();
        assert_eq!(failed, ["phone-1 has 2 of 0 answers to its pings"]);
    }

    /// The SMF only has IPv4.
    #[test]
    fn a_session_that_does_not_open_is_a_failure() {
        let open =
            "do: register\n  - {at: 1500ms, phone: phone-1, do: open_session, session_type: ipv6}";
        let scenario = Scenario::parse(&EXAMPLE.replace("do: register", open));
        let mut simulation = Simulation::new(&scenario.unwrap()).unwrap();
        let mut out = Vec::new();

        let failed = run(&mut simulation, END, &mut out, ()).unwrap();

        assert_eq!(failed, ["phone-1 does not have data session 1"]);
        let text = String::from_utf8(out).unwrap();
        for line in [
            "1.500000000  timeline  sends command to open data session 1 to phone-1\n",
            "1.500000000  smf       refused session 1 of a phone: OnlyIpv4Allowed\n",
            "1.500000000  phone-1   could not open data session 1: the network rejected it (OnlyIpv4Allowed)\n",
            "end: 1 of 1 gNBs connected, 1 of 1 phones registered\n",
        ] {
            assert!(text.contains(line), "{line} is not in {text}");
        }
    }

    #[test]
    fn reports_output_that_cannot_be_written() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let error = run(&mut example(), END, Full, ()).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    }
}
