//! Runs in which messages need a little time are judged like those in which they need none.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_smf as smf;
use rusty_core_ue::Command;

const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
const ONE_PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const SHORT: [&str; 4] = [
    "8ms",
    "100ms",
    "{each_time: {from: 1ms, to: 60ms}}",
    "{each_time: {average: 5ms}}",
];

/// A scenario in which every message needs this long.
fn with_delay(yaml: &str, delay: &str) -> String {
    let links = ["n2", "n3", "n4", "n6", "sbi"];
    let links = links.map(|link| format!("{link}: {{delay: {delay}}}"));
    let limits = format!(
        "\nlimits: {{cell: {{delay: {delay}}}, links: {{{}}}}}\ngnbs:",
        links.join(", ")
    );
    assert!(yaml.contains("\ngnbs:"));
    yaml.replacen("\ngnbs:", &limits, 1)
}

fn simulation(yaml: &str) -> (Simulation, Time) {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let end = Time::ZERO.after(scenario.stop.at);
    (Simulation::new(&scenario).unwrap(), end)
}

/// What is wrong at the end, if anybody can say that.
fn wrong(yaml: &str) -> Vec<String> {
    let (mut simulation, end) = simulation(yaml);
    simulation.sim.run_until(end, &mut ());
    assert!(!simulation.has_interference());
    simulation.outcome().1
}

#[test]
fn what_works_without_delays_works_with_short_ones() {
    for yaml in [MOVING, TRAFFIC, ONE_PING] {
        assert_eq!(wrong(yaml), [""; 0]);
        for delay in SHORT {
            assert_eq!(wrong(&with_delay(yaml, delay)), [""; 0], "{delay}");
        }
    }
}

/// Counts what the UPF reports to the SMF.
#[derive(Default)]
struct Reports(usize);

impl Observer<AnyNode> for Reports {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let is_report = matches!(
            event.kind,
            EventKind::Reported(Event::Smf(smf::Event::SessionReport { .. }))
        );
        self.0 += usize::from(is_report);
    }
}

