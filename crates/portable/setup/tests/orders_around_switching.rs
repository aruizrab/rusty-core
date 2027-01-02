//! What phones are told shortly before, while and after a gNB is switched off. They do it in the end, and until then nobody
//! reports a correct run as wrong.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::ops::Range;

use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::{PduSessionId, collections::BTreeSet};
use rusty_core_ue as ue;

/// One phone with session 1 at one gNB. `GNB` and `CELL` are to be replaced.
const ONE: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs: {west: {id: 000001/24, tracking_area: "000001", GNB}}
phones: {p: {supi: imsi-999700000000001, gnb: west}}
limits: {cell: {delay: CELL}, links: {n2: {delay: 2ms}, sbi: {delay: 1ms}}}
capture: {interfaces: []}
stop: {at: 3min}
timeline:
  reg: {at: 1s, who: p, do: register}
  open: {at: 2s, who: p, do: open_session}
"#;
/// One phone that can go to another gNB.
const TWO: &str = r#"
format: 2
seed: 346
network: {plmn: 999-70, slices: ["1"]}
phones: {}
capture: {interfaces: []}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", inactivity_timer: 1s, position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: "000001", inactivity_timer: 1s, position: {x: 400, y: 0}}
groups:
  g: {count: 1, first_supi: imsi-999700000000001, gnbs: [west, east], points: [{x: 50, y: 30}, {x: 350, y: 30}], mobility: {model: path, speed: 1km/h}}
limits: {cell: {delay: 8ms}, links: {n2: {delay: 4ms}, sbi: {delay: 1ms}, xn: {delay: 1ms}}}
stop: {at: 3min}
timeline:
  reg: {at: 1s, who: g, do: register}
  op: {at: 2s, who: g, do: open_session}
"#;

/// What the phone and its gNB report that matters here.
#[derive(Default)]
struct Seen(BTreeSet<&'static str>);

impl Observer<AnyNode> for Seen {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let what = match &event.kind {
            EventKind::Reported(Event::Phone(ue::Event::PingNotSent { .. })) => "ping not sent",
            EventKind::Reported(Event::Phone(ue::Event::NoRoom { .. })) => "waits",
            EventKind::Reported(Event::Phone(ue::Event::SessionNotClosed { .. })) => "not closed",
            EventKind::Reported(Event::Gnb(gnb::Event::SessionNotSetUp { .. })) => "refused",
            _ => return,
        };
        self.0.insert(what);
    }
}

fn ready(yaml: &str) -> Simulation {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{yaml}{problems:?}"));
    Simulation::new(&scenario).unwrap()
}

const fn millis(millis: u64) -> Time {
    Time::from_nanos(millis * 1_000_000)
}

/// Whether the only phone hears a gNB right before this.
fn hears_gnb_before(yaml: &str, at: u64) -> bool {
    let mut simulation = ready(yaml);
    simulation.sim.run_until(millis(at - 1), &mut ());
    phone(&simulation).1.is_in_reach()
}

/// Runs such a file, and judges it every quarter of a second from then on, for 75 seconds. So it ends at each of these
/// moments. Nothing may be wrong in any of them.
#[track_caller]
fn is_right_from(yaml: &str, from: u64) -> (Simulation, BTreeSet<&'static str>) {
    let mut simulation = ready(yaml);
    let mut seen = Seen::default();
    for quarter in 0..300 {
        let end = from + quarter * 250;
        simulation.sim.run_until(millis(end), &mut seen);
        assert_eq!(simulation.outcome().1, [""; 0], "{end} ms, {yaml}");
    }
    (simulation, seen.0)
}

fn session(session: u8) -> PduSessionId {
    PduSessionId::new(session).unwrap()
}

/// The data sessions that the only phone has, if it is registered.
fn sessions(simulation: &Simulation) -> Option<Vec<u8>> {
    let phone = phone(simulation).1;
    let sessions = phone.data_sessions().map(|(id, _)| id.get());
    phone.is_registered().then(|| sessions.collect())
}

