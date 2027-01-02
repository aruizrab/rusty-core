//! Core functions that need time for messages, in whole networks.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_amf as amf;
use rusty_core_codec::nas::{GmmCause, sm::SmCause};
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Limit, LimitEvent, Message, Simulation, Timer};
use rusty_core_smf as smf;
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
    /// When a function got full and free, and when it heard of that.
    said: Vec<(Time, NodeId, bool)>,
    heard: Vec<(Time, NodeId, bool)>,
    lost: u64,
}

impl Observer<AnyNode> for Seen {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.events.push(format!("{event:?}"));
        match &event.kind {
            EventKind::Sent { to, .. } => {
                self.sent.insert(event.id, (event.time, *to));
            }
            EventKind::Input(Input::Message { message, .. }) => {
                // That is how a function hears about itself.
                if let Message::Overloaded(is_full) = message.with_keys() {
                    self.heard.push((event.time, event.node, *is_full));
                    return;
                }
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
                        self.said.push((event.time, event.node, true));
                        assert!(self.full.insert(at), "{at:?} twice");
                    }
                    LimitEvent::Free { .. } => {
                        self.turns.push(("free", millis));
                        self.said.push((event.time, event.node, false));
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
    let slow = "{smf: {times: {CreateSmContext: 900ms}, back_off: none}}";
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
        // All of them come within 2 s, and the AMF needs longer than that for them. Nobody is turned away, which would
        // depend on chance.
        let amf = "{at_once: 1, time: 2ms, back_off: none, ask_gnbs: none}";
        let yaml = small("{amf: {at_once: none, time: 0ms}}", "")
            .replacen("{at_once: none, time: 0ms}", amf, 1)
            .replacen("limits:\n", &format!("limits:\n  scale: {scale}\n"), 1)
            .replacen("count: 20", count, 1)
            .replacen("do: register}", "do: register, over: 2s}", 1);
        let mut simulation = simulation(&yaml);
        let mut seen = Seen::default();
        let end = Time::from_nanos(10_000_000_000);
        simulation.sim.run_until(end, &mut seen);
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

/// 600 phones come to an AMF that needs 5 ms for each message.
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
            .replacen("time: 5ms", "time: 1ms, back_off: none, ask_gnbs: none", 1)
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
    let limits =
        "{scale: 1%, functions: {amf: {time: 20ms, queue: 100, back_off: none, ask_gnbs: none}}}";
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
        // It also hears that it is full.
        assert!(handled.len() >= 40, "{scale}");
        assert!(
            handled
                .iter()
                .all(|&time| time < Time::from_nanos(210_000_000))
        );
    }
}

/// How many of them are registered at this time, in seconds.
fn registered(functions: &str, at: u64) -> usize {
    let mut simulation = simulation(&CROWD.replacen("time: 5ms", functions, 1));
    let end = Time::from_nanos(at * 1_000_000_000);
    simulation.sim.run_until(end, &mut ());
    let phones = simulation.sim.nodes();
    let phones =
        phones.filter(|(_, node)| matches!(node, AnyNode::Phone(phone) if phone.is_registered()));
    phones.count()
}

/// Longer than the 30 minutes for which a phone stays away at most that knows no keys of the network.
#[test]
fn an_amf_that_turns_phones_away_serves_all_of_them_in_the_end() {
    assert_eq!(registered("time: 5ms, ask_gnbs: none", 2000), 600);
    // Without that, it works for phones that have already given up.
    let without = registered("time: 5ms, back_off: none, ask_gnbs: none", 300);
    assert!(without < 200, "{without}");
}

/// The gNBs keep so many away that the AMF has time for the others.
#[test]
fn an_amf_that_asks_the_gnbs_for_help_is_soon_done() {
    assert_eq!(registered("time: 5ms, back_off: none", 120), 600);
}

/// How many phones have a data session at this time, in seconds, if the SMF needs 20 ms for each message.
fn with_sessions(smf: &str, at: u64) -> usize {
    let yaml = CROWD.replacen("amf: {time: 5ms}", smf, 1).replacen(
        "gnbs: [town]",
        "gnbs: [town], open_session_after: 1s",
        1,
    );
    let mut simulation = simulation(&yaml);
    let end = Time::from_nanos(at * 1_000_000_000);
    simulation.sim.run_until(end, &mut ());
    let phones = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone.data_sessions().count()),
        _ => None,
    });
    phones.sum()
}

