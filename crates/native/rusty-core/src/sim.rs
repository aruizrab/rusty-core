//! Runs a scenario on virtual time and tells what happens, one line per event.

use std::{
    collections::BTreeMap,
    io::{self, Write},
};

use rusty_core_node::{NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::NamedStep;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, outside_name};

use crate::describe::describe;
use crate::limits::{RunLimits, Stopped};
use crate::record::Recording;

/// Runs until `end`, or until a limit, and writes what happens to `out`, while `recording` watches too. Then
/// does what [`conclude`] says, or only writes a summary if there was a limit.
///
/// # Errors
///
/// If `out` cannot be written to.
pub(crate) fn run(
    simulation: &mut Simulation,
    end: Time,
    limits: &RunLimits,
    recording: Option<&mut Recording>,
    out: impl Write,
) -> io::Result<Result<Wrong, Stopped>> {
    let mut printer = Printer::new(&simulation.names, &simulation.steps, out);
    let ended = limits.run(&mut simulation.sim, end, recording, &mut printer);
    let Printer {
        mut out, result, ..
    } = printer;
    result?;
    if let Err(stopped) = ended {
        let (totals, _) = simulation.outcome();
        writeln!(out, "{}  stopped: {totals}", simulation.sim.now())?;
        out.flush()?;
        return Ok(Err(stopped));
    }
    conclude(simulation, &mut out).map(Ok)
}

/// Writes a summary of a run that has ended.
///
/// The list says what is not as it should be at the end: a gNB that is not
/// connected to the core, a phone or data session that is not registered or open and
/// should be, or the other way around, a phone that got more or fewer answers to its
/// pings than it should, or one that did not get all the traffic that it asked for, except what was
/// lost while it went to another gNB. It also has the steps that never began and are not optional.
/// If it is empty, the run was a success.
///
/// # Errors
///
/// If `out` cannot be written to.
pub(crate) fn conclude(simulation: &Simulation, mut out: impl Write) -> io::Result<Wrong> {
    let (totals, nodes) = simulation.outcome();
    writeln!(out, "{}  end: {totals}", simulation.sim.now())?;
    out.flush()?;
    Ok(Wrong::new(simulation, nodes))
}

/// What is not as it should be at the end of a run.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Wrong {
    /// The steps that never began or that were cut short, and why.
    steps: Vec<String>,
    /// What is wrong with nodes, as in [`conclude`].
    nodes: Vec<String>,
}

impl Wrong {
    /// `nodes` is what [`Simulation::outcome`] says of them.
    pub(crate) fn new(simulation: &Simulation, nodes: Vec<String>) -> Self {
        Self {
            steps: simulation.wrong_steps(),
            nodes,
        }
    }

    /// What makes the run a failure, and what does not. With faults, nobody can say what should
    /// happen to the nodes. That the steps begin that are not optional is certain also then.
    pub(crate) fn judge(self, simulation: &Simulation) -> (Vec<String>, Vec<String>) {
        let Self { mut steps, nodes } = self;
        if simulation.has_interference() {
            return (steps, nodes);
        }
        steps.extend(nodes);
        (steps, Vec::new())
    }
}

/// Without what a run would end as it should, in words.
pub(crate) fn without(simulation: &Simulation) -> &'static str {
    if simulation.expected().has_limits {
        "without limits and faults"
    } else {
        "without faults"
    }
}

/// The name of a node, or its number if it has none.
pub(crate) fn name(names: &BTreeMap<NodeId, String>, id: NodeId) -> String {
    names
        .get(&id)
        .cloned()
        .or_else(|| outside_name(id))
        .unwrap_or_else(|| id.to_string())
}

/// Prints what happens, one line per event.
pub(crate) struct Printer<'a, W> {
    names: &'a BTreeMap<NodeId, String>,
    /// The steps of the scenario.
    steps: &'a [NamedStep],
    /// Length of the longest name.
    width: usize,
    out: W,
    /// The first error. Nothing is written after it.
    result: io::Result<()>,
}

