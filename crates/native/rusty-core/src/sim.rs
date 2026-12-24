//! Runs a scenario on virtual time and tells what happens, one line per event.

use std::collections::BTreeMap;
use std::io::{self, Write};

use rusty_core_node::{NodeId, Observer, RunEvent, Time};
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};

use crate::describe::describe;

/// Runs until `end` and writes what happens to `out`, while `observer` watches too.
///
/// The list says what is not as it should be at the end: a gNB that is not
/// connected to the core, or a phone that is not registered and should be, or the
/// other way around. If it is empty, the run was a success.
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
            }
            AnyNode::Amf(_) | AnyNode::Ausf(_) | AnyNode::Udm(_) | AnyNode::Timeline(_) => {}
        }
    }
    write!(out, "{end}  end: {connected} of {gnbs} gNBs connected")?;
    if phones > 0 {
        write!(out, ", {registered} of {phones} phones registered")?;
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
