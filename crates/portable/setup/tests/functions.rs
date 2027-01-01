//! Core functions that need time for messages, in whole networks.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Limit, LimitEvent, Message, Simulation, Timer};
use rusty_core_types::collections::{BTreeMap, BTreeSet};

const EXAMPLE: &str = include_str!("../../../../scenarios/busy-core.yaml");
const END: Time = Time::from_nanos(45_000_000_000);

/// When each node handled which messages.
#[derive(Default)]
struct Seen {
    events: Vec<String>,
    /// When a message was sent, and to whom.
    sent: BTreeMap<EventId, (Time, NodeId)>,
    /// How long the messages to each node were under way, in the order in which it handled them.
    took: BTreeMap<NodeId, Vec<Duration>>,
    /// When each node handled something.
    handled: BTreeMap<NodeId, Vec<Time>>,
    dropped: BTreeMap<(NodeId, Limit), u64>,
    waited: BTreeMap<(NodeId, Limit), u64>,
    full: BTreeSet<(NodeId, Limit)>,
    /// When something got full and free, in milliseconds.
    turns: Vec<(&'static str, u64)>,
    lost: u64,
}

impl Observer<AnyNode> for Seen {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.events.push(format!("{event:?}"));
        match &event.kind {
            EventKind::Sent { to, .. } => {
                self.sent.insert(event.id, (event.time, *to));
            }
            EventKind::Input(Input::Message { .. }) => {
                let sent = event.cause.and_then(|cause| self.sent.get(&cause));
                if let Some((sent, to)) = sent {
                    assert_eq!(*to, event.node);
                    let took = event.time.since(*sent);
                    self.took.entry(event.node).or_default().push(took);
                }
                self.handled.entry(event.node).or_default().push(event.time);
            }
            EventKind::Reported(Event::Limit(said)) => {
                let at = (event.node, said.limit());
                let millis = event.time.as_nanos() / 1_000_000;
                match said {
                    LimitEvent::Dropped { amount, .. } => {
                        *self.dropped.entry(at).or_default() += amount.packets;
                    }
                    LimitEvent::Waited { .. } => *self.waited.entry(at).or_default() += 1,
                    LimitEvent::Full { .. } => {
                        self.turns.push(("full", millis));
                        assert!(self.full.insert(at), "{at:?} twice");
                    }
                    LimitEvent::Free { .. } => {
                        self.turns.push(("free", millis));
                        assert!(self.full.remove(&at), "{at:?} was not");
                    }
                    LimitEvent::Returned { .. } | LimitEvent::SentAgain { .. } => {}
                }
            }
            EventKind::Fault {
                effect: FaultEffect::LostUnderWay { .. },
                ..
            } => self.lost += 1,
            _ => {}
        }
    }
}

fn simulation(yaml: &str) -> Simulation {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}\n{yaml}"));
    Simulation::new(&scenario).unwrap()
}

fn run(yaml: &str) -> (Simulation, Seen) {
    let mut simulation = simulation(yaml);
    let mut seen = Seen::default();
    simulation.sim.run_until(END, &mut seen);
    (simulation, seen)
}

/// The node with this name.
fn node(simulation: &Simulation, name: &str) -> NodeId {
    let mut names = simulation.names.iter();
    *names.find(|(_, other)| *other == name).unwrap().0
}

/// The example with these functions, and only a few phones.
fn small(functions: &str, timeline: &str) -> String {
    let (start, rest) = EXAMPLE.split_once("  functions:\n").unwrap();
    let (_, rest) = rest.split_once("\ngnbs:").unwrap();
    let (rest, end) = rest.split_once("timeline:\n").unwrap();
    let (_, end) = end.split_once("\ncapture:").unwrap();
    let rest = rest.replacen("count: 100", "count: 20", 1);
    format!(
        "{start}  functions: {functions}\n\ngnbs:{rest}timeline:\n  on: {{at: 1s, who: people, do: \
         register}}\n{timeline}\ncapture:{end}"
    )
}