#[test]
fn an_smf_that_refuses_sessions_serves_nearly_all_of_them_in_the_end() {
    // A few of the first ones wait for so long in the SMF that it gives up.
    let alone = "amf: {back_off: 10min}, smf: {time: 20ms, back_off: 10min, tell_others: none}";
    let refuses = with_sessions(alone, 2000);
    assert!(refuses > 590, "{refuses}");
    // If the AMF refuses for it too, nobody waits for so long.
    let told = "amf: {back_off: 10min}, smf: {time: 20ms, back_off: 10min}";
    assert_eq!(with_sessions(told, 3000), 600);
    // Without that, it works for phones that have already given up.
    let without = with_sessions("smf: {time: 20ms, back_off: none, tell_others: none}", 2000);
    assert!(without < 100, "{without}");
}

/// Which nodes asked others to hold back, and by how much at most.
#[derive(Default)]
struct Told {
    by: BTreeMap<NodeId, u8>,
    /// How many phones and sessions were refused.
    refused: usize,
    /// How many sessions wait for a UPF.
    waits: usize,
}

impl Observer<AnyNode> for Told {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match &event.kind {
            EventKind::Sent { message, .. } => {
                let overload = match message.with_keys() {
                    Message::Nausf(message) => message.overload(),
                    Message::Nudm(message) => message.overload(),
                    Message::Nnssf(message) => message.overload(),
                    Message::Nnsacf(message) => message.overload(),
                    Message::Npcf(message) => message.overload(),
                    Message::Neir(message) => message.overload(),
                    Message::Nsmf(message) => message.overload(),
                    Message::N4(datagram) => {
                        let decoded = rusty_core_codec::pfcp::Message::decode(&datagram.0).unwrap();
                        decoded.message.body.overload()
                    }
                    _ => None,
                };
                if let Some(overload) = overload {
                    let most = self.by.entry(event.node).or_default();
                    *most = overload.reduction.max(*most);
                }
            }
            EventKind::Reported(
                Event::Amf(
                    amf::Event::NotRegistered {
                        reason: amf::Failure::Rejected(GmmCause::Congestion),
                        ..
                    }
                    | amf::Event::NotForwarded { .. },
                )
                | Event::Smf(smf::Event::DataSessionRefused {
                    cause: SmCause::InsufficientResources,
                    ..
                }),
            ) => self.refused += 1,
            EventKind::Reported(Event::Smf(smf::Event::DataSessionWaits { .. })) => self.waits += 1,
            _ => {}
        }
    }
}

/// What waited is gone with a restart, so the function has room at once.
#[test]
fn a_function_that_restarts_has_room_again() {
    let yaml = CROWD
        .replacen("time: 5ms", "time: 50ms", 1)
        .replacen("count: 600", "count: 20", 1)
        .replacen("over: 4s", "over: 100ms", 1)
        .replacen(
            "timeline: {",
            "timeline: {again: {at: 2s, who: amf, do: restart}, ",
            1,
        );
    let mut simulation = simulation(&yaml);
    let mut seen = Seen::default();
    simulation
        .sim
        .run_until(Time::from_nanos(2_500_000_000), &mut seen);
    assert_eq!(seen.turns[1..2], [("free", 2000)], "{:?}", seen.turns);
}

