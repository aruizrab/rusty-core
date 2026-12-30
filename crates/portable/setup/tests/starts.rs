//! When the steps of a scenario begin, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_node::{EventId, EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use serde_json::{Value, json};

/// One phone, and three alike.
const NETWORK: &str = r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1", "2"]
  nssf: {}
  pcf: {}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
phones:
  phone-1: {supi: imsi-999700000000001, gnb: gnb-1}
groups:
  trio: {count: 3, first_supi: imsi-999700000000101, gnbs: [gnb-1]}
capture: {interfaces: [n2]}
stop: {at: 10s}
timeline:
"#;

/// What was said about steps, and everything that was sent or reported.
#[derive(Default)]
struct Log {
    /// The time in milliseconds, what was said, about which step, and what else is known.
    steps: Vec<(f64, String, String, Value)>,
    events: Vec<(EventId, Time, String)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let milliseconds = event.time.since(Time::ZERO).as_secs_f64() * 1000.0;
        match &event.kind {
            EventKind::Reported(Event::Step(said)) => {
                let Value::Object(said) = serde_json::to_value(said).unwrap() else {
                    panic!("{said:?}");
                };
                let (word, mut more) = said.into_iter().next().unwrap();
                let fields = more.as_object_mut().unwrap();
                fields.remove("fault");
                let Some(Value::String(step)) = fields.remove("step") else {
                    panic!("{more}");
                };
                self.steps.push((milliseconds, word, step, more));
            }
            EventKind::Reported(report) => {
                let name = report.name().unwrap_or_default().to_owned();
                self.events.push((event.id, event.time, name));
            }
            EventKind::Sent { message, .. } => {
                let message = message.without_keys();
                let name = format!(
                    "{} {}",
                    message.interface(),
                    message.name().unwrap_or_default()
                );
                self.events.push((event.id, event.time, name));
            }
            EventKind::Fault { effect, .. } => {
                let name = format!("fault {effect:?} at {:?}", event.node);
                self.events.push((event.id, event.time, name));
            }
            _ => {}
        }
    }
}

impl Log {
    /// When this was said first about a step, and what else is known.
    fn said(&self, word: &str, step: &str) -> (f64, &Value) {
        let mut said = self.steps.iter();
        let said = said.find(|(_, said, about, _)| said == word && about == step);
        let (at, _, _, more) = said.unwrap_or_else(|| panic!("no {word} of {step}: {self:#?}"));
        (*at, more)
    }

    fn began(&self, step: &str) -> f64 {
        self.said("Began", step).0
    }

    /// The time and the number of every event with this name.
    fn all(&self, name: &str) -> Vec<(f64, u64)> {
        let events = self.events.iter().filter(|(.., other)| other == name);
        events
            .map(|(id, at, _)| (at.since(Time::ZERO).as_secs_f64() * 1000.0, id.as_u64()))
            .collect()
    }
}

impl std::fmt::Debug for Log {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.steps.fmt(f)
    }
}

fn simulation(timeline: &str) -> Simulation {
    simulation_of(&format!("{NETWORK}{timeline}"))
}

fn simulation_of(yaml: &str) -> Simulation {
    Simulation::new(&Scenario::parse(yaml).unwrap()).unwrap()
}

fn run(timeline: &str) -> Log {
    run_all(simulation(timeline))
}

fn run_all(mut simulation: Simulation) -> Log {
    let mut log = Log::default();
    simulation
        .sim
        .run_until(Time::ZERO.after(simulation_end()), &mut log);
    log
}

const fn simulation_end() -> std::time::Duration {
    std::time::Duration::from_secs(10)
}