fn phone(simulation: &Simulation) -> (NodeId, &ue::Phone) {
    let mut nodes = simulation.sim.nodes();
    nodes
        .find_map(|(id, node)| match node {
            AnyNode::Phone(phone) => Some((id, &**phone)),
            _ => None,
        })
        .unwrap()
}

/// Whether everything is checked about the only phone, apart from packets.
fn is_checked(simulation: &Simulation) -> bool {
    let (id, _) = phone(simulation);
    !simulation.expected().unpredictable.contains(&id)
}

/// The same with these limits. They can be none.
fn limited(yaml: &str, limits: &str) -> String {
    let changed = yaml.lines().map(|line| {
        let line = if line.starts_with("limits:") {
            limits
        } else {
            line
        };
        format!("{line}\n")
    });
    changed.collect()
}

fn one(gnb: &str, cell: &str, steps: &str) -> String {
    format!("{ONE}{steps}")
        .replace("GNB", gnb)
        .replace("CELL", cell)
}

/// Each order at each of these milliseconds, for a phone that sleeps, rests or is connected. It has what it was told in
/// the end, and that is checked then.
fn tells(orders: &[(&str, Option<&[u8]>)], times: Range<u64>, step: usize, off: &str) {
    let mut seen = BTreeSet::new();
    let (mut checked, mut all) = (0, 0);
    for quiet in [
        "inactivity_timer: 1s",
        "rest_after: 1s",
        "inactivity_timer: 1h",
    ] {
        for cell in ["4ms", "8ms"] {
            for at in times.clone().step_by(step) {
                for (order, expected) in orders {
                    all += 1;
                    let steps = format!(
                        "  more: {{at: {at}ms, who: p, do: {order}}}\n  off: {{at: 10s, {off}who: west, do: switch_off}}\n"
                    );
                    let yaml = one(quiet, cell, &steps);
                    let (simulation, new) = is_right_from(&yaml, at.max(10_000) + 1);
                    // A phone asks only once to close a session, and nobody can say what comes of an order without a gNB.
                    let is_certain = !off.is_empty()
                        && !new.contains("not closed")
                        && hears_gnb_before(&yaml, at);
                    seen.extend(new);
                    if is_certain {
                        assert!(is_checked(&simulation), "{yaml}");
                        let expected = expected.map(<[u8]>::to_vec);
                        assert_eq!(sessions(&simulation), expected, "{yaml}");
                        checked += 1;
                    }
                }
            }
        }
    }
    for what in ["waits", "refused", "ping not sent"] {
        assert!(seen.contains(what), "{what}");
    }
    // Most can be checked.
    assert!(off.is_empty() || checked * 2 > all, "{checked} of {all}");
}

const ORDERS: [(&str, Option<&[u8]>); 5] = [
    ("open_session, session: 2", Some(&[1, 2])),
    ("close_session", Some(&[])),
    ("register", Some(&[])),
    ("deregister", None),
    ("ping", Some(&[1])),
];

/// The gNB is off for a moment, so the phone perhaps hears only that it is on again.
#[test]
fn an_order_around_a_short_absence_holds() {
    tells(&ORDERS, 9_960..10_140, 7, "for: 20ms, ");
}

#[test]
fn an_order_around_a_longer_absence_holds() {
    tells(&ORDERS, 9_960..10_140, 7, "for: 1500ms, ");
}

/// The gNB stays off, so nobody can say what the phone has in the end.
#[test]
fn an_order_around_an_absence_for_good_is_no_fault() {
    tells(&ORDERS, 9_960..10_140, 11, "");
}

