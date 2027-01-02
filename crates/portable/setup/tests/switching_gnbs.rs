//! gNBs that an operator switches on and off, and what the phones and the core make of it.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::fmt::Write;
use std::time::Duration;

use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, FaultEffect, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Between, Event, Message, Simulation, Timer};
use rusty_core_sim::{RandomStream, Sim};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const TWO: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
  gnb-2: {id: 000002/24, tracking_area: "000001", on_at_start: false}
phones:
  phone-1: {supi: imsi-999700000000001, gnb: gnb-1}
  phone-2: {supi: imsi-999700000000002, gnb: gnb-2}
capture: {interfaces: []}
stop: {at: 5min}
timeline:
  join: {at: 1s, who: phone-1, do: register}
  open: {at: 2s, who: phone-1, do: open_session}
"#;

/// What is of interest here, with the time in milliseconds and the name of the node.
#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    said: Vec<(u128, String, &'static str)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let what = match &event.kind {
            EventKind::Fault { effect, .. } => match effect {
                FaultEffect::Failed => "failed",
                FaultEffect::SwitchedOff => "off",
                FaultEffect::Started => "started",
                FaultEffect::Restarted => "restarted",
                FaultEffect::Disconnected { .. } => "disconnected",
                _ => return,
            },
            EventKind::Reported(Event::Phone(event)) => match event {
                ue::Event::RadioLinkFailed { .. } => "link failed",
                ue::Event::NoCell => "no cell",
                ue::Event::NoRoom { .. } => "turned away",
                ue::Event::NotResumed => "cannot resume",
                ue::Event::CellFound { .. } => "cell found",
                ue::Event::Registered { .. } => "registered",
                ue::Event::PingAnswered { .. } => "answered",
                _ => return,
            },
            EventKind::Reported(Event::Gnb(event)) => match event {
                gnb::Event::SetupComplete { .. } => "ready",
                gnb::Event::SwitchingOff => "leaving",
                gnb::Event::HandoverFailed { .. } => "kept",
                gnb::Event::RestingPhoneCalled { .. } => "called",
                gnb::Event::XnSetUp { .. } => "over Xn",
                gnb::Event::XnNotAnswered { .. } => "not answered",
                _ => return,
            },
            EventKind::Input(Input::Message { message, .. }) => match message.without_keys() {
                Message::Downlink(gnb::Downlink::Signal) => "hears it",
                _ => return,
            },
            _ => return,
        };
        let at = event.time.since(Time::ZERO).as_millis();
        let name = self.names.get(&event.node).cloned().unwrap_or_default();
        self.said.push((at, name, what));
    }
}

impl Log {
    /// When this happened to this node.
    fn times(&self, node: &str, what: &str) -> Vec<u128> {
        let said = self.said.iter();
        let said = said.filter(|(_, name, said)| name == node && *said == what);
        said.map(|(at, ..)| *at).collect()
    }
}

fn ready(yaml: &str) -> Simulation {
    Simulation::new(&Scenario::parse(yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}")))
        .unwrap()
}

/// Runs until the end. What the steps expect has to be true then.
fn run(steps: &[&str]) -> (Simulation, Log) {
    run_wrong(steps, &[])
}

/// The same, but this is wrong at the end.
fn run_wrong(steps: &[&str], wrong: &[&str]) -> (Simulation, Log) {
    let steps = steps.iter().map(|step| format!("  {step}\n"));
    let yaml = format!("{TWO}{}", steps.collect::<String>());
    let mut simulation = ready(&yaml);
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(Duration::from_mins(5));
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, wrong, "{yaml}");
    assert_eq!(simulation.wrong_steps(), [""; 0], "{yaml}");
    (simulation, log)
}

/// Runs such a file until then, without anything wrong at the end.
fn run_until(yaml: &str, end: Duration) -> (Simulation, Log) {
    let mut simulation = ready(yaml);
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    simulation.sim.run_until(Time::ZERO.after(end), &mut log);
    assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
    (simulation, log)
}

const OFF: &str = "off: {at: 10s, for: 30s, who: gnb-1, do: switch_off}";