#[test]
fn a_function_answers_when_its_time_is_over() {
    let (simulation, seen) = run(&small("{ausf: {at_once: none, time: 3ms}}", ""));
    let (ausf, amf) = (node(&simulation, "ausf"), node(&simulation, "amf"));
    let took = &seen.took[&ausf];
    assert!(took.len() > 20);
    assert!(took.iter().all(|took| *took == Duration::from_millis(3)));
    // The others still need no time, and nothing has to wait.
    assert!(seen.took[&amf].iter().all(Duration::is_zero));
    assert!(seen.waited.is_empty() && seen.full.is_empty());
}

#[test]
fn a_function_handles_only_so_many_at_once() {
    for at_once in [1, 3] {
        let functions = format!("{{amf: {{at_once: {at_once}, time: 2ms}}}}");
        let (simulation, seen) = run(&small(&functions, ""));
        let amf = node(&simulation, "amf");
        let handled = &seen.handled[&amf];
        // Of any that many and one more, the last comes at least one time later than the first. Commands take no time.
        let pairs = handled.iter().zip(&handled[at_once..]);
        for (first, last) in pairs {
            assert!(last.since(*first) >= Duration::from_millis(2), "{first:?}");
        }
        assert!(seen.waited[&(amf, Limit::Function)] > 0);
        assert!(seen.dropped.is_empty());
    }
}

#[test]
fn some_messages_take_another_time() {
    let functions = "{amf: {at_once: none, time: 1ms, times: {InitialUeMessage: 9ms}}}";
    let (simulation, seen) = run(&small(functions, ""));
    let took: BTreeSet<_> = (seen.took[&node(&simulation, "amf")].iter())
        .map(Duration::as_millis)
        .collect();
    assert_eq!(took, [1, 9].into());
}

/// Those who ask again make a slow function slower.
#[test]
fn repeated_requests_make_a_slow_function_slower() {
    let asked = |time: &str| {
        let functions = format!("{{udm: {{time: {time}}}}}");
        let (simulation, seen) = run(&small(&functions, ""));
        let udm = node(&simulation, "udm");
        seen.sent.values().filter(|(_, to)| *to == udm).count()
    };
    assert!(asked("900ms") > asked("1ms"));
}

#[test]
fn a_full_function_loses_messages_and_says_so() {
    let (simulation, seen) = run(EXAMPLE);
    let (amf, upf) = (node(&simulation, "amf"), node(&simulation, "upf"));
    assert!(seen.dropped[&(amf, Limit::Function)] > 0);
    assert!(seen.dropped[&(upf, Limit::UserPlane)] > 0);
    assert!(seen.full.is_empty(), "{:?}", seen.full);
}

/// It counts how long something waited, and not how long it takes then.
#[test]
fn a_function_is_full_while_something_waits_for_too_long() {
    let turns = |functions: &str, step: &str| {
        let yaml = small(functions, step).replacen("count: 20", "count: 2", 1);
        run(&yaml.replacen("do: register}", "do: register, gap: 100ms}", 1))
            .1
            .turns
    };
    // The first phone asks for its session a moment after 2 s, and the second one 100 ms later. The AMF would ask
    // again after 2 s.
    let slow = "{smf: {times: {CreateSmContext: 900ms}}}";
    // Then it handles the second request, and the answer of the UDM for the first one waits.
    let both = [
        ("full", 2200),
        ("free", 2900),
        ("full", 3000),
        ("free", 3800),
    ];
    assert_eq!(turns(slow, ""), both);
    let step = "  help: {at: 2500ms, who: smf, do: change_limits, at_once: none}\n";
    assert_eq!(turns(slow, step), [("full", 2200), ("free", 2500)]);
}

#[test]
fn what_waits_in_a_function_is_lost_with_its_state() {
    let crash = "  crash: {at: 1010ms, who: amf, do: restart}\n";
    let (simulation, seen) = run(&small("{amf: {time: 5ms}}", crash));
    assert!(seen.lost > 0);
    let amf = node(&simulation, "amf");
    let handled = &seen.handled[&amf];
    let crash = Time::from_nanos(1_010_000_000);
    let first = handled.iter().find(|time| **time >= crash).unwrap();
    assert!(first.since(crash) >= Duration::from_millis(5));
}