/// The gNB refuses the session of a ping, because it lets its phones go.
#[test]
fn a_ping_whose_session_is_refused_is_excused() {
    let yaml = r#"
format: 2
seed: 795
network: {plmn: 999-70, slices: ["1"]}
phones: {}
capture: {interfaces: []}
gnbs: {west: {id: 000001/24, tracking_area: "000001", inactivity_timer: 1s}}
groups: {g: {count: 1, first_supi: imsi-999700000000001, gnbs: [west]}}
limits: {cell: {delay: 4ms}, links: {n2: {delay: 8ms}, sbi: {delay: 4ms}}}
stop: {at: 3min}
timeline:
  reg: {at: 1s, who: g, do: register}
  op: {at: 2s, who: g, do: open_session}
"#;
    for off in ["", "for: 300ms, "] {
        for at in 9_973..=9_980 {
            let yaml = format!(
                "{yaml}  x: {{at: {at}ms, who: g, do: ping}}\n  off: {{at: 10s, {off}who: west, do: switch_off}}\n"
            );
            let (_, seen) = is_right_from(&yaml, 10_001);
            assert!(seen.contains("ping not sent"), "{yaml}");
        }
    }
}

/// The gNB waits for a phone that does not answer, and turns another one away until then. What it says at last arrives after
/// it is on again, and does not count any more.
#[test]
fn a_late_refusal_keeps_no_phone_waiting() {
    let both = "phones:\n  p: {supi: imsi-999700000000001, gnb: west}\n  r: {supi: imsi-999700000000002, gnb: west}";
    for (cell, times) in [
        ("8ms", 15_085..=15_091),
        ("4ms", 15_093..=15_095),
        ("1ms", 15_098..=15_098),
    ] {
        for at in times {
            for (order, expected) in &ORDERS[..3] {
                let steps = format!(
                    "  both: {{at: 1s, who: r, do: register}}\n  two: {{at: 2s, who: r, do: open_session}}\n  gone: {{at: 8s, who: r, do: vanish}}\n  off: {{at: 10s, for: 2s, who: west, do: switch_off}}\n  more: {{at: {at}ms, who: p, do: {order}}}\n"
                );
                let yaml = one("rest_after: 1s", cell, &steps)
                    .replace("links: {n2: {delay: 2ms}, sbi: {delay: 1ms}}", "links: {}")
                    .replace("phones: {p: {supi: imsi-999700000000001, gnb: west}}", both);
                let mut soon = ready(&yaml);
                soon.sim.run_until(millis(15_400), &mut ());
                let (simulation, _) = is_right_from(&yaml, at + 1);
                assert!(is_checked(&simulation), "{yaml}");
                if *order != "register" {
                    // A registration that failed waits for T3511.
                    assert_eq!(sessions(&soon), sessions(&simulation), "{yaml}");
                }
                assert_eq!(
                    sessions(&simulation),
                    expected.map(<[u8]>::to_vec),
                    "{yaml}"
                );
            }
        }
    }
}

/// The request reaches a gNB that is off. The phone does not wait for an answer until T3517 is over.
#[test]
fn a_request_that_nobody_gets_is_repeated_at_once() {
    for (cell, times) in [("8ms", 9_993..=9_999), ("4ms", 9_997..=9_999)] {
        for at in times {
            for lasts in [20, 300, 1500] {
                let steps = format!(
                    "  off: {{at: 10s, for: {lasts}ms, who: west, do: switch_off}}\n  more: {{at: {at}ms, who: p, do: open_session, session: 2}}\n"
                );
                let yaml = one("inactivity_timer: 2s", cell, &steps);
                let mut simulation = ready(&yaml);
                simulation.sim.run_until(millis(10_200 + lasts), &mut ());
                assert_eq!(sessions(&simulation), Some(vec![1, 2]), "{yaml}");
                is_right_from(&yaml, 10_001);
            }
        }
    }
}