#[test]
fn a_gnb_lets_its_phones_go_first() {
    let ping = "ping: {at: 60s, who: phone-1, do: ping}";
    let (simulation, log) = run(&[OFF, ping]);
    assert!(!simulation.has_interference());
    assert_eq!(log.times("gnb-1", "leaving"), [10_000]);
    // It waits until the phone has heard that.
    assert_eq!(log.times("gnb-1", "off"), [10_100]);
    // The phone and the AMF know at once, without waiting for T310 or for the end of the association.
    assert_eq!(log.times("phone-1", "link failed"), [0; 0]);
    assert_eq!(log.times("phone-1", "no cell"), [10_100]);
    assert_eq!(log.times("gnb-1", "disconnected"), [10_100]);
    assert_eq!(log.times("gnb-1", "started"), [40_000]);
    assert_eq!(log.times("gnb-1", "ready"), [0, 40_000]);
    assert_eq!(log.times("phone-1", "cell found"), [40_000]);
    assert_eq!(log.times("phone-1", "answered"), [60_000]);
    assert_eq!(log.times("phone-1", "registered"), [1000]);
}

#[test]
fn a_gnb_is_off_until_a_step_switches_it_on() {
    let (simulation, log) = run(&[]);
    assert_eq!(log.times("gnb-2", "ready"), [0; 0]);
    let totals = simulation.outcome().0.to_string();
    assert!(totals.starts_with("1 of 2 gNBs connected"), "{totals}");

    let join = "join-too: {at: 1s, who: phone-2, do: register}";
    let on = "on: {at: 20s, for: 1min, who: gnb-2, do: switch_on}";
    let (_, log) = run(&[join, on]);
    assert_eq!(log.times("gnb-2", "started"), [20_000]);
    assert_eq!(log.times("gnb-2", "ready"), [20_000]);
    assert_eq!(log.times("phone-2", "no cell"), [1000, 80_100]);
    assert_eq!(log.times("phone-2", "registered"), [20_000]);
    assert_eq!(log.times("gnb-2", "off"), [80_100]);

    // Without phones, there is nobody to wait for.
    let (_, log) = run(&["on: {at: 0s, for: 1min, who: gnb-2, do: switch_on}"]);
    assert_eq!(log.times("gnb-2", "ready"), [0]);
    assert_eq!(log.times("gnb-2", "off"), [60_000]);
}

/// Whatever a phone is told without a gNB, nobody can say what comes of it, also later.
#[test]
fn a_phone_fails_the_run_only_if_it_never_had_a_gnb() {
    let told = "told: {at: 1s, who: phone-2, do: register}";
    let open = "open-too: {at: 2s, who: phone-2, do: open_session}";
    let ping = "ping: {at: 5s, every: 20s, times: 3, who: phone-2, do: ping}";
    let on = "on: {at: 30s, who: gnb-2, do: switch_on}";
    let never = "phone-2 never had a network, because it heard no gNB that it may use";
    run_wrong(&[told, open, ping], &[never]);
    run(&[told, open, ping, on]);

    // One of three gNBs starts late. It is not the first one of most phones, and too far away for some.
    let start = MOVING.replace(
        "    height: 40\n",
        "    height: 40\n    on_at_start: false\n",
    );
    let start = start.replacen(
        "    position: {x: 0, y: 0}\n",
        "    position: {x: 0, y: 0}\n    on_at_start: false\n",
        1,
    );
    let start = start.replacen("  middle:\n", "  middle:\n    on_at_start: false\n", 1);
    let cases: [(_, &[&str]); 3] = [
        ("west", &["walkers-9", "walkers-16"]),
        ("middle", &[]),
        (
            "east",
            &["walkers-7", "walkers-12", "walkers-20", "sensors-5"],
        ),
    ];
    for (gnb, too_far) in cases {
        let on = format!("timeline:\n  on: {{at: 12s, who: {gnb}, do: switch_on}}\n");
        let mut simulation = ready(&start.replacen("timeline:\n", &on, 1));
        let end = Time::ZERO.after(Duration::from_secs(30));
        simulation.sim.run_until(end, &mut ());
        let wrong = too_far.iter().map(|phone| {
            format!("{phone} never had a network, because it heard no gNB that it may use")
        });
        assert_eq!(simulation.outcome().1, wrong.collect::<Vec<_>>(), "{gnb}");
    }
}