#[test]
fn a_step_makes_a_function_slower_and_it_recovers() {
    let functions = "{ausf: {at_once: none, time: 1ms, times: {Confirm: 2ms}}}";
    let took = |change: &str| {
        let step =
            format!("  slow: {{at: 500ms, for: 10s, who: ausf, do: change_limits, {change}}}\n");
        let yaml = small(functions, &step);
        let one_by_one = yaml.replacen("do: register}", "do: register, gap: 1s}", 1);
        let (simulation, seen) = run(&one_by_one);
        let took = seen.took[&node(&simulation, "ausf")].iter();
        took.map(Duration::as_millis).collect::<BTreeSet<_>>()
    };
    // A share counts for every message.
    assert_eq!(took("time: \"1000%\""), [1, 2, 10, 20].into());
    assert_eq!(took("time: 7ms"), [1, 2, 7].into());
    assert_eq!(took("time: none"), [0, 1, 2].into());
}

/// A share is of what the file says, and not of what an older step has set.
#[test]
fn a_share_counts_for_every_message_after_another_step() {
    let functions = "{ausf: {time: 10ms, times: {Confirm: 20ms}}}";
    let took = |before: &str| {
        let steps = format!(
            "{before}  share: {{at: 600ms, who: ausf, do: change_limits, time: \"200%\"}}\n"
        );
        let (simulation, seen) = run(&small(functions, &steps));
        let took = seen.took[&node(&simulation, "ausf")].iter();
        took.map(Duration::as_millis).collect::<Vec<_>>()
    };
    let alone = took("");
    for time in ["7ms", "none", "\"50%\""] {
        let before =
            format!("  other: {{at: 500ms, who: ausf, do: change_limits, time: {time}}}\n");
        assert_eq!(took(&before), alone, "{time}");
    }
}

#[test]
fn a_step_can_limit_a_function_without_limits() {
    let step = "  slow: {at: 500ms, who: amf, do: change_limits, time: 5ms, queue: 3}\n";
    let (simulation, seen) = run(&small("{}", step));
    assert!(seen.dropped[&(node(&simulation, "amf"), Limit::Function)] > 0);
}

/// A saved run goes on in the same way, and the same seed gives the same events.
#[test]
fn a_run_can_be_saved_while_messages_wait() {
    let (_, whole) = run(EXAMPLE);
    let mut first = simulation(EXAMPLE);
    let mut seen = Seen::default();
    for seconds in [1, 2, 3, 31, 33] {
        first.sim.run_until(
            Time::from_nanos(seconds * 1_000_000_000 + 300_000_000),
            &mut seen,
        );
        let saved = serde_json::to_string(&first.sim).unwrap();
        first.sim = serde_json::from_str(&saved).unwrap();
    }
    first.sim.run_until(END, &mut seen);
    let different = seen
        .events
        .iter()
        .zip(&whole.events)
        .find(|(one, other)| one != other);
    assert_eq!(different, None);
    assert_eq!(seen.events.len(), whole.events.len());
}

/// A tenth of the phones at a tenth of the AMF waits about as long as all of them at the whole one.
#[test]
fn a_part_of_the_phones_waits_as_long_as_all() {
    let mean = |scale: &str, count: &str| {
        // All of them come within 2 s, and the AMF needs longer than that for them.
        let yaml = small("{amf: {at_once: none, time: 0ms}}", "")
            .replacen("{at_once: none, time: 0ms}", "{at_once: 1, time: 2ms}", 1)
            .replacen("limits:\n", &format!("limits:\n  scale: {scale}\n"), 1)
            .replacen("count: 20", count, 1)
            .replacen("do: register}", "do: register, over: 2s}", 1);
        let (simulation, seen) = run(&yaml);
        let took = &seen.took[&node(&simulation, "amf")];
        // Whatever the scale, a message without others before it takes its usual time.
        assert_eq!(
            took.iter().min(),
            Some(&Duration::from_millis(2)),
            "{scale}"
        );
        let sum: Duration = took.iter().sum();
        sum.as_secs_f64() / f64::from(u32::try_from(took.len()).unwrap())
    };
    let (whole, part, alone) = (
        mean("100%", "count: 400"),
        mean("10%", "count: 40"),
        mean("100%", "count: 40"),
    );
    assert!(
        (0.6..1.6).contains(&(part / whole)),
        "{part} instead of {whole}"
    );
    assert!(alone * 3.0 < whole, "{alone} and {whole}");
}