/// Another gNB takes the phone at once. It does not always have its session at once, but in the end.
#[test]
fn what_a_phone_was_told_follows_at_another_gnb() {
    for order in ["open_session, session: 2", "close_session"] {
        for at in 9_985..=9_999 {
            let yaml = format!(
                "{TWO}  x: {{at: {at}ms, who: g, do: {order}}}\n  off: {{at: 10s, who: west, do: switch_off}}\n"
            );
            let (simulation, seen) = is_right_from(&yaml, 10_001);
            if !seen.contains("not closed") {
                let expected: &[u8] = if order == "close_session" {
                    &[]
                } else {
                    &[1, 2]
                };
                assert!(is_checked(&simulation), "{yaml}");
                assert_eq!(sessions(&simulation).as_deref(), Some(expected), "{yaml}");
            }
        }
    }
}

/// Two orders that meet because the phone could not do the first one yet. Nobody can say what comes of them until it
/// registers again, and then everything is checked as always.
#[test]
fn orders_that_meet_are_open_until_the_phone_registers() {
    let orders = [
        "open_session, session: 2",
        "close_session",
        "network_close_session",
        "network_deregister",
        "deregister",
        "vanish, for: 300ms",
        "ping",
    ];
    let mut open = 0;
    for quiet in ["inactivity_timer: 1s", "inactivity_timer: 1h"] {
        for first in orders {
            for second in orders {
                for (one_at, two_at) in [(9_990, 10_030), (9_997, 10_110), (10_020, 10_045)] {
                    let steps = format!(
                        "  off: {{at: 10s, for: 50ms, who: west, do: switch_off}}\n  a: {{at: {one_at}ms, who: p, do: {first}}}\n  b: {{at: {two_at}ms, who: p, do: {second}}}\n"
                    );
                    let yaml = one(quiet, "4ms", &steps);
                    if Scenario::parse(&yaml).is_err() {
                        // Nobody can close a session twice, for example.
                        continue;
                    }
                    let (simulation, _) = is_right_from(&yaml, 10_111);
                    open += usize::from(!is_checked(&simulation));
                    let again = format!(
                        "{yaml}  again: {{at: 60s, who: p, do: register}}\n  then: {{at: 70s, who: p, do: open_session, session: 3}}\n"
                    );
                    let (simulation, _) = is_right_from(&again, 71_000);
                    // One that is not registered has not looked for its gNB since.
                    assert!(
                        is_checked(&simulation) || !hears_gnb_before(&again, 60_000),
                        "{again}"
                    );
                    assert_eq!(sessions(&simulation), Some(vec![3]), "{again}");
                }
            }
        }
    }
    assert!(open > 0);
}

/// Without that, a phone that lost its gNB is checked as soon as it says that it has nothing left to do.
#[test]
fn a_phone_that_is_done_is_checked() {
    let steps = "  off: {at: 10s, for: 50ms, who: west, do: switch_off}\n  more: {at: 9990ms, who: p, do: open_session, session: 2}\n";
    let mut simulation = ready(&one("inactivity_timer: 1s", "4ms", steps));
    let mut wrong = BTreeSet::new();
    for end in (10_005..12_000).step_by(5) {
        simulation.sim.run_until(millis(end), &mut ());
        let (id, phone) = phone(&simulation);
        let is_busy = phone.is_busy();
        // Somebody wants more than the phone has.
        let mut spoilt = simulation.clone();
        spoilt
            .sim
            .hook_mut()
            .expected
            .sessions
            .insert((id, session(3)));
        let problems = spoilt.outcome().1;
        assert!(problems.is_empty() || !is_busy, "{end}: {problems:?}");
        wrong.extend(problems);
    }
    assert_eq!(wrong, ["p does not have data session 3".to_owned()].into());
}

/// A phone that is still not done after 30 seconds never will be.
#[test]
fn a_phone_that_never_gets_done_is_wrong() {
    let steps = "  off: {at: 10s, for: 50ms, who: west, do: switch_off}\n  more: {at: 9990ms, who: p, do: open_session, session: 2}\n  deaf: {at: 10020ms, who: {interface: sbi, to: smf}, do: drop}\n";
    let yaml = one("inactivity_timer: 1s", "4ms", steps);
    let mut simulation = ready(&yaml);
    simulation.sim.run_until(millis(39_000), &mut ());
    assert!(phone(&simulation).1.is_busy());
    assert_eq!(simulation.outcome().1, [""; 0]);
    simulation.sim.run_until(millis(41_000), &mut ());
    assert!(phone(&simulation).1.is_busy());
    assert_eq!(simulation.outcome().1, ["p does not have data session 2"]);
}

