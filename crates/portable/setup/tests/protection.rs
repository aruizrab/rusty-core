//! Whether the radio protects the packets of phones (TS 33.501 §6.6.1), through the whole core. The
//! simulated radio only signals it.

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_codec::{
    ngap::{Cause, CauseRadioNetwork},
    session::{Protected, Protection, TrafficProtection},
};
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_smf as smf;
use rusty_core_types::{PduSessionId, Supi};
use rusty_core_ue as ue;
use serde_json::{Value, json};

/// The phone goes from west to east at about 25 s.
const EXAMPLE: &str = r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1"]
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 500, y: 0}}
phones: {}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [west, east]
    open_session_after: 1s
    points: [{x: 0, y: 30}, {x: 700, y: 30}]
    mobility: {model: path, speed: 50km/h}
timeline:
  start: {at: 1s, who: bus, do: register}
  ping: {at: 45s, who: bus, do: ping, optional: true}
capture: {interfaces: []}
stop: {at: 50s}
"#;

const ALL: Protected = Protected {
    integrity: true,
    ciphering: true,
};
const WITHOUT_INTEGRITY: Protected = Protected {
    integrity: false,
    ciphering: true,
};
const STRICT: TrafficProtection = TrafficProtection {
    integrity: Protection::Required,
    ciphering: Protection::Required,
};
const WEAK: TrafficProtection = TrafficProtection {
    integrity: Protection::NotNeeded,
    ciphering: Protection::NotNeeded,
};

/// What happened to the only session, in order, with the names of the gNBs.
#[derive(Debug, PartialEq, Eq)]
enum Did {
    SetUp(String, Option<TrafficProtection>, Option<Protected>),
    NotSetUp(String, Cause),
    Changed(String, TrafficProtection, Option<Protected>),
    /// What the SMF said about it.
    Smf(smf::Event),
    Closed,
    PingAnswered,
}

struct Log<'a> {
    names: &'a BTreeMap<NodeId, String>,
    done: Vec<Did>,
}

impl Observer<AnyNode> for Log<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let name = self.names[&event.node].clone();
        let EventKind::Reported(event) = event.kind else {
            return;
        };
        self.done.push(match event {
            Event::Gnb(gnb::Event::SessionSetUp {
                wanted, protected, ..
            }) => Did::SetUp(name, *wanted, *protected),
            Event::Gnb(gnb::Event::SessionNotSetUp { cause, .. }) => Did::NotSetUp(name, *cause),
            Event::Gnb(gnb::Event::ProtectionChanged {
                wanted, protected, ..
            }) => Did::Changed(name, *wanted, *protected),
            Event::Smf(
                event @ (smf::Event::CannotProtect { .. }
                | smf::Event::LessProtected { .. }
                | smf::Event::WrongProtection { .. }),
            ) => Did::Smf(event.clone()),
            Event::Phone(ue::Event::SessionClosed { .. }) => Did::Closed,
            Event::Phone(ue::Event::PingAnswered { .. }) => Did::PingAnswered,
            _ => return,
        });
    }
}