/// Neither has to wait until the other one asks again.
#[test]
fn gnbs_that_start_together_connect_at_once() {
    let yaml = MOVING.replacen("  middle:\n", "  middle:\n    on_at_start: false\n", 1);
    let yaml = yaml.replacen("  east:\n", "  east:\n    on_at_start: false\n", 1);
    let on = "timeline:\n  on: {at: 5s, who: [middle, east], do: switch_on}\n";
    let mut simulation = ready(&yaml.replacen("timeline:\n", on, 1));
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(Duration::from_secs(10));
    simulation.sim.run_until(end, &mut log);
    for gnb in ["middle", "east"] {
        // The one in the west does not know that they are on, so they ask after a second.
        assert_eq!(log.times(gnb, "over Xn"), [5000, 6000], "{gnb}");
    }
}

/// The newest step says when the gNB is back.
#[test]
fn the_newest_step_counts() {
    type Expected = (&'static str, &'static [u128], &'static [u128]);
    let cases: [Expected; 11] = [
        (
            "{at: 20s, for: 1min, who: gnb-1, do: switch_off}",
            &[10_100],
            &[80_000],
        ),
        ("{at: 20s, who: gnb-1, do: switch_off}", &[10_100], &[]),
        ("{at: 20s, who: gnb-1, do: switch_on}", &[10_100], &[20_000]),
        (
            "{at: 20s, for: 5s, who: gnb-1, do: switch_on}",
            &[10_100, 25_000],
            &[20_000, 40_000],
        ),
        // It is wanted again before its phones are gone, but does not turn back.
        (
            "{at: 10050ms, who: gnb-1, do: switch_on}",
            &[10_100],
            &[10_100],
        ),
        (
            "{at: 10050ms, for: 10ms, who: gnb-1, do: switch_on}",
            &[10_100],
            &[40_000],
        ),
        // What is off on purpose cannot fail or restart, and has no link to lose.
        (
            "{at: 20s, for: 1s, who: gnb-1, do: fail}",
            &[10_100],
            &[40_000],
        ),
        ("{at: 20s, who: gnb-1, do: restart}", &[10_100], &[40_000]),
        (
            "{at: 20s, who: gnb-1, do: disconnect}",
            &[10_100],
            &[40_000],
        ),
        // That is not a goodbye any more, but it still stays off as planned.
        (
            "{at: 10050ms, for: 1s, who: gnb-1, do: fail}",
            &[],
            &[40_000],
        ),
        ("{at: 10050ms, who: gnb-1, do: restart}", &[], &[40_000]),
    ];
    for (other, off, back) in cases {
        let (_, log) = run(&[OFF, &format!("other: {other}")]);
        assert_eq!(log.times("gnb-1", "off"), off, "{other}");
        assert_eq!(log.times("gnb-1", "started"), back, "{other}");
        assert_eq!(log.times("gnb-1", "restarted"), [0; 0], "{other}");
    }

    // It fails or restarts while it lets its phones go, although a step has already wanted it on again.
    let on = "on: {at: 10050ms, who: gnb-1, do: switch_on}";
    for (other, back) in [
        ("{at: 10060ms, for: 5s, who: gnb-1, do: fail}", [15_060]),
        ("{at: 10060ms, who: gnb-1, do: restart}", [10_060]),
    ] {
        let (_, log) = run(&[OFF, on, &format!("other: {other}")]);
        let mut times = log.times("gnb-1", "started");
        times.extend(log.times("gnb-1", "restarted"));
        assert_eq!(times, back, "{other}");
        assert_eq!(log.times("gnb-1", "off"), [0; 0], "{other}");
    }

    // A gNB that failed is not needed any more, or is repaired earlier.
    let fail = "gone: {at: 10s, for: 30s, who: gnb-1, do: fail}";
    for (other, back) in [
        ("{at: 20s, who: gnb-1, do: switch_off}", vec![]),
        (
            "{at: 20s, for: 1s, who: gnb-1, do: switch_off}",
            vec![40_000],
        ),
        (
            "{at: 20s, for: 1min, who: gnb-1, do: switch_off}",
            vec![80_000],
        ),
        ("{at: 20s, who: gnb-1, do: switch_on}", vec![20_000]),
    ] {
        let (_, log) = run(&[fail, &format!("other: {other}")]);
        assert_eq!(log.times("gnb-1", "started"), back, "{other}");
        assert_eq!(log.times("gnb-1", "off"), [0; 0], "{other}");
    }

    // The end of a visit moves too, if there is one.
    let visit = "visit: {at: 10s, for: 20s, who: gnb-2, do: switch_on}";
    for (other, off) in [
        (
            "{at: 15s, for: 5s, who: gnb-2, do: switch_on}",
            vec![20_000],
        ),
        (
            "{at: 15s, for: 1min, who: gnb-2, do: switch_on}",
            vec![75_000],
        ),
        ("{at: 15s, who: gnb-2, do: switch_on}", vec![]),
    ] {
        let (_, log) = run(&[visit, &format!("other: {other}")]);
        assert_eq!(log.times("gnb-2", "off"), off, "{other}");
        assert_eq!(log.times("gnb-2", "started"), [10_000], "{other}");
    }

    // One that is on already stays on.
    let (_, log) = run(&["on: {at: 10s, for: 5s, who: gnb-1, do: switch_on}"]);
    assert_eq!(log.times("gnb-1", "off"), [0; 0]);
    assert_eq!(log.times("gnb-1", "started"), [0; 0]);
}

/// The run ends while the gNB still waits for the answer of the AMF.
#[test]
fn a_gnb_needs_time_to_connect_to_the_core() {
    let steps = "limits: {links: {n2: {delay: 8ms}}}
timeline:
  off: {at: 20s, for: 9990ms, who: gnb-1, do: switch_off}
";
    let yaml = TWO.replacen("timeline:\n", steps, 1);
    let yaml = yaml.replacen("at: 5min", "at: 30s", 1);
    let (_, log) = run_until(&yaml, Duration::from_secs(30));
    assert_eq!(log.times("gnb-1", "ready").len(), 1);
}

/// What a step does is the same, whenever the run ends.
#[test]
fn a_step_that_ends_after_the_run_has_an_end() {
    let steps = "timeline:
  visit: {at: 10s, for: 50s, who: gnb-2, do: switch_on}
  shorter: {at: 15s, for: 5s, who: gnb-2, do: switch_on}
";
    for stop in [40, 60, 61] {
        let yaml =
            TWO.replacen("timeline:\n", steps, 1)
                .replacen("at: 5min", &format!("at: {stop}s"), 1);
        let (_, log) = run_until(&yaml, Duration::from_secs(stop));
        assert_eq!(log.times("gnb-2", "off"), [20_000], "{stop}");
    }
}

/// A phone that was turned away while its gNB let the others go may connect as soon as that one is on again, also if it
/// was off for no time. With delays on N2, the phone hears it only once the core has accepted it, and only then is it
/// told.
#[test]
fn a_phone_that_was_turned_away_comes_back() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
LIMITS
gnbs: {west: {id: 000001/24, tracking_area: "000001", inactivity_timer: 2s}}
phones: {p: {supi: imsi-999700000000001, gnb: west}}
timeline:
  reg: {at: 1s, who: p, do: register}
  open: {at: 2s, who: p, do: open_session}
  ping: {at: 9s, who: p, do: ping}
  off: {at: 10s, for: LASTSms, who: west, do: switch_off}
  more: {at: 10060ms, who: p, do: open_session, session: 2}
capture: {interfaces: []}
stop: {at: 11s}
"#;
    for lasts in [50, 120] {
        let yaml = yaml.replace("LASTS", &lasts.to_string());
        let (_, log) = run_until(&yaml.replace("LIMITS", ""), Duration::from_secs(11));
        assert_eq!(log.times("p", "turned away").len(), 1);
        let (_, log) = run_until(
            &yaml.replace("LIMITS", "limits: {links: {n2: {delay: 5ms}}}"),
            Duration::from_secs(11),
        );
        assert_eq!(log.times("p", "turned away").len(), 1);
        let ready = log.times("west", "ready");
        assert_eq!(log.times("p", "hears it"), ready[1..]);
    }
}

