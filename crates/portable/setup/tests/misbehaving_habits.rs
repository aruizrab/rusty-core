//! Phones that misbehave by themselves now and then, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::{OpenScenario, Scenario};
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

const SECOND: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq)]
enum Seen {
    Behaves(String),
    Misbehaves,
    Registered,
    Opened,
    Sent,
    WillOpenAgain,
}

/// What each phone did from when on.
#[derive(Default)]
struct Log {
    seen: BTreeMap<NodeId, Vec<(Duration, Seen)>>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Reported(Event::Phone(report)) = event.kind else {
            return;
        };
        let seen = match report {
            ue::Event::Behaves { behavior, .. } => Seen::Behaves(behavior.to_string()),
            ue::Event::Misbehaves(_) => Seen::Misbehaves,
            ue::Event::Registered { .. } => Seen::Registered,
            ue::Event::SessionOpened { .. } => Seen::Opened,
            ue::Event::BurstSent { .. } => Seen::Sent,
            ue::Event::WillOpenAgain { .. } => Seen::WillOpenAgain,
            _ => return,
        };
        let all = self.seen.entry(event.node).or_default();
        all.push((event.time.since(Time::ZERO), seen));
    }
}

/// Runs a network with these keys until the end. Nothing may count as wrong then.
fn run(rest: &str) -> (Simulation, Log) {
    let yaml = format!(
        r#"
format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"]}}
gnbs:
  town: {{id: 000001/24, tracking_area: "000001"}}
phones: {{}}
capture: {{interfaces: []}}
{rest}"#
    );
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
    assert_eq!(simulation.wrong_steps(), [""; 0], "{yaml}");
    (simulation, log)
}

/// An attack begins and ends with its turn. Then the phone registers, opens its session and goes on with
/// what it did, whatever it did to the core before.
#[test]
fn a_phone_goes_back_to_work_after_each_attack() {
    for way in ["replay", "flood", "malformed", "wrong_keys", "take_over"] {
        let (simulation, log) = run(&format!(
            r#"
starts_at: "10:00"
groups:
  cameras:
    count: 10
    first_supi: imsi-999700000001001
    gnbs: [town]
    open_session_after: 1s
    behaviors:
      work: {{lasts: 1min, traffic: {{app: {{every: 5s, first: 1s, uplink: {{packets: 1, octets: 90}}}}}}}}
      attack: {{lasts: 20s, misbehave: {{do: {way}, every: 300ms}}}}
    habits:
      infected: {{from: "10:00", spend: {{work: "60%", attack: "40%"}}}}
      healed: {{from: "10:20", spend: {{work: "100%"}}}}
timeline:
  start: {{at: 0s, who: cameras, do: register, over: 1s}}
stop: {{at: 21min}}
"#
        ));
        assert_eq!(log.seen.len(), 10);
        let mut attacks = 0;
        for (phone, seen) in &log.seen {
            let mut is_attacking = false;
            let mut before: Option<&(Duration, Seen)> = None;
            for event in seen {
                match &event.1 {
                    Seen::Behaves(behavior) => is_attacking = behavior == "attack",
                    Seen::Misbehaves => {
                        attacks += 1;
                        // It says that first, at the same time.
                        let begins = (event.0, Seen::Behaves("attack".to_owned()));
                        assert_eq!(before, Some(&begins), "{way}");
                    }
                    // It asks for its session as soon as the attack is over, so it has no other plan.
                    Seen::Sent | Seen::WillOpenAgain => {
                        assert!(!is_attacking, "{way} {event:?}");
                    }
                    Seen::Registered | Seen::Opened => {}
                }
                before = Some(event);
            }
            let last = seen
                .iter()
                .rfind(|(_, seen)| matches!(seen, Seen::Behaves(_)));
            let (at, behavior) = last.unwrap();
            assert_eq!(*behavior, Seen::Behaves("work".to_owned()), "{way}");
            assert!(at.abs_diff(SECOND * 1200) <= SECOND, "{way} {at:?}");
            let sent = seen
                .iter()
                .filter(|(at, seen)| *at > SECOND * 1200 && *seen == Seen::Sent);
            assert_eq!(sent.count(), 12, "{way}");
            let Some(AnyNode::Phone(phone)) = simulation.sim.node(*phone) else {
                panic!("not a phone");
            };
            assert!(simulation.is_registered(phone), "{way}");
            assert_eq!(phone.data_sessions().count(), 1, "{way}");
        }
        assert!(attacks > 60, "{way} {attacks}");
    }
}