const CROWD: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
limits: {functions: {amf: {time: 5ms}}}
gnbs: {town: {id: 000001/24, tracking_area: "000001"}}
phones: {}
groups: {people: {count: 600, first_supi: imsi-999700000000001, gnbs: [town]}}
timeline: {come: {at: 1s, who: people, do: register, over: 4s}}
capture: {interfaces: []}
stop: {at: 2000s}
"#;

/// After a step that made it slow, an AMF is soon done with a tenth of the phones too.
#[test]
fn a_step_that_ends_counts_for_phones_that_are_not_there() {
    for (scale, count) in [("100%", 400), ("10%", 40), ("5%", 20)] {
        let yaml = CROWD
            .replacen("{functions", &format!("{{scale: {scale}, functions"), 1)
            .replacen("time: 5ms", "time: 1ms", 1)
            .replacen("count: 600", &format!("count: {count}"), 1)
            .replacen(
                "timeline: {come: {at: 1s, who: people, do: register, over: 4s}}",
                "timeline:\n  slow: {at: 1s, for: 5s, who: amf, do: change_limits, time: 1s}\n  \
                 come: {at: 2s, who: people, do: register, over: 1s}",
                1,
            );
        let mut simulation = simulation(&yaml);
        let end = Time::from_nanos(10_000_000_000);
        simulation.sim.run_until(end, &mut ());
        let phones = simulation
            .sim
            .nodes()
            .filter(|(_, node)| matches!(node, AnyNode::Phone(phone) if phone.is_registered()));
        assert_eq!(phones.count(), count, "{scale}");
    }
}

/// The same goes for the UPFs, with which the SMF makes an association before any phone comes.
#[test]
fn upfs_take_no_longer_if_few_phones_are_there() {
    let upfs = "slices: [\"1\"], upfs: {u1: {}, u2: {}, u3: {}, u4: {}}";
    let [whole, part] = ["100%", "1%"].map(|scale| {
        let limits = format!("{{scale: {scale}, functions: {{smf: {{time: 20ms}}}}}}");
        let yaml = CROWD.replacen("slices: [\"1\"]", upfs, 1).replacen(
            "{functions: {amf: {time: 5ms}}}",
            &limits,
            1,
        );
        let mut simulation = simulation(&yaml);
        let mut seen = Seen::default();
        let second = Time::from_nanos(1_000_000_000);
        simulation.sim.run_until(second, &mut seen);
        seen.handled.remove(&node(&simulation, "smf")).unwrap()
    });
    assert!(whole.len() >= 4);
    assert_eq!(whole, part);
}

/// What finds no room in the queue is lost too while a function is busy for phones that are not there.
#[test]
fn a_queue_is_full_while_a_function_is_busy_for_others() {
    let limits = "{scale: 1%, functions: {amf: {time: 20ms, queue: 100}}}";
    let yaml = CROWD
        .replacen("{functions: {amf: {time: 5ms}}}", limits, 1)
        .replacen("count: 600", "count: 10", 1)
        .replacen("over: 4s", "over: 1s", 1);
    let mut simulation = simulation(&yaml);
    let mut seen = Seen::default();
    simulation
        .sim
        .run_until(Time::from_nanos(2_900_000_000), &mut seen);
    // Each message takes 2 s, so that of the first phone is the only one that it handles, and one of the others waits.
    let amf = node(&simulation, "amf");
    let handled = seen.handled[&amf].iter();
    assert_eq!(
        handled
            .filter(|time| **time > Time::from_nanos(1_000_000_000))
            .count(),
        1
    );
    // The first one also answers the AMF.
    assert_eq!(seen.dropped[&(amf, Limit::Function)], 9);
}