/// Pings after the gNB is back count as always.
#[test]
fn a_ping_after_that_needs_an_answer() {
    let ping = "ping: {at: 60s, who: phone-1, do: ping}";
    let (simulation, _) = run(&[OFF, ping]);
    assert!(simulation.expected().uncounted_pings.is_empty());
}

/// The gNB is off for so short a time that the phone does not notice, but its ping was on its way.
#[test]
fn a_ping_may_get_lost_without_the_phone_noticing() {
    let yaml = r#"
format: 2
seed: 875
network: {plmn: 999-70, slices: ["1"]}
phones: {}
capture: {interfaces: []}
stop: {at: 60s}
gnbs:
  west: {id: 000001/24, tracking_area: "000002", inactivity_timer: 3s}
  east: {id: 000002/24, tracking_area: "000002", inactivity_timer: 3s}
groups:
  g: {count: 1, first_supi: imsi-999700000000001, gnbs: [west, east], open_session_after: 1s}
limits: {cell: {delay: 8ms}, links: {n3: {delay: 8ms}, n4: {delay: 8ms}, sbi: {delay: 1ms}}}
timeline:
  s0: {at: 1s, who: g, do: register}
  s1: {at: 5029ms, who: g, do: ping}
  s2: {at: 5034ms, who: west, do: switch_off, for: 200ms}
"#;
    let (_, log) = run_until(yaml, Duration::from_mins(1));
    assert_eq!(log.times("g-1", "answered"), [0; 0]);
    assert_eq!(log.times("g-1", "no cell"), [0; 0]);
}