/// What a step says counts. The habit shows whenever the timeline wants the phone in the network.
#[test]
fn a_step_wins_over_an_attack() {
    let (_, log) = run(r"
groups:
  bots:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [town]
    behaviors: {attack: {misbehave: {do: flood, every: 1s}}}
timeline:
  start: {at: 1s, who: bots, do: register}
  quiet: {at: 10s, who: bots, do: change_traffic, traffic: none, for: 10s}
  leave: {at: 30s, who: bots, do: deregister}
  return: {at: 40s, who: bots, do: register}
  other: {at: 50s, who: bots, do: malformed, every: 1s, times: 3}
  again: {at: 60s, who: bots, do: register}
  gone: {at: 70s, who: bots, do: vanish, for: 10s}
stop: {at: 90s}
");
    let seen = log.seen.into_values().next().unwrap();
    let times = |wanted: &Seen| {
        let all = seen.iter().filter(|(_, seen)| seen == wanted);
        all.map(|(at, _)| at.as_secs()).collect::<Vec<_>>()
    };
    assert_eq!(times(&Seen::Registered), [1, 10, 40, 60, 80]);
    let attack = Seen::Behaves("attack".to_owned());
    assert_eq!(times(&attack), [1, 20, 40, 60, 80]);
    assert_eq!(times(&Seen::Misbehaves), [1, 20, 40, 50, 60, 80]);
}

/// Nobody expects honest behavior of phones that come into a live run with such habits.
#[test]
fn bots_can_be_added() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs: {town: {id: 000001/24, tracking_area: "000001"}}
phones: {}
capture: {interfaces: []}
timeline: {}
stop: {at: 5min}
"#;
    let bots = r"
groups:
  bots:
    count: 5
    first_supi: imsi-999700000001001
    gnbs: [town]
    open_session_after: 1s
    behaviors:
      work: {lasts: 20s, traffic: {app: {every: 1s, downlink: {packets: 3, octets: 90}}}}
      attack: {lasts: 20s, misbehave: {do: flood, every: 1s}}
    habits: {always: {spend: {work: 50%, attack: 50%}}}
timeline: {start: {at: 10s, who: bots, do: register}}";
    let mut simulation = Simulation::new(&Scenario::parse(yaml).unwrap()).unwrap();
    let mut log = Log::default();
    let now = SECOND * 10;
    simulation.sim.run_until(Time::ZERO.after(now), &mut log);
    let open = OpenScenario::parse(yaml).unwrap();
    let added = open.add(bots, now).unwrap();
    simulation.change(&added, &mut log).unwrap();
    // In the middle of things, when some of them attack.
    for end in [60, 100, 200, 300] {
        simulation
            .sim
            .run_until(Time::ZERO.after(SECOND * end), &mut log);
        assert_eq!(simulation.outcome().1, [""; 0], "{end}");
    }
    let attacks = log.seen.values().flatten();
    let attacks = attacks.filter(|(_, seen)| *seen == Seen::Misbehaves);
    assert!(attacks.count() > 20);
}

/// Whoever hears in an attack that the network removes it stays away, like a phone at work.
#[test]
fn a_removed_phone_stays_away() {
    for way in ["malformed", "wrong_keys", "take_over"] {
        let (_, log) = run(&format!(
            r#"
starts_at: "10:00"
groups:
  bots:
    count: 3
    first_supi: imsi-999700000001001
    gnbs: [town]
    behaviors: {{attack: {{misbehave: {{do: {way}, every: 7s}}}}, rest: {{}}}}
    habits: {{first: {{from: "10:00", spend: {{attack: "100%"}}}}, then: {{from: "10:01", spend: {{rest: "100%"}}}}}}
timeline:
  start: {{at: 1s, who: bots, do: register}}
  removed: {{at: 20s, who: [bots-1, bots-2], do: network_deregister}}
  back: {{at: 90s, who: bots-2, do: register}}
stop: {{at: 2min}}
"#
        ));
        let registers = log.seen.values().map(|seen| {
            let late = seen.iter().filter(|(at, _)| *at > SECOND * 20);
            let late = late.filter(|(_, seen)| *seen == Seen::Registered);
            late.map(|(at, _)| at.as_secs()).collect::<Vec<_>>()
        });
        assert_eq!(
            registers.collect::<Vec<_>>(),
            [vec![], vec![90], vec![60]],
            "{way}"
        );
    }
}