/// A step knows how long each message takes that waits, and each of those that are not there. All of it is nothing new.
#[test]
fn a_step_that_changes_nothing_moves_nothing() {
    let limits = "{scale: 25%, functions: {amf: {time: 1ms, times: {InitialUeMessage: 100ms}}}}";
    let yaml = CROWD
        .replacen("{functions: {amf: {time: 5ms}}}", limits, 1)
        .replacen("count: 600", "count: 3", 1)
        .replacen("over: 4s", "over: 1ms", 1);
    let handled = |yaml: &str| {
        let mut simulation = simulation(yaml);
        let mut seen = Seen::default();
        let end = Time::from_nanos(5_000_000_000);
        simulation.sim.run_until(end, &mut seen);
        seen.handled.remove(&node(&simulation, "amf")).unwrap()
    };
    let without = handled(&yaml);
    // First while messages wait, then while it is busy for phones that are not there.
    for millis in [1_050, 1_150] {
        let step = format!(
            "timeline:\n  s: {{at: {millis}ms, who: amf, do: change_limits, time: \"100%\"}}\n  \
             come: {{at: 1s, who: people, do: register, over: 1ms}}\n"
        );
        let come = "timeline: {come: {at: 1s, who: people, do: register, over: 1ms}}\n";
        assert!(yaml.contains(come));
        assert_eq!(handled(&yaml.replacen(come, &step, 1)), without, "{millis}");
    }
}

/// A message that takes no time waits too while a function is busy for phones that are not there.
#[test]
fn nothing_passes_a_function_that_is_busy_for_others() {
    let limits = "{scale: 1%, functions: {amf: {time: 0ms, times: {InitialUeMessage: 20ms}}}}";
    let yaml = CROWD
        .replacen("{functions: {amf: {time: 5ms}}}", limits, 1)
        .replacen("count: 600", "count: 1", 1)
        .replacen("over: 4s", "over: 1ms", 1);
    let mut simulation = simulation(&yaml);
    // It is busy from 1 s to 3 s with the first message of the phone.
    for (millis, count) in [(2_990, 0), (3_100, 1)] {
        let end = Time::from_nanos(millis * 1_000_000);
        simulation.sim.run_until(end, &mut ());
        let phones = simulation.sim.nodes();
        let phones = phones
            .filter(|(_, node)| matches!(node, AnyNode::Phone(phone) if phone.is_registered()));
        assert_eq!(phones.count(), count, "after {millis} ms");
    }
}

/// A small run has all gNBs of a place. So an AMF does not need longer for these.
#[test]
fn gnbs_take_no_longer_if_few_phones_are_there() {
    let gnbs: Vec<String> = (1..=40)
        .map(|id| format!("  g{id}: {{id: {id:06x}/24, tracking_area: \"000001\"}}\n"))
        .collect();
    let gnbs = gnbs.concat();
    for (scale, count) in [("100%", 100), ("1%", 1)] {
        let yaml = CROWD
            .replacen("{functions", &format!("{{scale: {scale}, functions"), 1)
            .replacen("count: 600", &format!("count: {count}"), 1)
            .replacen(
                "gnbs: {town: {id: 000001/24, tracking_area: \"000001\"}}\n",
                &format!("gnbs:\n{gnbs}"),
                1,
            )
            .replacen("gnbs: [town]", "gnbs: [g1]", 1);
        let mut simulation = simulation(&yaml);
        let mut seen = Seen::default();
        let second = Time::from_nanos(1_000_000_000);
        simulation.sim.run_until(second, &mut seen);
        let amf = simulation.sim.nodes();
        let (amf, _) = { amf }
            .find(|(_, node)| matches!(node, AnyNode::Amf(_)))
            .unwrap();
        let handled = &seen.handled[&amf];
        assert_eq!(handled.len(), 40, "{scale}");
        assert!(
            handled
                .iter()
                .all(|&time| time < Time::from_nanos(210_000_000))
        );
    }
}