/// Another step in between does not change the end of the first one, nor does that change what lasts longer.
#[test]
fn a_step_ends_as_planned() {
    type Times = &'static [u128];
    let visit = "visit: {at: 10s, for: 50s, who: gnb-2, do: switch_on}";
    let cases: [(_, Times, Times, Times); 6] = [
        (
            "{at: 20s, for: 5s, who: gnb-2, do: fail}",
            &[20_000],
            &[10_000, 25_000],
            &[60_000],
        ),
        (
            "{at: 20s, for: 1min, who: gnb-2, do: fail}",
            &[20_000],
            &[10_000],
            &[],
        ),
        ("{at: 20s, who: gnb-2, do: fail}", &[20_000], &[10_000], &[]),
        (
            "{at: 20s, for: 5s, who: gnb-2, do: switch_off}",
            &[],
            &[10_000, 25_000],
            &[20_000, 60_000],
        ),
        (
            "{at: 20s, for: 1min, who: gnb-2, do: switch_off}",
            &[],
            &[10_000],
            &[20_000],
        ),
        (
            "{at: 20s, for: 5s, every: 10s, times: 3, who: gnb-2, do: switch_off}",
            &[],
            &[10_000, 25_000, 35_000, 45_000],
            &[20_000, 30_000, 40_000, 60_000],
        ),
    ];
    for (other, failed, started, off) in cases {
        let (_, log) = run(&[visit, &format!("other: {other}")]);
        assert_eq!(log.times("gnb-2", "failed"), failed, "{other}");
        assert_eq!(log.times("gnb-2", "started"), started, "{other}");
        assert_eq!(log.times("gnb-2", "off"), off, "{other}");
    }
}

/// The gNB asks for the release while the core still works on what the phone wants, because messages need time.
#[test]
fn a_phone_gets_its_session_later() {
    let links = TWO.replacen(
        "timeline:\n",
        "limits: {links: {n2: {delay: 5ms}, sbi: {delay: 3ms}}}\ntimeline:\n",
        1,
    );
    for after in 0..40 {
        let at = 5000 + after;
        let steps = format!(
            "  more: {{at: 5s, who: phone-1, do: open_session, session: 2}}\n  off: {{at: {at}ms, for: 5s, who: gnb-1, do: switch_off}}\n  ping: {{at: 1min, who: phone-1, do: ping, session: 2}}\n"
        );
        let mut simulation = ready(&format!("{links}{steps}"));
        let end = Time::ZERO.after(Duration::from_mins(5));
        simulation.sim.run_until(end, &mut ());
        let (totals, wrong) = simulation.outcome();
        assert_eq!(wrong, [""; 0], "{at}");
        let totals = totals.to_string();
        let has = |what| totals.contains(what);
        assert!(
            has("2 data sessions open") && has("1 pings answered"),
            "{at}: {totals}"
        );
    }
}