/// Also if nobody asks it anything afterwards, or if the gNB is gone whose messages waited.
#[test]
fn a_function_is_free_as_soon_as_nothing_waits() {
    for (function, step) in [
        ("ausf", "who: ausf, do: restart"),
        ("amf", "who: town, do: disconnect, for: 5s"),
    ] {
        let yaml = CROWD
            .replacen(
                "amf: {time: 5ms}",
                &format!("{function}: {{time: 100ms}}"),
                1,
            )
            .replacen("over: 4s", "over: 100ms", 1)
            .replacen(
                "timeline: {",
                &format!("timeline: {{step: {{at: 2s, {step}}}, "),
                1,
            );
        let mut simulation = simulation(&yaml);
        let mut seen = Seen::default();
        let end = Time::from_nanos(2_000_000_000);
        simulation.sim.run_until(end, &mut seen);
        let function = node(&simulation, function);
        assert_eq!(seen.said.last(), Some(&(end, function, false)));
        assert_eq!(seen.heard, seen.said);
    }
}

/// A queue can be so short that it is full before anything waits for long.
#[test]
fn a_function_hears_at_once_that_its_queue_is_full() {
    let yaml = CROWD
        .replacen("amf: {time: 5ms}", "udm: {time: 10ms, queue: 3}", 1)
        .replacen("2000s", "20s", 1);
    let (simulation, seen) = run(&yaml);
    let udm = node(&simulation, "udm");
    assert!(seen.dropped[&(udm, Limit::Function)] > 0);
    assert!(seen.heard.len() > 2, "{:?}", seen.heard);
    assert_eq!(seen.heard, seen.said);
}

/// TS 29.500 §6.4.3 and TS 29.244 §6.2.4: each function that has too much to do says so, and the AMF and the SMF ask it less.
#[test]
fn every_function_can_ask_others_to_hold_back() {
    let whole = CROWD
        .replacen(
            "slices: [\"1\"]",
            "slices: [\"1\"], nssf: {}, pcf: {}, eir: {}, nsacf: {slices: {\"1\": {phones: 9999, sessions: 9999}}}",
            1,
        )
        .replacen(
            "gnbs: [town]",
            "gnbs: [town], open_session_after: 1s, requested_slices: [\"1\"]",
            1,
        );
    let run = |name: &str, tells: &str| {
        // The SMF turns nobody away itself, so that only the AMF does.
        let back_off = if name == "smf" {
            ", back_off: none"
        } else {
            ""
        };
        let limits = format!("{name}: {{time: 30ms{back_off}{tells}}}");
        let mut simulation = simulation(&whole.replacen("amf: {time: 5ms}", &limits, 1));
        let mut told = Told::default();
        let end = Time::from_nanos(20_000_000_000);
        simulation.sim.run_until(end, &mut told);
        let by = told.by.iter();
        let by = by.map(|(node, most)| (simulation.names[node].clone(), *most));
        (by.collect::<Vec<_>>(), told.refused)
    };
    for name in ["ausf", "udm", "nssf", "pcf", "eir", "nsacf", "smf", "upf"] {
        let (by, refused) = run(name, "");
        assert_eq!(by, [(name.to_owned(), 99)]);
        assert!(refused > 100, "{name}: {refused}");
        let (by, refused) = run(name, ", tell_others: none");
        assert_eq!(by, []);
        // Those for which the function took too long.
        assert!(refused < 10, "{name}: {refused}");
    }
}

/// The UPFs that are free take what a busy one does not get, so nobody is turned away (TS 23.501 §6.3.3.3).
#[test]
fn others_take_the_sessions_of_a_busy_upf() {
    let upfs = "slices: [\"1\"], upfs: {busy: {servers: [internet]}, idle: {servers: [internet]}}";
    let yaml = CROWD
        .replacen("slices: [\"1\"]", upfs, 1)
        .replacen("amf: {time: 5ms}", "busy: {time: 30ms}", 1)
        .replacen("gnbs: [town]", "gnbs: [town], open_session_after: 1s", 1);
    let mut simulation = simulation(&yaml);
    let mut told = Told::default();
    let end = Time::from_nanos(60_000_000_000);
    simulation.sim.run_until(end, &mut told);
    assert_eq!(told.by, BTreeMap::from([(node(&simulation, "busy"), 99)]));
    assert_eq!(told.refused, 0);
    let phones = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone.data_sessions().count()),
        _ => None,
    });
    assert_eq!(phones.sum::<usize>(), 600);
}