#[test]
fn a_step_counts_from_another_one() {
    let log = run("
  all: {at: 1s, who: trio, do: register, gap: 1s}
  before-all: {with: all, wait: 250ms, who: phone-1, do: register}
  crash: {after: all, wait: 500ms, who: ausf, do: restart}
  noise: {with: crash, for: 2s, who: {interface: n4}, do: drop}
  later: {after: noise, who: udm, do: restart}
");
    assert_eq!(log.began("all"), 1000.0);
    assert_eq!(log.began("before-all"), 1250.0);
    assert_eq!(log.began("crash"), 3500.0);
    assert_eq!(log.began("noise"), 3500.0);
    assert_eq!(log.began("later"), 5500.0);
    assert_eq!(log.said("Undone", "noise").0, 5500.0);
}

/// `a` would come first by its name.
#[test]
fn at_the_same_moment_a_step_comes_after_the_one_that_it_names() {
    let log = run("
  a: {after: c, who: phone-1, do: register}
  b: {at: 1s, who: ausf, do: restart}
  c: {with: d, who: udm, do: restart}
  d: {at: 1s, who: smf, do: restart}
");
    let order = log.steps.iter().map(|(_, _, step, _)| step.as_str());
    assert_eq!(order.collect::<Vec<_>>(), ["b", "d", "c", "a"]);
}

#[test]
fn a_step_begins_when_something_happens() {
    let log = run("
  all: {at: 1s, who: trio, do: register, gap: 1s}
  first: {when: {kind: sent, node: gnb-1, peer: amf, name: InitialUeMessage}, who: smf, do: restart}
  second: {when: {kind: reported, node: trio, name: Registered, nth: 2}, wait: 300ms, who: ausf, do: restart}
  third: {at: 2500ms, when: {kind: reported, node: amf, name: Registered}, who: udm, do: restart}
");
    let sent = log.all("n2 InitialUeMessage")[0];
    let (at, more) = log.said("Began", "first");
    assert_eq!((at, &more["event"]), (sent.0, &json!(sent.1)));

    // Phones and the AMF both say so.
    let (at, more) = log.said("Began", "second");
    let event = more["event"].as_u64().unwrap();
    let registered = log.all("Registered");
    let (seen, _) = registered.iter().find(|(_, id)| *id == event).unwrap();
    assert!((at - seen - 300.0).abs() < 1e-6);
    assert!((2000.0..2500.0).contains(seen));

    let (at, _) = log.said("Began", "third");
    assert!((3000.0..3500.0).contains(&at), "{at}");
}

/// The registration starts at the very moment from which the step looks.
#[test]
fn a_step_sees_everything_from_the_moment_on() {
    for steps in [
        "watch: {with: go, when: {kind: sent, node: phone-1, name: RegistrationRequest}, within: 1s, who: smf, do: restart}",
        "a: {at: 1s, when: {kind: sent, node: phone-1, name: RegistrationRequest}, within: 1s, who: smf, do: restart}",
        "watch: {with: go, when: {kind: sent, node: timeline, peer: phone-1}, within: 1s, who: smf, do: restart}",
    ] {
        let name = steps.split_once(':').unwrap().0;
        let log = run(&format!(
            "\n  go: {{at: 1s, who: phone-1, do: register}}\n  {steps}\n"
        ));
        assert_eq!(log.began(name), 1000.0, "{steps}");
    }
}

#[test]
fn a_step_that_waits_in_vain_says_so() {
    let log = run("
  go: {at: 1s, who: phone-1, do: register}
  crash: {after: go, when: {kind: reported, node: phone-1, name: Registered, nth: 2}, within: 2s, who: amf, do: restart}
  back: {after: crash, who: phone-1, do: register}
  way-back: {at: 5s, when: {kind: reported, node: phone-1, name: Deregistered}, optional: true, who: smf, do: restart}
  way-back-2: {with: way-back, who: ausf, do: restart}
  late: {when: {kind: reported, node: phone-1, name: Registered}, wait: 9900ms, who: udm, do: restart}
");
    let (at, more) = log.said("NeverBegan", "crash");
    assert_eq!(at, 3000.0);
    assert_eq!(
        *more,
        json!({ "optional": false, "missing": { "event": {
            "kind": "reported", "node": "phone-1", "name": "Registered", "nth": 2, "seen": 1 } } })
    );
    let (at, more) = log.said("NeverBegan", "back");
    assert_eq!(at, 3000.0);
    assert_eq!(
        *more,
        json!({ "optional": false, "missing": { "step": "crash" } })
    );
    let (at, more) = log.said("NeverBegan", "way-back");
    assert_eq!((at, &more["optional"]), (10_000.0, &json!(true)));
    assert_eq!(more["missing"]["event"]["seen"], 0);
    assert_eq!(
        *log.said("NeverBegan", "way-back-2").1,
        json!({ "optional": true, "missing": { "step": "way-back" } })
    );
    assert_eq!(
        *log.said("NeverBegan", "late").1,
        json!({ "optional": false, "missing": "time" })
    );
    let began = log.steps.iter().filter(|(_, word, ..)| word == "Began");
    assert_eq!(began.count(), 1);
}

/// The event has to come before the time has passed, and not at that moment.
#[test]
fn what_comes_too_late_does_not_count() {
    let with = |within: &str| {
        run(&format!(
            "
  crash: {{when: {{kind: sent, node: timeline, peer: phone-1}}, within: {within}, who: smf, do: restart}}
  go: {{at: 1s, who: phone-1, do: register}}
"
        ))
    };
    assert_eq!(with("1001ms").began("crash"), 1000.0);
    assert_eq!(with("1s").said("NeverBegan", "crash").0, 1000.0);
}

#[test]
fn the_seed_draws_times() {
    const TIMELINE: &str = "
  go: {at: {from: 1s, to: 2s}, who: phone-1, do: register}
  crash: {with: go, wait: {from: 1s, to: 2s}, for: {from: 1s, to: 2s}, who: {interface: n4}, do: drop}
";
    let times = |yaml: &str| {
        let scenario = Scenario::parse(yaml).unwrap();
        let mut log = Log::default();
        let mut simulation = Simulation::new(&scenario).unwrap();
        simulation
            .sim
            .run_until(Time::ZERO.after(simulation_end()), &mut log);
        let go = log.began("go");
        let (crash, drawn) = log.said("Began", "crash");
        let wait = drawn["wait_ns"].as_f64().unwrap() / 1e6;
        let lasts = drawn["for_ns"].as_f64().unwrap() / 1e6;
        let end = log.said("Undone", "crash").0;
        assert!((crash - go - wait).abs() < 1e-3);
        assert!((end - crash - lasts).abs() < 1e-3);
        [go, wait, lasts]
    };
    let yaml = format!("{NETWORK}{TIMELINE}");
    let [go, wait, lasts] = times(&yaml);
    for time in [go, wait, lasts] {
        assert!((1000.0..2000.0).contains(&time), "{time}");
    }
    assert_ne!([go, wait], [wait, lasts]);
    assert_eq!(times(&yaml), [go, wait, lasts]);
    assert_ne!(
        times(&yaml.replace("seed: 1", "seed: 2")),
        [go, wait, lasts]
    );
    // Another step changes nothing.
    let more = format!("{yaml}  a: {{at: 1s, who: smf, do: restart}}\n");
    assert_eq!(times(&more), [go, wait, lasts]);
}

#[test]
fn each_phone_can_go_on_by_itself() {
    let log = run("
  all: {at: 1s, who: trio, do: register, gap: 1s}
  open: {each_after: all, wait: 200ms, who: trio, do: open_session}
");
    assert_eq!(log.began("open"), 1200.0);
    let told = log.all("command OpenSession");
    let times: Vec<_> = told.into_iter().map(|(at, _)| at).collect();
    assert_eq!(times, [1200.0, 2200.0, 3200.0]);
}

/// A saved run goes on in the same way, also while steps wait.
#[test]
fn what_waits_is_saved_with_the_run() {
    const TIMELINE: &str = "
  go: {at: 1s, who: trio, do: register, gap: 1s}
  crash: {when: {kind: reported, node: trio, name: Registered, nth: 3}, wait: 1s, who: amf, do: restart}
  never: {after: crash, when: {kind: reported, node: gnb-1, name: AmfLost, nth: 9}, within: 1s, who: smf, do: restart}
";
    let whole = run(TIMELINE);
    for stop in [0, 1500, 3500, 4500] {
        let mut log = Log::default();
        let mut simulation = simulation(TIMELINE);
        let stop = Time::ZERO.after(std::time::Duration::from_millis(stop));
        simulation.sim.run_until(stop, &mut log);
        let saved = serde_json::to_vec(simulation.sim.hook()).unwrap();
        *simulation.sim.hook_mut() = serde_json::from_slice(&saved).unwrap();
        simulation
            .sim
            .run_until(Time::ZERO.after(simulation_end()), &mut log);
        assert_eq!(log.steps, whole.steps);
        assert_eq!(log.events, whole.events);
    }
}

/// The names of what the NSSF or PCF reported about its settings, and when.
fn settings(log: &Log) -> Vec<(f64, &str)> {
    let names = [
        "SliceWithdrawn",
        "SliceRestored",
        "PolicyChanged",
        "PolicyReverted",
    ];
    let events = log.events.iter();
    let events = events.filter(|(.., name)| names.contains(&name.as_str()));
    let events =
        events.map(|(_, at, name)| (at.since(Time::ZERO).as_secs_f64().floor(), name.as_str()));
    events.collect()
}

#[test]
fn the_newest_change_counts() {
    let log = run(r#"
  a: {at: 1s, for: 3s, who: nssf, do: withdraw_slice, slice: "2"}
  b: {at: 2s, for: 4s, who: nssf, do: withdraw_slice, slice: "2"}
"#);
    let expected = [
        (1.0, "SliceWithdrawn"),
        (2.0, "SliceWithdrawn"),
        (6.0, "SliceRestored"),
    ];
    assert_eq!(settings(&log), expected);
    // Nothing went back when the first one was over.
    let undone = log.steps.iter().filter(|(_, word, ..)| word == "Undone");
    assert_eq!(undone.count(), 1);

    let log = run(r#"
  long: {at: 1s, for: 5s, who: pcf, do: change_policy, slice: "1", session_rate: {uplink: 1Mbps}}
  short: {at: 2s, for: 1s, who: pcf, do: change_policy, slice: "1", session_rate: {uplink: 2Mbps}}
"#);
    let expected = [
        (1.0, "PolicyChanged"),
        (2.0, "PolicyChanged"),
        (3.0, "PolicyChanged"),
        (6.0, "PolicyReverted"),
    ];
    assert_eq!(settings(&log), expected);
}

/// A step that reacts at the moment of its event finds nodes that have done something since then.
/// That must not make a right run look wrong.
#[test]
fn reactions_at_the_same_moment_are_no_mistake() {
    const REGISTERED: &str = "when: {kind: reported, node: trio-1, name: Registered}";
    const OPENED: &str = "when: {kind: reported, node: trio-1, name: SessionOpened}";
    let open = format!("open: {{{REGISTERED}, who: trio-1, do: open_session}}");
    // What reacts, and whether it is certain what should become of the phone, and of its pings.
    for (steps, is_certain, is_counted) in [
        (open.clone(), true, true),
        (
            format!("off: {{{REGISTERED}, who: trio-1, do: network_deregister}}"),
            false,
            false,
        ),
        (
            format!("{open}\n  ping: {{{OPENED}, who: trio-1, do: ping}}"),
            true,
            false,
        ),
        (
            format!("{open}\n  close: {{{OPENED}, who: trio-1, do: close_session}}"),
            false,
            false,
        ),
        (
            format!(
                "open: {{at: 2s, who: trio-1, do: open_session}}\n  close: {{{OPENED}, who: trio-1, do: close_session}}"
            ),
            false,
            false,
        ),
        (
            format!("{open}\n  shut: {{after: open, who: trio-1, do: close_session}}"),
            false,
            false,
        ),
        // The phone registers again while the network still removes it.
        (
            format!(
                "off: {{{REGISTERED}, who: trio-1, do: network_deregister}}
  on: {{when: {{kind: sent, node: amf, nth: 5}}, at: 999ms, who: trio-1, do: register}}"
            ),
            false,
            false,
        ),
        // A moment later, everything is certain.
        (
            format!("off: {{{REGISTERED}, wait: 1ms, who: trio-1, do: network_deregister}}"),
            true,
            true,
        ),
        (
            format!("{open}\n  ping: {{{OPENED}, wait: 1ms, who: trio-1, do: ping}}"),
            true,
            true,
        ),
    ] {
        let mut simulation = simulation(&format!(
            "\n  go: {{at: 1s, who: trio, do: register}}\n  {steps}\n"
        ));
        let end = Time::ZERO.after(simulation_end());
        simulation.sim.run_until(end, &mut Log::default());
        let id = simulation.names.iter().find(|(_, name)| *name == "trio-1");
        let id = *id.unwrap().0;
        let expected = simulation.expected();
        assert_eq!(!expected.unpredictable.contains(&id), is_certain, "{steps}");
        assert_eq!(
            !expected.uncounted_pings.contains(&id),
            is_counted,
            "{steps}"
        );
        let Some(AnyNode::Phone(phone)) = simulation.sim.node(id) else {
            panic!("{id:?} is no phone");
        };
        if is_certain {
            let is_registered = expected.registered.contains(&id);
            assert_eq!(phone.is_registered(), is_registered, "{steps}");
            let sessions = expected.sessions.iter().filter(|(phone, _)| *phone == id);
            assert_eq!(phone.data_sessions().count(), sessions.count(), "{steps}");
        }
        if is_counted {
            let answers = expected.answered_pings.get(&id).copied();
            assert_eq!(phone.answered_pings(), answers.unwrap_or(0), "{steps}");
        }
    }
}

#[test]
fn a_step_that_the_run_cuts_short_says_so() {
    let late = "\n  go: {at: 9s, who: phone-1, do: register}
  late: {when: {kind: reported, node: phone-1, name: Registered}";
    for (step, left) in [
        ("who: trio, do: register", None),
        // At 9, 9.9 and 10.8 s.
        ("who: trio, do: register, gap: 900ms", Some((1, false))),
        (
            "who: trio, do: register, gap: 900ms, optional: true",
            Some((1, true)),
        ),
        // At 9, 9.4, 9.8, 10.2 and 10.6 s.
        (
            "who: smf, do: restart, every: 400ms, times: 5",
            Some((2, false)),
        ),
        ("who: smf, do: restart, every: 400ms", None),
        (
            "who: {interface: n4}, do: delay, by: 1ms, for: 1ms, every: 400ms, times: 5",
            Some((2, false)),
        ),
        // The last ones never have a turn.
        (
            "who: trio, do: register, stages: [{count: 1}, {count: 3, wait: 1s}]",
            Some((2, false)),
        ),
    ] {
        let log = run(&format!("{late}, {step}}}\n"));
        let said = log.steps.iter().find(|(_, word, ..)| word == "CutShort");
        let found = said.map(|(at, _, _, more)| (*at, more.clone()));
        let expected =
            left.map(|(left, optional)| (10_000.0, json!({ "optional": optional, "left": left })));
        assert_eq!(found, expected, "{step}");
    }
}

/// The phones send something at the moment of the restart, which must not come into the middle of it.
#[test]
fn a_restart_is_one_piece_however_it_begins() {
    let network = NETWORK.replace(
        "gnbs: [gnb-1]}",
        "gnbs: [gnb-1], open_session_after: 1s, \
         traffic: {every: 1s, timing: steady, uplink: {packets: 1, octets: 100}}}",
    );
    let run = |steps: &str| {
        let join = "  all: {at: 1s, who: trio, do: register}\n";
        let log = run_all(simulation_of(&format!("{network}{join}{steps}")));
        assert_eq!(log.began("crash"), 5000.0);
        let events = log.events.into_iter().map(|(_, at, name)| (at, name));
        events.collect::<Vec<_>>()
    };
    let expected = run("  crash: {at: 5s, who: amf, do: restart}");
    let sent = expected.iter().filter(|(at, name)| {
        *at == Time::ZERO.after(std::time::Duration::from_secs(5)) && name.starts_with("radio")
    });
    assert!(sent.count() > 0, "nothing else happens then");
    for steps in [
        "  crash: {after: all, wait: 4s, who: amf, do: restart}",
        "  crash: {at: 5s, who: amf, do: restart}
  never: {when: {kind: reported, node: phone-1, name: Registered}, within: 1ms, optional: true, \
         who: phone-1, do: ping}",
    ] {
        assert!(run(steps) == expected, "{steps}");
    }
}

/// Only the plan counts for the steps behind it, as `validate` checks it.
#[test]
fn a_step_for_each_one_begins_and_ends_as_the_file_says() {
    let log = run("
  all: {at: 1s, who: trio, do: register, over: 4s}
  each: {each_after: all, wait: 500ms, do: open_session, over: 1s}
  beside: {with: each, who: phone-1, do: register}
  behind: {after: each, who: phone-1, do: open_session}
  last: {each_after: each, wait: 1s, do: ping}
  end: {after: last, who: phone-1, do: deregister}
");
    assert_eq!(log.began("each"), 1500.0);
    assert_eq!(log.began("beside"), 1500.0);
    assert_eq!(log.began("behind"), 6500.0);
    assert_eq!(log.began("last"), 2500.0);
    assert_eq!(log.began("end"), 7500.0);
}

#[test]
fn a_step_says_which_one_it_follows() {
    let log = run("
  all: {at: 1s, who: trio, do: register}
  after: {after: all, who: phone-1, do: register}
  each: {each_after: all, do: open_session}
  seen: {with: all, when: {kind: reported, name: Registered}, who: udm, do: restart}
");
    assert_eq!(log.said("Began", "all").1.get("follows"), None);
    for step in ["after", "each", "seen"] {
        assert_eq!(log.said("Began", step).1["follows"], "all");
    }
    assert!(log.said("Began", "seen").1["event"].is_u64());
}