fn at(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

/// Runs to the end. After ten seconds, when the phone has its session in the west, somebody changes
/// the state.
fn run(yaml: &str, change: impl FnOnce(&mut Value)) -> Vec<Did> {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let names = simulation.names.clone();
    let mut log = Log {
        names: &names,
        done: Vec::new(),
    };
    simulation.sim.run_until(at(10), &mut log);
    let mut saved = serde_json::to_value(&simulation.sim).expect("the state can be saved");
    change(&mut saved);
    simulation.sim = serde_json::from_value(saved).expect("the state can be loaded");
    simulation.sim.run_until(at(50), &mut log);
    for (_, node) in simulation.sim.nodes() {
        if let AnyNode::Phone(phone) = node {
            assert!(phone.is_registered());
        }
    }
    log.done
}

/// Without and with the connection between the gNBs.
fn both_ways(yaml: &str) -> [String; 2] {
    let without = yaml.replace("position:", "xn: [], position:");
    [yaml.to_owned(), without]
}

fn east_cannot(what: &str) -> String {
    EXAMPLE.replace(
        "{id: 000002/24,",
        &format!("{{id: 000002/24, cannot_protect: [{what}],"),
    )
}

fn set_up(gnb: &str, wanted: TrafficProtection, protected: Protected) -> Did {
    Did::SetUp(gnb.to_owned(), Some(wanted), Some(protected))
}

fn smf_says(event: impl FnOnce(Supi, PduSessionId) -> smf::Event) -> Did {
    let supi = "imsi-999700000001001".parse().expect("a valid identity");
    let session = PduSessionId::new(1).expect("a valid number");
    Did::Smf(event(supi, session))
}

#[test]
fn a_phone_is_protected_wherever_it_goes() {
    for yaml in both_ways(EXAMPLE) {
        let expected = [
            set_up("west", STRICT, ALL),
            set_up("east", STRICT, ALL),
            Did::PingAnswered,
        ];
        assert_eq!(run(&yaml, |_| {}), expected);
    }
}

/// The phone keeps the session where it is, because the only other gNB does not take it.
#[test]
fn a_gnb_that_cannot_protect_a_phone_does_not_get_it() {
    for yaml in both_ways(&east_cannot("integrity")) {
        let expected = [set_up("west", STRICT, ALL), Did::PingAnswered];
        assert_eq!(run(&yaml, |_| {}), expected);
    }
}

#[test]
fn a_gnb_that_cannot_protect_a_new_session_refuses_it() {
    let yaml = EXAMPLE.replace("position:", "cannot_protect: [ciphering], position:");
    let done = run(&yaml, |_| {});
    let cause = CauseRadioNetwork::UpConfidentialityProtectionNotPossible;
    let expected = [
        Did::NotSetUp("west".to_owned(), Cause::RadioNetwork(cause)),
        smf_says(|supi, session| smf::Event::CannotProtect { supi, session }),
    ];
    // The phone asks again later, with the same result.
    let (attempts, rest) = done.as_chunks::<2>();
    assert!(attempts.len() > 1 && rest.is_empty(), "{done:?}");
    for attempt in attempts {
        assert_eq!(*attempt, expected);
    }
}

#[test]
fn a_weaker_policy_lets_a_phone_go_anywhere() {
    let policy = "slices: [\"1\"]\n  security: {user_traffic: {integrity: preferred}}";
    let wanted = TrafficProtection {
        integrity: Protection::Preferred,
        ciphering: Protection::Required,
    };
    let yaml = east_cannot("integrity").replace("slices: [\"1\"]", policy);
    for yaml in both_ways(&yaml) {
        let done = run(&yaml, |_| {});
        let expected = [
            set_up("west", wanted, ALL),
            smf_says(|supi, session| smf::Event::LessProtected {
                supi,
                session,
                protected: WITHOUT_INTEGRITY,
            }),
            set_up("east", wanted, WITHOUT_INTEGRITY),
            Did::PingAnswered,
        ];
        // Over Xn, the SMF only hears of it once the phone is there.
        let mut done = done;
        if matches!(done[1], Did::SetUp(..)) {
            done.swap(1, 2);
        }
        assert_eq!(done, expected);
    }
}

/// Changes what every gNB believes that the SMF wants. Returns how many sessions that are.
fn weaken(state: &mut Value) -> usize {
    match state {
        Value::Object(fields) => {
            let mut changed = 0;
            for (name, value) in fields {
                let is_policy = name == "security" && value.get(0).is_some();
                changed += if is_policy {
                    value[0]["wanted"] = json!(WEAK);
                    value[1] = json!(Protected {
                        integrity: false,
                        ciphering: false,
                    });
                    1
                } else {
                    weaken(value)
                };
            }
            changed
        }
        Value::Array(items) => items.iter_mut().map(weaken).sum(),
        _ => 0,
    }
}

/// TS 33.501 §6.6.1. An attacker in one gNB cannot have the next one do without protection. If the
/// phone goes through the core, the SMF tells the new gNB itself.
#[test]
fn the_smf_corrects_a_gnb_that_somebody_took_over() {
    let weaken_one = |state: &mut Value| assert_eq!(weaken(state), 1);
    let wrong = || {
        smf_says(|supi, session| smf::Event::WrongProtection {
            supi,
            session,
            told: Some(WEAK),
        })
    };
    let none = Protected {
        integrity: false,
        ciphering: false,
    };
    let [over_xn, over_n2] = both_ways(EXAMPLE);
    let expected = [
        set_up("west", STRICT, ALL),
        set_up("east", WEAK, none),
        wrong(),
        Did::Changed("east".to_owned(), STRICT, Some(ALL)),
        Did::PingAnswered,
    ];
    assert_eq!(run(&over_xn, weaken_one), expected);
    let expected = [
        set_up("west", STRICT, ALL),
        set_up("east", STRICT, ALL),
        Did::PingAnswered,
    ];
    assert_eq!(run(&over_n2, weaken_one), expected);

    // This one cannot do what is wanted, so the session ends.
    let [over_xn, _] = both_ways(&east_cannot("integrity"));
    let expected = [
        set_up("west", STRICT, ALL),
        set_up("east", WEAK, none),
        wrong(),
        Did::Changed("east".to_owned(), STRICT, None),
        smf_says(|supi, session| smf::Event::CannotProtect { supi, session }),
        Did::Closed,
    ];
    // Later the phone asks for a new one, which that gNB refuses.
    let done = run(&over_xn, weaken_one);
    assert_eq!(done[..expected.len()], expected);
    assert!(!done[expected.len()..].contains(&Did::PingAnswered));
}