/// If several are busy, each gets as much less as if it were alone. So none gets so much that the SMF takes it for dead.
#[test]
fn busy_upfs_that_share_their_phones_go_on() {
    let upfs = "slices: [\"1\"], upfs: {one: {servers: [internet]}, other: {servers: [internet]}}";
    for seed in 1..=3 {
        let yaml = CROWD
            .replacen("seed: 1", &format!("seed: {seed}"), 1)
            .replacen("slices: [\"1\"]", upfs, 1)
            .replacen(
                "amf: {time: 5ms}",
                "one: {time: 30ms}, other: {time: 30ms}",
                1,
            )
            .replacen("count: 600", "count: 400", 1)
            .replacen("gnbs: [town]", "gnbs: [town], open_session_after: 500ms", 1)
            .replacen("over: 4s", "over: 2s", 1);
        let mut simulation = simulation(&yaml);
        let mut lost = Lost::default();
        let end = Time::from_nanos(60_000_000_000);
        simulation.sim.run_until(end, &mut lost);
        assert_eq!(lost.upfs, 0, "with seed {seed}");
    }
}

/// A UPF that takes longer than the others falls behind, but does not get all new sessions for that. So it is not lost.
#[test]
fn a_slow_upf_next_to_fast_ones_gets_no_more_than_it_asks_for() {
    let servers = "{servers: [internet]}";
    let upfs =
        format!("slices: [\"1\"], upfs: {{one: {servers}, other: {servers}, slow: {servers}}}");
    for seed in 1..=3 {
        let yaml = CROWD
            .replacen("seed: 1", &format!("seed: {seed}"), 1)
            .replacen("slices: [\"1\"]", &upfs, 1)
            .replacen("amf: {time: 5ms}", "slow: {time: 25ms}", 1)
            .replacen("count: 600", "count: 900", 1)
            .replacen("gnbs: [town]", "gnbs: [town], open_session_after: 500ms", 1);
        let mut simulation = simulation(&yaml);
        let mut lost = Lost::default();
        let end = Time::from_nanos(60_000_000_000);
        simulation.sim.run_until(end, &mut lost);
        assert_eq!(lost.upfs, 0, "with seed {seed}");
        let slow = node(&simulation, "slow");
        let all = lost.opened.values().sum::<usize>();
        assert_eq!(all, 900);
        // Alone with 300 phones, it takes 60 to 90 of them.
        assert!(lost.opened[&slow] < 120, "{:?}", lost.opened);
    }
}

/// What a UPF asked for before it restarted holds no longer, so sessions wait for it instead of being refused.
#[test]
fn sessions_wait_for_a_busy_upf_that_restarted() {
    let yaml = CROWD
        .replacen("amf: {time: 5ms}", "upf: {time: 30ms}", 1)
        .replacen("count: 600", "count: 150", 1)
        .replacen("gnbs: [town]", "gnbs: [town], open_session_after: 500ms", 1)
        .replacen(
            "timeline: {",
            "timeline: {again: {at: 3s, who: upf, do: restart}, ",
            1,
        );
    let mut simulation = simulation(&yaml);
    let mut lost = Lost::default();
    let second = |second: u64| Time::from_nanos(second * 1_000_000_000);
    simulation.sim.run_until(second(5), &mut lost);
    assert_eq!(lost.upfs, 1);
    let mut told = Told::default();
    // The SMF asks it again after 5 seconds.
    simulation.sim.run_until(second(7), &mut told);
    assert_eq!(told.refused, 0);
    assert!(told.waits > 10, "{}", told.waits);
}