/// Nobody can say whether the network hears of it, so the run does not fail if the phone still has the session.
#[test]
fn a_phone_may_keep_a_session_that_it_closes_then() {
    let yaml = TWO.replacen(
        "timeline:\n",
        "limits: {cell: {delay: 8ms}, links: {n2: {delay: 5ms}}}\ntimeline:\n",
        1,
    );
    let yaml = yaml.replacen("tracking_area", "inactivity_timer: 1s, tracking_area", 1);
    let mut has_kept = false;
    for after in 0..60 {
        let at = 5000 + after;
        let steps = format!(
            "  less: {{at: 5s, who: phone-1, do: close_session}}\n  off: {{at: {at}ms, for: 5s, who: gnb-1, do: switch_off}}\n"
        );
        let mut simulation = ready(&format!("{yaml}{steps}"));
        let end = Time::ZERO.after(Duration::from_mins(5));
        simulation.sim.run_until(end, &mut ());
        let (totals, wrong) = simulation.outcome();
        assert_eq!(wrong, [""; 0], "{at}");
        has_kept |= totals.to_string().contains("1 data sessions open");
    }
    assert!(has_kept);
}

/// A packet on its way is lost when the gNB lets the phone go, also if the phone goes to another gNB then.
#[test]
fn a_ping_may_get_lost_when_the_phone_is_let_go() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_micro}
gnbs:
  a: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  b: {id: 000002/24, tracking_area: "000001", position: {x: 300, y: 0}}
gnb_groups:
  m: {count: 3, first_id: 000101/24, tracking_area: "000001", grid: {from: {x: 0, y: 200}, spacing: 200, columns: 3}}
phones: {}
groups:
  f:
    count: 2
    first_supi: imsi-999700000000001
    gnbs: [a, b, m]
    area: {from: {x: 0, y: 0}, to: {x: 300, y: 50}}
    open_session_after: 1s
    mobility: {model: random_waypoint, speed: 5km/h}
timeline:
  j: {at: 1s, who: f, do: register, over: 2s}
  w: {at: 33s, for: 5s, who: a, do: switch_off}
  x: {when: {kind: reported, name: SwitchingOff}, who: f, do: ping}
capture: {interfaces: [n2, xn], export_keys: false}
stop: {at: 60s}
"#;
    let mut simulation = ready(yaml);
    simulation
        .sim
        .run_until(Time::ZERO.after(Duration::from_mins(1)), &mut ());
    let (totals, wrong) = simulation.outcome();
    assert_eq!(wrong, [""; 0]);
    let totals = totals.to_string();
    assert!(totals.contains(" 1 pings answered"), "{totals}");
}

/// The AMF may be gone when the gNB asks it to let the phones go.
#[test]
fn a_gnb_does_not_wait_for_ever() {
    let cut = "cut: {at: 9s, for: 1min, who: gnb-1, do: disconnect}";
    let (_, log) = run(&[cut, OFF]);
    assert_eq!(log.times("gnb-1", "off"), [10_000]);
    let lost = "lost: {at: 9s, for: 20s, who: {interface: n2, from: amf, to: gnb-1}, do: drop}";
    let (_, log) = run(&[lost, OFF]);
    assert_eq!(log.times("gnb-1", "off"), [15_100]);
}

/// Phones that rest have to hear that they are let go, so the gNB calls them first. Those of a group rest since
/// different times, and some of them have packets on their way.
#[test]
fn a_gnb_calls_phones_that_rest() {
    let resting = include_str!("../../../../scenarios/resting-phones.yaml");
    for at in [30_000, 31_700, 33_333] {
        let step =
            format!("timeline:\n  off: {{at: {at}ms, for: 5s, who: gnb-1, do: switch_off}}\n");
        let mut simulation = ready(&resting.replacen("timeline:\n", &step, 1));
        let mut log = Log {
            names: simulation.names.clone(),
            ..Log::default()
        };
        let end = Time::ZERO.after(Duration::from_mins(1));
        simulation.sim.run_until(end, &mut log);
        assert_eq!(simulation.outcome().1, [""; 0]);
        let off = log.times("gnb-1", "off");
        assert!(off.len() == 1 && off[0] - at < 5000, "{off:?}");
        assert!(!log.said.iter().any(|(.., said)| *said == "link failed"));
        assert_eq!(log.times("meters-1", "no cell"), off);
        assert_eq!(log.times("displays-1", "no cell"), off);
    }
}

/// A phone that rests is called, hears that it is let go, and connects as usual afterwards.
#[test]
fn a_phone_that_rests_is_called_before_its_gnb_goes() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", rest_after: 1s}
phones:
  a: {supi: imsi-999700000000001, gnb: west}