/// What the phone could not do yet can still meet what it is told seconds later.
#[test]
fn an_order_meets_what_is_not_done() {
    for [first, second] in [
        ["open_session, session: 2", "close_session, session: 2"],
        ["close_session", "open_session"],
    ] {
        for first_at in [9_994, 10_027] {
            for second_at in [10_091, 10_200, 12_000, 15_000] {
                for lasts in [120, 5_000] {
                    let steps = format!(
                        "  off: {{at: 10s, for: {lasts}ms, who: west, do: switch_off}}\n  a: {{at: {first_at}ms, who: p, do: {first}}}\n  b: {{at: {second_at}ms, who: p, do: {second}}}\n"
                    );
                    for quiet in ["inactivity_timer: 1s", "inactivity_timer: 1h"] {
                        let yaml = one(quiet, "4ms", &steps);
                        is_right_from(&yaml, second_at + 1);
                        is_right_from(&limited(&yaml, ""), second_at + 1);
                    }
                }
            }
        }
    }
}

/// The network removes the phone or ends its session while the gNB lets the phone go. The phone may hear of it only when it
/// wants something again.
#[test]
fn what_the_network_ends_then_is_open() {
    for (order, later) in [
        ("network_deregister", "close_session"),
        ("network_close_session", "open_session, session: 2"),
    ] {
        for at in 9_990..=10_030 {
            let steps = format!(
                "  off: {{at: 10s, for: 20ms, who: west, do: switch_off}}\n  less: {{at: {at}ms, who: p, do: {order}}}\n  later: {{at: 20s, who: p, do: {later}}}\n"
            );
            let yaml = one("inactivity_timer: 1h", "4ms", &steps);
            let limits = "limits: {links: {n2: {delay: 20ms}, n4: {delay: 20ms}}}";
            is_right_from(&limited(&yaml, limits), at + 1);
        }
    }
}

/// The phone was turned away and could not send its ping yet. When it vanishes, it forgets that.
#[test]
fn a_ping_of_a_phone_that_vanishes_is_excused() {
    for at in [10_030, 10_060, 10_090] {
        let steps = format!(
            "  off: {{at: 10s, for: 50ms, who: west, do: switch_off}}\n  ping: {{at: 10020ms, who: p, do: ping}}\n  gone: {{at: {at}ms, for: 300ms, who: p, do: vanish}}\n"
        );
        let yaml = one("inactivity_timer: 1h", "4ms", &steps);
        is_right_from(&limited(&yaml, ""), at + 1);
    }
}

/// The phone comes from another gNB during the goodbye, and is let go as soon as it has arrived.
#[test]
fn a_ping_of_a_phone_that_arrives_then_is_excused() {
    let limits = "limits: {cell: {delay: 20ms}, links: {n2: {delay: 20ms}, sbi: {delay: 4ms}, n3: {delay: 2ms}, n4: {delay: 2ms}, xn: {delay: 8ms}}}";
    let yaml = TWO
        .replace("seed: 346", "seed: 32890")
        .replace("inactivity_timer: 1s, ", "")
        .replace(
            "[{x: 50, y: 30}, {x: 350, y: 30}]",
            "[{x: 199, y: 30}, {x: 201, y: 30}]",
        );
    let yaml = limited(&yaml, limits);
    for at in 10_060..=10_120 {
        let yaml = format!(
            "{yaml}  h: {{at: 9976ms, who: g, do: hand_over, to: east}}\n  w: {{at: 10s, for: 300ms, who: east, do: switch_off}}\n  x: {{at: {at}ms, who: g, do: ping}}\n"
        );
        is_right_from(&yaml, at + 1);
    }
}