/// That holds too if only the UPF that restarted has room.
#[test]
fn sessions_wait_for_a_upf_that_restarted_while_the_other_is_busy() {
    let upfs = "slices: [\"1\"], upfs: {busy: {servers: [internet]}, other: {servers: [internet]}}";
    let again = "timeline: {again: {at: 3s, who: other, do: restart}, ";
    let yaml = CROWD
        .replacen("slices: [\"1\"]", upfs, 1)
        .replacen("amf: {time: 5ms}", "busy: {time: 30ms}", 1)
        .replacen("gnbs: [town]", "gnbs: [town], open_session_after: 500ms", 1)
        .replacen("timeline: {", again, 1);
    let mut simulation = simulation(&yaml);
    let mut told = Told::default();
    let end = Time::from_nanos(7_000_000_000);
    simulation.sim.run_until(end, &mut told);
    assert_eq!(told.refused, 0);
    assert!(told.waits > 10, "{}", told.waits);
}

/// How often the SMF took a UPF for dead, and how many sessions it gave to each.
#[derive(Default)]
struct Lost {
    upfs: usize,
    opened: BTreeMap<NodeId, usize>,
}

impl Observer<AnyNode> for Lost {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Reported(Event::Smf(said)) = &event.kind else {
            return;
        };
        match said {
            smf::Event::AssociationLost { .. } => self.upfs += 1,
            smf::Event::UpfChosen { upf, .. } => *self.opened.entry(*upf).or_default() += 1,
            _ => {}
        }
    }
}

/// With a tenth of the phones, an AMF turns away as large a share of them as with all.
#[test]
fn few_phones_do_not_fill_a_function_by_chance() {
    let registered = |scale: &str, count: usize, over: &str| {
        let yaml = CROWD
            .replacen("limits: {", &format!("limits: {{scale: {scale}, "), 1)
            .replacen("count: 600", &format!("count: {count}"), 1)
            .replacen("over: 4s", over, 1);
        let mut simulation = simulation(&yaml);
        let end = Time::from_nanos(200_000_000_000);
        simulation.sim.run_until(end, &mut ());
        let phones = simulation
            .sim
            .nodes()
            .filter(|(_, node)| matches!(node, AnyNode::Phone(phone) if phone.is_registered()));
        phones.count() * 100 / count
    };
    // It can serve about 14 phones in a second.
    for (over, expected) in [("over: 100s", 98..=100), ("over: 30s", 60..=80)] {
        for (scale, count) in [("100%", 1000), ("10%", 100)] {
            let percent = registered(scale, count, over);
            assert!(expected.contains(&percent), "{scale}, {over}: {percent}");
        }
    }
}

/// A UPF on the way to the data network is passed by too, if there is another way.
#[test]
fn sessions_go_around_a_busy_upf_on_the_way() {
    let upfs = "slices: [\"1\"], upfs: {busy: {servers: [], upfs: [far]}, \
                idle: {servers: [], upfs: [far]}, far: {gnbs: [], servers: [internet]}}";
    for (idle, refused) in [("idle: {time: 1ms}", false), ("idle: {time: 30ms}", true)] {
        let yaml = CROWD
            .replacen("slices: [\"1\"]", upfs, 1)
            .replacen(
                "amf: {time: 5ms}",
                &format!("busy: {{time: 30ms}}, {idle}"),
                1,
            )
            .replacen("gnbs: [town]", "gnbs: [town], open_session_after: 1s", 1);
        let mut simulation = simulation(&yaml);
        let mut told = Told::default();
        let end = Time::from_nanos(60_000_000_000);
        simulation.sim.run_until(end, &mut told);
        assert!(told.by.contains_key(&node(&simulation, "busy")), "{idle}");
        assert_eq!(told.refused > 0, refused, "{idle}: {}", told.refused);
    }
}