capture: {interfaces: []}
stop: {at: 40s}
timeline:
  arrive: {at: 1s, who: a, do: register}
  open: {at: 2s, who: a, do: open_session}
  night: {at: 10s, for: 5s, who: west, do: switch_off}
  ping: {at: 20s, who: a, do: ping}
"#;
    let mut simulation = ready(yaml);
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(Duration::from_secs(40));
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, [""; 0]);
    let said: Vec<_> = log.said.iter().map(|(.., said)| *said).collect();
    assert!(
        said.contains(&"called") && !said.contains(&"cannot resume"),
        "{said:?}"
    );
}

/// A phone whose handover the gNB has accepted is let go once it has arrived, so that nobody waits for five seconds. Nor
/// for one that rests and connects by itself in that moment.
#[test]
fn a_phone_on_its_way_does_not_keep_the_gnb() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_micro}
limits: {cell: {delay: 4ms}, links: {n2: {delay: 2ms}, xn: {delay: 2ms}}}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, XN}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 100, y: 0}, rest_after: 1s}
phones:
  a: {supi: imsi-999700000000001, gnbs: [west, east], position: {x: 48, y: 0}}
capture: {interfaces: []}
stop: {at: 40s}
timeline:
  arrive: {at: 1s, who: a, do: register}
  open: {at: 2s, who: a, do: open_session}
  go: {at: 10s, who: a, do: STEP}
  night: {at: OFFms, for: 10s, who: east, do: switch_off}
  ping: {at: 30s, who: a, do: ping}
"#;
    let over_n2 = yaml.replace("XN", "xn: []");
    let over_xn = yaml.replace(", XN", "");
    let resting = over_xn.replace("x: 48", "x: 90");
    let hand_over = "hand_over, to: east";
    for (yaml, step) in [
        (over_n2, hand_over),
        (over_xn, hand_over),
        (resting, "register"),
    ] {
        for at in 10_000..10_040 {
            let yaml = yaml
                .replace("STEP", step)
                .replace("OFFms", &format!("{at}ms"));
            let mut simulation = ready(&yaml);
            let mut log = Log {
                names: simulation.names.clone(),
                ..Log::default()
            };
            let end = Time::ZERO.after(Duration::from_secs(40));
            simulation.sim.run_until(end, &mut log);
            let off = log.times("east", "off");
            assert!(off.len() == 1 && off[0] - at < 200, "{off:?}{yaml}");
            assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
        }
    }
}

/// A gNB that comes on asks no other one over Xn that is off, and is not missed if the run ends before the others have
/// found it.
#[test]
fn gnbs_ask_only_those_that_are_on() {
    let stadium = include_str!("../../../../scenarios/stadium.yaml");
    for stop in [110_500, 120_000] {
        let yaml = stadium.replacen("at: 120s", &format!("at: {stop}ms"), 1);
        let mut simulation = ready(&yaml);
        let mut log = Log {
            names: simulation.names.clone(),
            ..Log::default()
        };
        let end = Time::ZERO.after(Duration::from_millis(stop));
        simulation.sim.run_until(end, &mut log);
        assert_eq!(simulation.outcome().1, [""; 0], "{stop}");
        assert!(!log.said.iter().any(|(.., said)| *said == "not answered"));
    }
}

/// A gNB does not wait for the answer of one that is off, but hears from the AMF at once that it is not there.
#[test]
fn nobody_is_handed_over_to_a_gnb_that_is_off() {
    let steps = "timeline:\n  off: {at: 15s, who: middle, do: switch_off}\n  \
                 go: {at: 20s, who: bus-1, do: hand_over, to: middle}\n";
    let yaml = MOVING.replacen("timeline:\n", steps, 1);
    let mut simulation = ready(&yaml);
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(Duration::from_secs(21));
    simulation.sim.run_until(end, &mut log);
    let kept: Vec<_> = log.said.iter().filter(|it| it.2 == "kept").collect();
    assert!(
        kept.len() == 1 && (20_000..20_100).contains(&kept[0].0),
        "{kept:?}"
    );
}