impl<'a, W: Write> Printer<'a, W> {
    /// `steps` has those of the scenario.
    pub(crate) fn new(names: &'a BTreeMap<NodeId, String>, steps: &'a [NamedStep], out: W) -> Self {
        Self {
            names,
            steps,
            width: names.values().map(String::len).max().unwrap_or(0),
            out,
            result: Ok(()),
        }
    }

    /// Prints something that no node says.
    #[cfg(target_os = "linux")]
    pub(crate) fn note(&mut self, name: &str, text: &str, time: Time) {
        if self.result.is_ok() {
            let width = self.width;
            self.result = writeln!(self.out, "{time}  {name:width$}  {text}");
        }
    }

    /// Makes sure that everything is printed.
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        std::mem::replace(&mut self.result, Ok(()))?;
        self.out.flush()
    }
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
        if let Some(text) = describe(&event.kind, self.names, self.steps) {
            let (time, name) = (event.time, name(self.names, event.node));
            let width = self.width;
            self.result = writeln!(self.out, "{time}  {name:width$}  {text}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rusty_core_setup::{Between, Expected};
    use rusty_core_sim::Sim;

    use rusty_core_scenario::Scenario;

    use super::*;

    /// Without limits and a recording.
    fn run(simulation: &mut Simulation, end: Time, out: impl Write) -> io::Result<Wrong> {
        let limits = RunLimits::default();
        super::run(simulation, end, &limits, None, out).map(|ended| ended.expect("no limit"))
    }

    const EXAMPLE: &str = include_str!("../../../../scenarios/one-registration.yaml");
    const END: Time = Time::from_nanos(2_000_000_000);

    fn example() -> Simulation {
        let scenario = Scenario::parse(EXAMPLE).expect("a valid scenario");
        Simulation::new(&scenario).expect("a scenario that can run")
    }

    #[test]
    fn names_gnbs_that_do_not_find_each_other() {
        let example = include_str!("../../../../scenarios/moving-phones.yaml");
        let fault = "timeline:\n  f: {at: 0s, do: drop, who: {interface: xn, from: west}}";
        let scenario = Scenario::parse(&example.replacen("timeline:", fault, 1));
        let mut simulation = Simulation::new(&scenario.unwrap()).unwrap();
        let end = Time::from_nanos(500_000_000);
        let failed = run(&mut simulation, end, Vec::new()).unwrap().nodes;
        let of_gnbs = failed.iter().filter(|it| it.contains("over Xn"));
        let expected = [
            "west is not connected over Xn to middle, east",
            "middle is not connected over Xn to west",
            "east is not connected over Xn to west",
        ];
        assert_eq!(of_gnbs.collect::<Vec<_>>(), expected);
    }

    /// No scenario leads to this, so the test removes the AMF by hand.
    #[test]
    fn names_what_does_not_connect_or_register() {
        let mut simulation = example();
        let mut without_amf = Sim::with_hook(1, Between::default());
        for (id, node) in simulation.sim.nodes() {
            if !matches!(node, AnyNode::Amf(_)) {
                without_amf.insert(id, node.clone(), Time::ZERO).unwrap();
            }
        }
        *without_amf.hook_mut() = simulation.sim.hook().clone();
        simulation.sim = without_amf;
        let mut out = Vec::new();

        let failed = run(&mut simulation, END, &mut out).unwrap().nodes;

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

    /// No scenario leads to this, so the test changes what should happen. A first run says when
    /// everything is known.
    fn end_differently(yaml: &str, end: Time, change: impl FnOnce(&mut Expected)) -> Vec<String> {
        let mut simulation = Simulation::new(&Scenario::parse(yaml).unwrap()).unwrap();
        simulation.sim.run_until(end, &mut ());
        change(&mut simulation.sim.hook_mut().expected);
        simulation.outcome().1
    }

    /// Also if something else goes wrong on purpose, because that is no reason for it.
    #[test]
    fn a_step_that_never_began_makes_a_run_fail() {
        let judged = |timeline: &str| {
            let yaml = EXAMPLE.replacen("timeline:", timeline, 1);
            let scenario = Scenario::parse(&yaml).unwrap();
            let mut simulation = Simulation::new(&scenario).unwrap();
            let end = Time::ZERO.after(scenario.stop.at);
            simulation.sim.run_until(end, &mut ());
            Wrong::new(&simulation, Vec::new()).judge(&simulation).0
        };
        let steps = "timeline:
  crash: {when: {kind: reported, node: phone-1, name: Registered, nth: 7}, who: amf, do: restart}
  after-that: {after: crash, who: amf, do: restart}";
        let expected = [
            "step crash never began, because Registered happened 1 of 7 times in time",
            "step after-that never began, because step crash never began",
        ];
        assert_eq!(judged(steps), expected);
        let optional = steps.replace("nth: 7}", "nth: 7}, optional: true");
        assert_eq!(judged(&optional), [""; 0]);
    }

    #[test]
    fn names_a_phone_that_should_not_be_registered() {
        let failed = end_differently(EXAMPLE, END, |expected| expected.registered.clear());
        assert_eq!(failed, ["phone-1 is registered"]);
    }

    /// The phone hears nothing any more, and has sent nothing for longer than the core waits.
    #[test]
    fn names_a_phone_that_the_core_gave_up() {
        let ping = include_str!("../../../../scenarios/one-ping.yaml");
        let yaml = ping
            .replace("  at: 5s\n", "  at: 700s\n")
            .replace("network:\n", "network:\n  periodic_update: 1min\n")
            .replace(
                "    tracking_area:",
                "    inactivity_timer: 5s\n    tracking_area:",
            );
        let fault = "  mute: {at: 8s, who: {interface: radio, from: phone-1}, do: drop}\n";
        let scenario = Scenario::parse(&format!("{yaml}{fault}")).unwrap();
        for (seconds, registered) in [(590, true), (620, false)] {
            let mut simulation = Simulation::new(&scenario).unwrap();
            let end = Time::ZERO.after(Duration::from_secs(seconds));
            let mut out = Vec::new();
            let failed = run(&mut simulation, end, &mut out).unwrap().nodes;
            let text = String::from_utf8(out).unwrap();
            let last = text.lines().last().unwrap();
            if registered {
                assert_eq!(failed, Vec::<String>::new());
                assert!(
                    last.contains(", 1 of 1 phones registered, 1 data"),
                    "{last}"
                );
            } else {
                let expected = [
                    "phone-1 is not registered in the core any more",
                    "phone-1 does not have data session 1",
                ];
                assert_eq!(failed, expected);
                assert!(
                    last.contains(", 0 of 1 phones registered, 2 pings"),
                    "{last}"
                );
            }
        }
    }

    /// The core has lost its state, and the phone has not said anything since.
    #[test]
    fn names_a_phone_that_the_core_forgot() {
        let ping = include_str!("../../../../scenarios/one-ping.yaml");
        let fault = "timeline:\n  crash: {at: 4500ms, who: amf, do: restart}";
        let scenario = Scenario::parse(&ping.replacen("timeline:", fault, 1)).unwrap();
        let mut simulation = Simulation::new(&scenario).unwrap();
        let end = Time::ZERO.after(scenario.stop.at);
        let failed = run(&mut simulation, end, Vec::new(), ()).unwrap().nodes;
        let expected = "phone-1 is not registered in the core any more".to_owned();
        assert!(failed.contains(&expected), "{failed:?}");
    }

    #[test]
    fn names_a_phone_with_too_few_or_too_many_answers() {
        let failed = end_differently(EXAMPLE, END, |expected| {
            let phone = *expected.registered.first().unwrap();
            expected.answered_pings.insert(phone, 2);
        });
        assert_eq!(failed, ["phone-1 has 0 of 2 answers to its pings"]);

        let ping = include_str!("../../../../scenarios/one-ping.yaml");
        let end = Time::from_nanos(5_000_000_000);
        let failed = end_differently(ping, end, |expected| expected.answered_pings.clear());
        assert_eq!(failed, ["phone-1 has 2 of 0 answers to its pings"]);
    }

    /// No scenario leads to this, so the test removes the data network by hand.
    #[test]
    fn names_a_phone_that_did_not_get_its_traffic() {
        let traffic = include_str!("../../../../scenarios/traffic.yaml");
        let scenario = Scenario::parse(traffic).unwrap();
        let mut simulation = Simulation::new(&scenario).unwrap();
        let end = Time::from_nanos(3_500_000_000);
        let mut out = Vec::new();
        let failed = run(&mut simulation, end, &mut out).unwrap().nodes;
        // Some phones are still to come.
        let is_about_traffic = |problem: &String| problem.contains("traffic");
        assert!(!failed.iter().any(is_about_traffic), "{failed:?}");
        let text = String::from_utf8(out).unwrap();
        for line in [
            "2.000000000  timeline   sends command to exchange traffic with 198.51.100.1 in data session 1 to cameras-1\n",
            "3.000000000  cameras-1  sent 100 packets (135800 octets) of traffic in data session 1\n",
            "3.000000000  cameras-1  got 5 packets (300 octets) of traffic in data session 1\n",
            "3.000000000  internet   got 100 packets (135800 octets) of traffic from 10.0.0.",
            "3.000000000  internet   sent 5 packets (300 octets) of traffic to 10.0.0.",
        ] {
            assert!(text.contains(line), "{line} is not in {text}");
        }
        assert!(text.contains(" packets of traffic sent and "), "{text}");

        let mut simulation = Simulation::new(&scenario).unwrap();
        let mut without = Sim::with_hook(1, simulation.sim.hook().clone());
        for (id, node) in simulation.sim.nodes() {
            if !matches!(node, AnyNode::DataNetwork(_)) {
                without.insert(id, node.clone(), Time::ZERO).unwrap();
            }
        }
        simulation.sim = without;
        let failed = run(&mut simulation, end, Vec::new()).unwrap().nodes;
        let expected = "cameras-1 got 0 of 5 packets of the traffic that it asked for".to_owned();
        assert!(failed.contains(&expected), "{failed:?}");
    }

    /// The old gNB sends more packets than the new one keeps for a phone that is on its way.
    #[test]
    fn a_packet_that_a_handover_lost_is_no_failure() {
        let moving = include_str!("../../../../scenarios/moving-phones.yaml");
        let steady = "traffic: {every: 390ms, timing: steady, uplink: {packets: 1, octets: 100}, downlink: {packets: 1100, octets: 100}}\n    mobility:\n      model: path";
        let yaml = moving.replace("mobility:\n      model: path", steady);
        let yaml = yaml.replace(
            "count: 5\n    first_supi: imsi-999700000001001",
            "count: 1\n    first_supi: imsi-999700000001001",
        );
        let slow = "timeline:
  slow: {at: 0s, do: delay, by: 100ms, who: {interface: n6}}
  slower: {at: 0s, do: delay, by: 400ms, who: {interface: radio}}";
        let yaml = yaml.replace("timeline:", slow);
        let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
        let mut out = Vec::new();
        let failed = run(&mut simulation, Time::from_nanos(30_000_000_000), &mut out);
        assert_eq!(failed.unwrap(), Wrong::default());
        let text = String::from_utf8(out).unwrap();
        let last = text.lines().last().unwrap();
        assert!(last.contains(" packets lost in handovers"), "{last}");
    }

    /// The SMF only has IPv4.
    #[test]
    fn a_session_that_does_not_open_is_a_failure() {
        let open = "do: register\n  \
                    open: {at: 1500ms, who: phone-1, do: open_session, session_type: ipv6}";
        let scenario = Scenario::parse(&EXAMPLE.replace("do: register", open));
        let mut simulation = Simulation::new(&scenario.unwrap()).unwrap();
        let mut out = Vec::new();

        let failed = run(&mut simulation, END, &mut out).unwrap();

        assert_eq!(failed.nodes, ["phone-1 does not have data session 1"]);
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

        let error = run(&mut example(), END, Full).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    }
}