/// The phone sends before the UPF knows the tunnel of the gNB. What comes back waits for that.
#[test]
fn answers_to_the_first_packets_of_a_session_arrive() {
    for link in ["n2", "n4", "sbi"] {
        let yaml = format!(
            "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
limits: {{links: {{{link}: {{delay: 5ms}}}}}}
gnbs: {{town: {{id: 000001/24, tracking_area: \"000001\"}}}}
phones: {{}}
groups:
  g:
    count: 10
    first_supi: imsi-999700000000001
    gnbs: [town]
    open_session_after: 1s
    traffic: {{s: {{every: 1h, first: 1us, uplink: {{size: 1kB}}, downlink: {{size: 20kB}}}}}}
timeline: {{go: {{at: 1s, who: g, do: register}}}}
capture: {{interfaces: []}}
stop: {{at: 10s}}
"
        );
        let (mut simulation, end) = simulation(&yaml);
        let mut reports = Reports::default();
        simulation.sim.run_until(end, &mut reports);
        let nodes = simulation.names.keys();
        let phones = nodes.filter_map(|node| match simulation.sim.node(*node) {
            Some(AnyNode::Phone(phone)) => Some(phone.traffic().received.octets),
            _ => None,
        });
        assert_eq!(phones.collect::<Vec<_>>(), [20_000; 10], "{link}");
        assert_eq!(reports.0, 0, "{link}");
    }
}

#[test]
fn nobody_can_judge_a_run_with_long_delays() {
    for delay in ["101ms", "{each_time: {average: 30ms}}"] {
        let (simulation, _) = simulation(&with_delay(ONE_PING, delay));
        assert!(simulation.has_interference(), "{delay}");
    }
}

/// Something goes wrong that no step asks for, so a delay must not hide it.
#[test]
fn what_goes_wrong_is_found_with_short_delays_too() {
    let leaves = |yaml: &str| {
        let (mut simulation, end) = simulation(yaml);
        let phone = *simulation
            .names
            .iter()
            .find(|(_, name)| *name == "phone-1")
            .unwrap()
            .0;
        let middle = Time::from_nanos(2_500_000_000);
        simulation.sim.run_until(middle, &mut ());
        let user = NodeId::new(0, 0);
        let leave = Message::Command(Command::Deregister);
        simulation.sim.send(user, phone, leave, &mut ());
        simulation.sim.run_until(end, &mut ());
        simulation.outcome().1
    };
    // Long enough after it that nothing can still be on its way.
    let yaml = ONE_PING.replace("  at: 5s", "  at: 20s");
    let state = [
        "phone-1 is not registered",
        "phone-1 does not have data session 1",
    ];
    let pings = "phone-1 has 0 of 2 answers to its pings";
    assert_eq!(leaves(&yaml), [state[0], pings, state[1]]);
    for delay in SHORT {
        // The first ping comes so soon after it that it can still meet it on the way.
        let mut found = leaves(&with_delay(&yaml, delay));
        found.retain(|wrong| wrong != pings);
        assert_eq!(found, state, "{delay}");
    }
}

/// What has just begun is not over at the end. If the phone lost its connection before, its ping waits for a new one.
#[test]
fn what_the_end_cuts_off_is_not_wrong() {
    let step = "  last: {at: 7990ms, who: phone-1, do: ping}\n";
    let connected = format!("{ONE_PING}{step}").replace("at: 5s", "at: 8s");
    let rests = "tracking_area: \"000001\"\n    inactivity_timer: 1s";
    let resting = connected.replacen("tracking_area: \"000001\"", rests, 1);
    assert_ne!(resting, connected);
    for yaml in [connected, resting] {
        for delay in SHORT {
            assert_eq!(wrong(&with_delay(&yaml, delay)), [""; 0], "{delay}");
        }
    }
}

/// What the phone was told before can still be on its way then.
#[test]
fn orders_can_follow_each_other_closely() {
    for order in ["register", "ping", "close_session"] {
        let step = format!("  next: {{at: 3010ms, who: phone-1, do: {order}}}\n");
        let yaml = format!("{ONE_PING}{step}");
        assert_eq!(wrong(&yaml), [""; 0], "{order}");
        for delay in SHORT {
            let delayed = with_delay(&yaml, delay);
            assert_eq!(wrong(&delayed), [""; 0], "{order} {delay}");
        }
    }
}

/// A phone can come before its gNB has reached the core, or the SMF its UPF. It tries again much later.
#[test]
fn phones_can_come_before_the_network_is_ready() {
    let register = "  join: {at: 0s, who: phone-1, do: register}\n";
    let open = "  open: {at: 30ms, who: phone-1, do: open_session}\n";
    for (n2, n4, steps) in [
        ("8ms", "0s", register.to_owned()),
        ("0s", "30ms", format!("{register}{open}")),
    ] {
        let yaml = ONE_PING.split("timeline:").next().unwrap();
        let limits = format!("limits: {{links: {{n2: {{delay: {n2}}}, n4: {{delay: {n4}}}}}}}");
        assert_eq!(
            wrong(&format!("{yaml}{limits}\ntimeline:\n{steps}")),
            [""; 0]
        );
    }
}

/// The network closed the data session long ago, and the phone hears of that only when it wants to send. That is wrong
/// without delays, so it is wrong with them.
#[test]
fn an_order_does_not_excuse_itself() {
    let steps = "  close: {at: 10s, who: phone-1, do: network_close_session}
  open: {at: 20s, who: phone-1, do: open_session}
  late: {at: 30s, who: phone-1, do: ping}\n";
    let area = "tracking_area: \"000001\"";
    let yaml = format!("{ONE_PING}{steps}")
        .replace("at: 5s", "at: 60s")
        .replacen(area, &format!("{area}\n    inactivity_timer: 3s"), 1);
    let lost = ["phone-1 has 2 of 3 answers to its pings"];
    assert_eq!(wrong(&yaml), lost);
    assert_eq!(wrong(&with_delay(&yaml, "8ms")), lost);
}

/// A phone that sleeps is called because of a packet, and asks for service just when the core removes it. The core does not
/// know it any more then, so it has to register again.
#[test]
fn a_phone_can_ask_for_service_while_the_core_removes_it() {
    let network = ONE_PING.split("phones:").next().unwrap();
    let area = "tracking_area: \"000001\"";
    let network = network.replacen(area, &format!("{area}\n    inactivity_timer: 1s"), 1);
    let group = |out: u64| {
        format!(
            "{network}phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    open_session_after: 1s
    traffic: {{values: {{every: 3s, downlink: {{size: 300B}}}}}}
timeline:
  join: {{at: 1s, who: g, do: register}}
  out: {{at: {out}ms, who: g, do: network_deregister}}
capture: {{interfaces: []}}
stop: {{at: 20s}}
"
        )
    };
    for out in (8000..8060).step_by(4) {
        let yaml = group(out);
        assert_eq!(wrong(&yaml), [""; 0], "{out}");
        let delayed = format!("{yaml}limits: {{links: {{n2: {{delay: 8ms}}}}}}\n");
        assert_eq!(wrong(&delayed), [""; 0], "{out}");
    }
}

/// The phone goes to another gNB just when it is told to open a session. The old one cannot set it up any more, and the
/// phone asks again only after 16 s.
#[test]
fn a_new_session_can_meet_a_handover() {
    let yaml = |at: u64| {
        format!(
            r#"format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"]}}
radio: {{environment: urban_macro}}
gnbs:
  west: {{id: 000001/24, tracking_area: "000001", position: {{x: 0, y: 0}}}}
  east: {{id: 000002/24, tracking_area: "000001", position: {{x: 500, y: 0}}}}
phones: {{}}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 1s
    points: [{{x: 0, y: 30}}, {{x: 500, y: 30}}]
    mobility: {{model: path, speed: 50km/h}}
timeline:
  join: {{at: 1s, who: bus, do: register}}
  order: {{at: {at}ms, who: bus, do: open_session, session: 2}}
capture: {{interfaces: []}}
stop: {{at: {}ms}}
"#,
            at + 5000
        )
    };
    for at in (22_500..22_700).step_by(5) {
        let yaml = yaml(at);
        assert_eq!(wrong(&yaml), [""; 0], "{at}");
        let all = "limits: {cell: {delay: 8ms}, links: {n2: {delay: 8ms}, xn: {delay: 8ms}}}\n";
        assert_eq!(wrong(&format!("{yaml}{all}")), [""; 0], "{at}");
        // What the old gNB passes on comes after the news that the phone is at the new one, so the AMF drops it.
        let slow = "{x: 0, y: 0}, limits: {links: {n2: {delay: 60ms}}}}";
        let slow = yaml.replace("{x: 0, y: 0}}", slow);
        assert_ne!(slow, yaml);
        let others = "limits: {cell: {delay: 1ms}, links: {n2: {delay: 1ms}, xn: {delay: 1ms}}}\n";
        assert_eq!(wrong(&format!("{slow}{others}")), [""; 0], "{at}");
    }
}

/// A phone that sleeps comes to another tracking area and says so, just when the network closes its session. The AMF
/// answers before it hears of that, so the phone does not know.
#[test]
fn the_network_can_close_a_session_while_the_phone_signals() {
    let yaml = |at: u64| {
        format!(
            r#"format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"]}}
radio: {{environment: urban_macro}}
gnbs:
  west: {{id: 000001/24, tracking_area: "000001", position: {{x: 0, y: 0}}, inactivity_timer: 3s}}
  east: {{id: 000002/24, tracking_area: "000002", position: {{x: 500, y: 0}}, inactivity_timer: 3s}}
phones: {{}}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 1s
    points: [{{x: 0, y: 30}}, {{x: 500, y: 30}}]
    mobility: {{model: path, speed: 50km/h}}
timeline:
  join: {{at: 1s, who: bus, do: register}}
  close: {{at: {at}ms, who: bus, do: network_close_session}}
  open: {{at: 30s, who: bus, do: open_session}}
capture: {{interfaces: []}}
stop: {{at: 40s}}
"#
        )
    };
    // The phone comes to the other area at 18.6 s. An order at that very moment is too much even without delays.
    for at in (18_403..18_700).step_by(6) {
        let yaml = yaml(at);
        assert_eq!(wrong(&yaml), [""; 0], "{at}");
        for limits in [
            "links: {n2: {delay: 8ms}, sbi: {delay: 8ms}}",
            "links: {sbi: {delay: 60ms}}",
            "cell: {delay: 30ms}, links: {n2: {delay: 30ms}, sbi: {delay: 30ms}}",
        ] {
            let delayed = format!("{yaml}limits: {{{limits}}}\n");
            assert_eq!(wrong(&delayed), [""; 0], "{at} {limits}");
        }
    }
}

/// A phone that rested comes back at another gNB, and the second ping, which waited at the first one, is lost on the way.
#[test]
fn a_ping_can_be_lost_between_two_gnbs() {
    let yaml = r#"format: 2
seed: 10305
network: {plmn: 999-70, slices: ["1"], session_inactivity_timer: 2s}
radio: {environment: urban_macro}
gnbs:
  g0: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, rest_after: 1s, inactivity_timer: 4s}
  g1: {id: 000002/24, tracking_area: "000002", position: {x: 400, y: 0}, rest_after: 1s, inactivity_timer: 4s}
  g2: {id: 000003/24, tracking_area: "000001", position: {x: 800, y: 0}, rest_after: 1s, inactivity_timer: 4s}
phones: {}
groups:
  w:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [g0, g1, g2]
    open_session_after: 2s
    area: {from: {x: -100, y: -100}, to: {x: 900, y: 100}}
    mobility: {model: random_waypoint, speed: 50km/h, pause: 1s}
timeline:
  s0: {at: 1s, who: w, do: register, over: 10ms}
  s1: {at: 8s, who: w, do: ping}
  s2: {at: 11s, who: w, do: ping, over: 2s}
  s3: {at: 13s, who: w, do: ping, over: 2s}
  s4: {at: 16s, who: w, do: deregister, over: 2s}
capture: {interfaces: []}
stop: {at: 31s}
"#;
    let delays = "limits:
  cell: {delay: {each_time: {average: 5ms}}}
  links:
    n2: {delay: 8ms}
    n3: {delay: {each_time: {average: 5ms}}}
    n4: {delay: {each_time: {from: 1ms, to: 20ms}}}
    sbi: {delay: 30ms}
";
    assert_eq!(wrong(yaml), [""; 0]);
    assert_eq!(wrong(&format!("{yaml}{delays}")), [""; 0]);
}

/// Wherever a run ends, what is still on its way is not wrong, such as the first messages of the gNBs, or a phone that
/// moves to another gNB, of which no step says anything.
#[test]
fn a_run_can_end_at_any_moment() {
    for yaml in [MOVING, TRAFFIC] {
        for delay in SHORT {
            let (mut simulation, end) = simulation(&with_delay(yaml, delay));
            let mut now = Time::ZERO;
            while now < end {
                now = now.after(Duration::from_millis(7));
                simulation.sim.run_until(now, &mut ());
                assert_eq!(simulation.outcome().1, [""; 0], "{delay}, {now:?}");
            }
        }
    }
}