/// A gNB that comes back still knows what it dropped before for phones that rested.
#[test]
fn a_gnb_that_comes_back_knows_what_it_dropped() {
    let yaml = r#"
format: 2
seed: 5
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_micro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, rest_after: 1s, xn: []}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 120, y: 0}}
phones: {}
groups:
  fans:
    count: 4
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    area: {from: {x: 0, y: -10}, to: {x: 240, y: 60}}
    mobility: {model: random_waypoint, speed: 200km/h}
    open_session_after: 1s
    traffic: {news: {every: 3100ms, downlink: {packets: 1, octets: 300}}}
capture: {interfaces: []}
stop: {at: 75s}
timeline:
  arrive: {at: 1s, who: fans, do: register}
  night: {at: 60s, for: 2s, who: west, do: switch_off}
"#;
    let mut has_missed = false;
    for seed in 1..9 {
        let mut simulation = ready(&yaml.replace("seed: 5", &format!("seed: {seed}")));
        let end = Time::ZERO.after(Duration::from_secs(75));
        simulation.sim.run_until(end, &mut Log::default());
        assert_eq!(simulation.outcome().1, [""; 0], "{seed}");
        has_missed |= simulation.sim.nodes().any(
            |(_, node)| matches!(node, AnyNode::Gnb(gnb) if gnb.missed_at_rest().next().is_some()),
        );
    }
    assert!(has_missed);
}

/// The phones of a gNB that is switched off go to others, and other gNBs do not ask for one that is off.
#[test]
fn phones_find_another_gnb() {
    let steps = "timeline:\n  off: {at: 15s, who: middle, do: switch_off}\n";
    let yaml = MOVING.replacen("timeline:\n", steps, 1);
    let mut simulation = ready(&yaml);
    let mut log = Log::default();
    let end = Time::ZERO.after(Duration::from_secs(30));
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, [""; 0]);
    for unwanted in ["link failed", "no cell", "not answered"] {
        assert!(!log.said.iter().any(|(.., said)| *said == unwanted));
    }
    let names = simulation.names.clone();
    for (_, node) in simulation.sim.nodes() {
        if let AnyNode::Phone(phone) = node {
            assert_ne!(names[&phone.gnb()], "middle");
        }
    }
}

/// gNBs come and go at any time while phones move. That is no fault, so `sim` checks at the end what
/// the steps promise.
#[test]
fn nobody_gets_lost() {
    for seed in 0..24 {
        let mut random = RandomStream::new(seed, NodeId::new(9, 9));
        // Also right after a step, but after everybody has registered.
        let end = 26_000 + random.below(50_000);
        let mut steps = String::from("timeline:\n");
        for number in 0..8 {
            let at = random.below(end);
            let lasts = random.below(20_000) + 1;
            let gnb = ["west", "middle", "east"][usize::try_from(random.below(3)).unwrap()];
            let lasts = match random.below(3) {
                0 => String::new(),
                _ => format!("for: {lasts}ms, "),
            };
            let what = ["switch_on", "switch_off"][usize::try_from(random.below(2)).unwrap()];
            writeln!(
                steps,
                "  z-{number}: {{at: {at}ms, {lasts}who: {gnb}, do: {what}}}"
            )
            .unwrap();
        }
        let yaml = MOVING.replacen("timeline:\n", &steps, 1);
        let yaml = yaml.replacen("at: 30s", &format!("at: {end}ms"), 1);
        let mut yaml = yaml.replacen("seed: 1", &format!("seed: {seed}"), 1);
        if random.below(2) == 0 {
            yaml = yaml.replacen("  middle:\n", "  middle:\n    on_at_start: false\n", 1);
        }
        let mut simulation = ready(&yaml);
        assert!(!simulation.has_interference());
        // A saved run goes on in the same way.
        let half = Time::ZERO.after(Duration::from_millis(random.below(end)));
        simulation.sim.run_until(half, &mut ());
        let saved = serde_json::to_string(&simulation.sim).unwrap();
        let mut restored: Sim<AnyNode, Between> = serde_json::from_str(&saved).unwrap();
        let end = Time::ZERO.after(Duration::from_millis(end));
        simulation.sim.run_until(end, &mut ());
        restored.run_until(end, &mut ());
        assert_eq!(
            serde_json::to_string(&simulation.sim).unwrap(),
            serde_json::to_string(&restored).unwrap(),
            "{yaml}"
        );
        assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
    }
}
