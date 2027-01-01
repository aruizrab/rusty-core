//! gNBs that send weaker for a while, and phones that are too far away.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_gnb::{self as gnb, Uplink};
use rusty_core_node::{EventKind, FaultEffect, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

/// One phone stays 100 m from the gNB in the west, and may use both.
const TWO: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 400, y: 0}}
phones: {}
groups:
  one: {count: 1, first_supi: imsi-999700000000001, gnbs: GNBS, area: {from: {x: 100, y: 0}, to: {x: 100, y: 0}}, open_session_after: 1s}
capture: {interfaces: []}
stop: {at: 60s}
timeline:
  join: {at: 1s, who: one, do: register}
"#;

/// What the phone reports, and the levels of its gNB in hundredths of dBm. Times are in milliseconds.
#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    said: Vec<(u128, &'static str)>,
    levels: BTreeMap<u128, (String, i32)>,
    /// How often phones told a gNB that they are not there any more.
    ends: usize,
    /// How each gNB was told to change.
    changes: Vec<(u128, u16, Duration)>,
    /// What the phone could not do without an excuse, which makes a dataset invalid.
    unable: Vec<(u128, String)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let at = event.time.since(Time::ZERO).as_millis();
        let said = match &event.kind {
            EventKind::Sent { message, .. } => {
                let is_end = matches!(message.with_keys(), Message::Uplink(Uplink::Silence));
                self.ends += usize::from(is_end);
                return;
            }
            EventKind::Fault {
                effect: FaultEffect::Weakened { by, over },
                ..
            } => return self.changes.push((at, *by, *over)),
            EventKind::Reported(Event::Phone(
                undone @ (ue::Event::PingNotSent { .. }
                | ue::Event::SessionNotOpened { .. }
                | ue::Event::SessionNotClosed { .. }
                | ue::Event::NothingToLeave),
            )) => {
                if !event.is_excused {
                    self.unable.push((at, format!("{undone:?}")));
                }
                return;
            }
            EventKind::Reported(Event::Phone(event)) => match event {
                ue::Event::Measured { gnb, rsrp, .. } => {
                    let level = (self.names[gnb].clone(), rsrp.hundredths());
                    self.levels.insert(at, level);
                    return;
                }
                ue::Event::Registered { .. } => "registered",
                ue::Event::HandedOver { .. } => "handed over",
                ue::Event::RadioLinkFailed { .. } => "link failed",
                ue::Event::NoCell => "no cell",
                ue::Event::CellFound { .. } => "cell found",
                ue::Event::PingAnswered { .. } => "answered",
                ue::Event::Rests => "rests",
                ue::Event::Resumed => "resumed",
                ue::Event::NotResumed => "not resumed",
                ue::Event::Unexpected { .. } => "unexpected",
                ue::Event::NotHeard => "not heard",
                ue::Event::UsesSecondGnb { .. } => "uses two",
                ue::Event::LostSecondGnb => "lost second",
                _ => return,
            },
            EventKind::Reported(Event::Gnb(gnb::Event::HandoverNotStarted { why, .. })) => {
                assert_eq!(*why, gnb::WhyNoHandover::NotHeard);
                "not started"
            }
            EventKind::Reported(Event::Gnb(gnb::Event::Unexpected { .. })) => "gnb wonders",
            EventKind::Reported(Event::Gnb(gnb::Event::PhoneReleased {
                reason: gnb::ReleaseReason::PhoneSilent,
                ..
            })) => "let go",
            _ => return,
        };
        self.said.push((at, said));
    }
}

impl Log {
    /// How much weaker the gNB of the phone is than at two seconds.
    fn weaker(&self, at: u128) -> i32 {
        let (first, usual) = &self.levels[&2000];
        let (gnb, level) = &self.levels[&at];
        assert_eq!(gnb, first);
        usual - level
    }
}

/// Runs until the end. What the steps expect has to be true then.
fn run(gnbs: &str, steps: &[&str]) -> (Simulation, Log) {
    let steps = steps.join("\n  ");
    run_all(&format!("{}  {steps}\n", TWO.replacen("GNBS", gnbs, 1)))
}

fn start(yaml: &str) -> (Simulation, Log) {
    let simulation = Simulation::new(&Scenario::parse(yaml).unwrap()).unwrap();
    let names = simulation.names.clone();
    let log = Log {
        names,
        ..Log::default()
    };
    (simulation, log)
}

fn run_all(yaml: &str) -> (Simulation, Log) {
    let (mut simulation, mut log) = start(yaml);
    let end = Time::ZERO.after(Duration::from_secs(100));
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
    assert_eq!(simulation.wrong_steps(), [""; 0], "{yaml}");
    assert_eq!(log.unable, [], "{yaml}");
    (simulation, log)
}

fn gnb_of_phone(simulation: &Simulation) -> &str {
    let mut phones = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone.gnb()),
        _ => None,
    });
    &simulation.names[&phones.next().unwrap()]
}

#[test]
fn a_phone_goes_to_another_gnb_and_back() {
    let steps = ["ice: {at: 10s, for: 20s, who: west, do: weaken, by: 60}"];
    let (simulation, log) = run("[west, east]", &steps);
    let expected = [
        (1000, "registered"),
        // After 320 ms, at the next measurement.
        (10_400, "handed over"),
        (30_400, "handed over"),
    ];
    assert_eq!(log.said, expected);
    assert_eq!(gnb_of_phone(&simulation), "west");
    let at_once = Duration::ZERO;
    let changes = [(10_000, 6000, at_once), (30_000, 0, at_once)];
    assert_eq!(log.changes, changes);
}

#[test]
fn a_phone_without_another_gnb_waits() {
    let steps = [
        "ice: {at: 10s, for: 20s, who: west, do: weaken, by: 80}",
        "old: {at: 20s, who: one, do: ping}",
        "ping: {at: 29s, who: one, do: ping}",
    ];
    let (simulation, log) = run("[west]", &steps);
    // The phone answers for its pings, although it was away.
    let expected = simulation.expected();
    assert!(expected.unpredictable.is_empty() && expected.uncounted_pings.is_empty());
    // The first ping has waited for too long.
    let expected = [
        (1000, "registered"),
        (11_000, "link failed"),
        (11_000, "no cell"),
        (16_000, "let go"),
        (30_000, "cell found"),
        (30_000, "answered"),
    ];
    assert_eq!(log.said, expected);
}

/// The phone notices it only after a while, and uses its connection until then.
/// It chooses its gNB by itself, and has no link that can fail.
#[test]
fn a_phone_that_rests_goes_elsewhere_or_waits() {
    let ice = "ice: {at: 10s, for: 20s, who: west, do: weaken, by: 80}";
    let after = "ping: {at: 40s, who: one, do: ping}";
    let rests = r#"tracking_area: "000001", rest_after: 2s"#;
    let run_with = |gnbs: &str, steps: &[&str]| {
        let yaml = TWO.replacen("GNBS", gnbs, 1);
        let yaml = yaml.replace(r#"tracking_area: "000001""#, rests);
        let (_, log) = run_all(&format!("{yaml}  {}\n", steps.join("\n  ")));
        log.said
    };
    // It may rest at the other gNB too, so it tells nobody that it is there, and goes on there.
    let expected = [
        (1000, "registered"),
        (4000, "rests"),
        (20_000, "resumed"),
        (20_000, "answered"),
        (22_000, "rests"),
    ];
    let meanwhile = "ping: {at: 20s, who: one, do: ping}";
    assert_eq!(run_with("[west, east]", &[ice, meanwhile]), expected);

    let expected = [
        (1000, "registered"),
        (4000, "rests"),
        (10_000, "no cell"),
        (30_000, "cell found"),
        (40_000, "resumed"),
        (40_000, "answered"),
        (42_000, "rests"),
    ];
    assert_eq!(run_with("[west]", &[ice, after]), expected);

    // It asks nobody to come back while it hears nobody, and gives up after two seconds.
    let expected = [
        (1000, "registered"),
        (4000, "rests"),
        (10_000, "no cell"),
        (22_000, "not resumed"),
        (30_000, "cell found"),
        (30_000, "registered"),
        // The early ping is too old by then. Without anything to send, the phone has no connection that could rest.
        (40_000, "answered"),
        (42_000, "rests"),
    ];
    let steps = [ice, "early: {at: 20s, who: one, do: ping}", after];
    assert_eq!(run_with("[west]", &steps), expected);
}

#[test]
fn nobody_is_handed_over_to_a_gnb_that_is_too_weak() {
    let steps = [
        "ice: {at: 5s, for: 10s, who: east, do: weaken, by: 80}",
        "early: {at: 7s, who: one, do: hand_over, to: east}",
        "later: {at: 17s, who: one, do: hand_over, to: east}",
    ];
    let (_, log) = run("[west, east]", &steps);
    let after: Vec<_> = log.said.iter().skip(1).take(2).copied().collect();
    assert_eq!(after, [(7000, "not started"), (17_000, "handed over")]);
}

#[test]
fn a_gnb_that_is_on_again_but_too_weak_is_no_network() {
    let steps = [
        "ice: {at: 3s, who: west, do: weaken, by: 80}",
        "off: {at: 6s, for: 5s, who: west, do: fail}",
        "thaw: {at: 20s, who: west, do: weaken, by: 0}",
    ];
    let (_, log) = run("[west]", &steps);
    let found: Vec<_> = (log.said.iter())
        .filter(|(_, said)| said.contains("cell"))
        .collect();
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0].1, "no cell");
    assert!(found[1].0 >= 20_000, "{found:?}");
}

/// Such a mistake in the file must not go unnoticed.
#[test]
fn a_phone_that_never_has_a_network_fails_the_run() {
    let far = TWO.replacen("GNBS", "[west, east]", 1);
    let far = far.replace("x: 100,", "x: 50000,");
    let wrong = |yaml: &str| {
        let (mut simulation, mut log) = start(yaml);
        let end = Time::ZERO.after(Duration::from_secs(60));
        simulation.sim.run_until(end, &mut log);
        assert_eq!(log.said, [(1000, "no cell")]);
        simulation.outcome().1
    };
    let failed = wrong(&far);
    let expected = ["one-1 never had a network, because it heard no gNB that it may use"];
    assert_eq!(failed, expected);
    let ice = "  ice: {at: 5s, who: west, do: weaken, by: 1}\n";
    // Nobody can blame the run for it then, but its last line says it.
    assert_eq!(wrong(&format!("{far}{ice}")), failed);
    for leaves in ["switch_off", "deregister", "vanish"] {
        let off = format!("  off: {{at: 20s, who: one, do: {leaves}}}\n");
        assert_eq!(wrong(&format!("{far}{off}")), expected, "{leaves}");
        // Also if the orders meet.
        let off = off.replacen("20s", "7s", 1);
        let slow = far.replacen("\ngnbs:", SLOW, 1);
        assert_eq!(wrong(&format!("{slow}{off}")), expected, "{leaves}");
    }
}

/// Only one that never has a network is wrong.
#[test]
fn a_phone_may_leave_while_it_hears_no_gnb() {
    let off = "off: {at: 20s, who: one, do: switch_off}";
    let ice = "ice: {at: 10s, who: west, do: weaken, by: 80}";
    run("[west]", &[ice, off]);
    let late = [
        "early: {at: 500ms, for: 30s, who: west, do: weaken, by: 80}",
        off,
        "again: {at: 40s, who: one, do: register}",
        "end: {at: 50s, who: one, do: deregister}",
    ];
    run("[west]", &late);
    // Nor one that hears a gNB, but leaves before it can use it.
    let left = [
        "off: {at: 1s, who: one, do: switch_off}",
        "ice: {at: 5s, who: west, do: weaken, by: 80}",
    ];
    run("[west]", &left[..1]);
    run("[west]", &left);
    // Nor one that loses the gNB while it registers.
    let cut = ["ice: {at: 1500ms, who: west, do: weaken, by: 80}", off];
    for steps in [&cut[..1], &cut[..]] {
        let yaml = TWO.replacen("GNBS", "[west]", 1);
        let yaml = yaml.replacen("\ngnbs:", SLOW, 1);
        let (_, log) = run_all(&format!("{yaml}  {}\n", steps.join("\n  ")));
        assert!(!log.said.iter().any(|(_, said)| *said == "registered"));
    }
    // Nor one that its gNB turned away, because the core did not know the gNB yet.
    let slow = TWO
        .replacen("GNBS", "[west]", 1)
        .replacen("\ngnbs:", SLOW, 1);
    let yaml = slow.replacen("join: {at: 1s", "join: {at: 0s", 1);
    assert_ne!(yaml, slow);
    run_all(&format!(
        "{yaml}  ice: {{at: 2s, who: west, do: weaken, by: 80}}\n"
    ));
    // Nor one of which the gNB has heard nothing when the run ends.
    let (mut simulation, mut log) = start(&slow);
    let end = Time::ZERO.after(Duration::from_millis(1050));
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, [""; 0]);
    // Nor one that the core would refuse.
    let yaml = TWO.replacen("GNBS", "[west], subscription: unknown", 1);
    run_all(&format!("{yaml}  {}\n  {off}\n", late[0]));
}

/// It lost its gNB while it registered, and may try again only ten seconds later, after the end.
#[test]
fn a_phone_that_still_waits_to_register_is_not_wrong() {
    let yaml = TWO
        .replacen("GNBS", "[west]", 1)
        .replacen("\ngnbs:", SLOW, 1);
    let yaml = yaml.replacen("urban_macro", "urban_macro, lowest_level: -95", 1);
    let yaml = yaml.replacen(
        "x: 100, y: 0}, to: {x: 100,",
        "x: 3000, y: 0}, to: {x: 3000,",
        1,
    );
    let home = "home: {at: 10s, who: one, do: move, to: {x: 100, y: 0}, speed: 500km/h}";
    let (mut simulation, mut log) = start(&format!("{yaml}  {home}\n"));
    let mut wrong_at = |second| {
        let end = Time::ZERO.after(Duration::from_secs(second));
        simulation.sim.run_until(end, &mut log);
        let is_registered = log.said.iter().any(|(_, said)| *said == "registered");
        (is_registered, simulation.outcome().1)
    };
    assert_eq!(wrong_at(39), (false, vec![]));
    assert_eq!(wrong_at(60), (true, vec![]));
}

/// What is wrong with it then has nothing to do with its absence.
#[test]
fn a_phone_that_is_registered_again_is_judged_at_once() {
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let steps = "  ice: {at: 10s, for: 2s, who: west, do: weaken, by: 80}
  core: {at: 20s, who: amf, do: restart}\n";
    let (mut simulation, mut log) = start(&format!("{yaml}{steps}"));
    let end = Time::ZERO.after(Duration::from_secs(22));
    simulation.sim.run_until(end, &mut log);
    assert!(log.said.iter().any(|(_, said)| *said == "cell found"));
    let expected = [
        "one-1 is not registered in the core any more",
        "one-1 does not have data session 1",
    ];
    assert_eq!(simulation.outcome().1, expected);
}

/// Its gNB called it while it was away, and releases its session in the moment in which it comes back with the ping.
#[test]
fn a_ping_shortly_after_an_absence_may_get_lost() {
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let yaml = yaml.replacen(
        "slices: [\"1\"]",
        "slices: [\"1\"], session_inactivity_timer: 2s",
        1,
    );
    let yaml = yaml.replacen("{id: 000001/24", "{rest_after: 1s, id: 000001/24", 1);
    let yaml = yaml.replacen("urban_macro", "urban_macro, lowest_level: -105", 1);
    let yaml = yaml.replacen(
        "x: 100, y: 0}, to: {x: 100,",
        "x: 300, y: 0}, to: {x: 300,",
        1,
    );
    let run = |at: &str| {
        run_all(&format!(
            "{yaml}  out: {{at: 3200ms, who: one, do: move, to: {{x: 500, y: 0}}, speed: 500km/h}}
  back: {{at: 4300ms, who: one, do: move, to: {{x: 300, y: 0}}, speed: 500km/h}}
  ping: {{at: {at}, who: one, do: ping}}\n"
        ))
    };
    let (simulation, log) = run("6s");
    assert!(log.said.iter().any(|(_, said)| *said == "no cell"));
    assert!(!log.said.iter().any(|(_, said)| *said == "answered"));
    assert!(simulation.expected().uncounted_pings.is_empty());
}

/// The phone rests and goes to a gNB without a link to the one before, which loses some answers. That fails the run, also
/// if the phone is out of range long after or long before.
#[test]
fn being_away_excuses_only_the_pings_of_that_time() {
    let area = "tracking_area: \"000001\"";
    let yaml = TWO
        .replacen("GNBS", "[west, east]", 1)
        .replacen("60s", "250s", 1);
    let yaml = yaml.replacen(area, &format!("{area}, xn: []"), 1);
    let yaml = yaml.replace(area, &format!("{area}, rest_after: 1s"));
    let yaml = yaml.replacen("x: 400", "x: 800", 1);
    let walk = "mobility: {model: path, speed: 300km/h}, points: [{x: 300, y: 0}, {x: 500, y: 0}]";
    let place = "area: {from: {x: 100, y: 0}, to: {x: 100, y: 0}}";
    let yaml = yaml.replacen(place, walk, 1);
    let away = |at| {
        format!(
            "  away: {{at: {at}s, who: one, do: move, to: {{x: 9000, y: 0}}, speed: 500km/h}}\n"
        )
    };
    let some = |at, times| {
        format!("  pings: {{at: {at}s, who: one, do: ping, every: 1s, times: {times}}}\n")
    };
    let pings = |at| some(at, 20);
    let home = format!("  home: {{at: 100s, who: one, do: move, {walk}}}\n");
    let outcome = |steps: &str| {
        let (mut simulation, mut log) = start(&format!("{yaml}{steps}"));
        let end = Time::ZERO.after(Duration::from_secs(250));
        simulation.sim.run_until(end, &mut log);
        let was_away = log.said.iter().any(|(_, said)| *said == "no cell");
        assert_eq!(was_away, steps.contains("away"));
        simulation.outcome().1
    };
    let lost = outcome(&pings(4));
    assert_eq!(lost.len(), 1, "{lost:?}");
    assert!(lost[0].ends_with("of 20 answers to its pings"), "{lost:?}");
    assert_eq!(outcome(&format!("{}{}", pings(4), away(40))), lost);
    // It last heard no gNB at 190.6 s. Ten seconds later, a lost ping counts again.
    let after = outcome(&format!("{}{home}{}", away(30), some(201, 3)));
    assert_eq!(after, ["one-1 has 2 of 3 answers to its pings"]);
    // What was under way while it was away is another matter.
    let meanwhile = outcome(&format!("{}{home}{}", away(30), pings(60)));
    assert_eq!(meanwhile, [""; 0]);
}

/// Its sessions go back to the first one. A step cannot have it use the weak one again.
#[test]
fn a_phone_loses_a_second_gnb_that_gets_too_weak() {
    let yaml = TWO.replacen("GNBS", "[west, east], two_gnbs: 100%", 1);
    let yaml = yaml.replacen(
        "urban_macro",
        "urban_macro, second_gnb: {automatic: false}",
        1,
    );
    let yaml = yaml.replacen(
        "open_session_after: 1s",
        &format!("open_session_after: 1s{TRAFFIC}"),
        1,
    );
    let (simulation, log) = run_all(&format!(
        "{yaml}  more: {{at: 5s, who: one, do: add_second_gnb, to: east}}
  ice: {{at: 10s, who: east, do: weaken, by: 80}}
  pings: {{at: 11s, who: one, do: ping, every: 1s, times: 20}}
  again: {{at: 35s, who: one, do: add_second_gnb, to: east}}\n"
    ));
    let said = log.said.iter().filter(|(_, said)| *said != "answered");
    let said: Vec<_> = said.copied().collect();
    let expected = [
        (1000, "registered"),
        (5000, "uses two"),
        (10_000, "lost second"),
    ];
    assert_eq!(said, expected);
    let mut phones = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone),
        _ => None,
    });
    assert_eq!(phones.next().unwrap().second_gnb(), None);
}

#[test]
fn a_short_dip_does_no_harm() {
    let steps = ["ice: {at: 10s, for: 900ms, who: west, do: weaken, by: 80}"];
    let (_, log) = run("[west]", &steps);
    assert_eq!(log.said, [(1000, "registered")]);
}

#[test]
fn a_gnb_gets_weaker_little_by_little() {
    let steps = ["ice: {at: 10s, for: 20s, who: west, do: weaken, by: 20, ramp: 4s}"];
    let (_, log) = run("[west]", &steps);
    let found = [
        9800, 10_000, 11_000, 13_000, 14_000, 29_800, 31_000, 33_000, 34_000, 50_000,
    ];
    let found = found.map(|at| log.weaker(at));
    assert_eq!(found, [0, 0, 500, 1500, 2000, 2000, 1500, 500, 0, 0]);
}

/// It goes on from the level that the gNB has by then, and the end of the older step does nothing.
#[test]
fn the_newest_step_counts() {
    let steps = [
        "a: {at: 10s, for: 5s, who: west, do: weaken, by: 20, ramp: 4s}",
        "b: {at: 12s, who: west, do: weaken, by: 30, ramp: 2s}",
        "c: {at: 40s, who: west, do: weaken, by: 0}",
    ];
    let (_, log) = run("[west]", &steps);
    let found = [12_000, 13_000, 14_000, 20_000, 39_800, 40_000, 59_800];
    let found = found.map(|at| log.weaker(at));
    assert_eq!(found, [1000, 2000, 3000, 3000, 3000, 0, 0]);
}

#[test]
fn a_restart_does_not_repair_an_antenna() {
    let steps = [
        "ice: {at: 10s, who: west, do: weaken, by: 10}",
        "again: {at: 20s, for: 5s, who: west, do: fail}",
    ];
    let (_, log) = run("[west]", &steps);
    assert_eq!([19_800, 50_000].map(|at| log.weaker(at)), [1000; 2]);
}

/// The seed draws a new number for each round.
#[test]
fn rounds_differ() {
    let steps =
        ["ice: {at: 10s, for: 2s, who: west, do: weaken, by: {from: 5, to: 15}, every: 10s}"];
    let (_, log) = run("[west]", &steps);
    let drawn = log
        .changes
        .iter()
        .map(|(_, by, _)| *by)
        .filter(|by| *by > 0);
    let mut drawn: Vec<_> = drawn.collect();
    assert_eq!(drawn.len(), 5);
    assert!(drawn.iter().all(|by| (500..1500).contains(by)), "{drawn:?}");
    drawn.sort_unstable();
    drawn.dedup();
    assert_eq!(drawn.len(), 5);
}

/// It registers as soon as it gets there.
#[test]
fn a_phone_that_is_too_far_away_has_no_network() {
    let yaml = TWO.replacen("GNBS", "[west]", 1).replacen(
        "{x: 100, y: 0}, to: {x: 100, y: 0}",
        "{x: 50000, y: 0}, to: {x: 50000, y: 0}",
        1,
    );
    let steps = "  home: {at: 20s, who: one, do: move, to: {x: 100, y: 0}, speed: 500km/h}\n";
    let yaml = yaml.replacen("50000", "3000", 2);
    let (_, log) = run_all(&format!("{yaml}{steps}"));
    let said = log.said.iter().map(|(_, said)| *said);
    assert_eq!(
        said.collect::<Vec<_>>(),
        ["no cell", "cell found", "registered"]
    );
    // With a lower limit, it is there from the start.
    let yaml = yaml.replacen(
        "{environment: urban_macro}",
        "{environment: urban_macro, lowest_level: -140}",
        1,
    );
    let yaml = yaml.replacen("3000", "1000", 2);
    let (_, log) = run_all(&yaml);
    assert_eq!(log.said, [(1000, "registered")]);
}

/// `one` leaves the only gNB at ten seconds and hears nothing any more a few seconds later. It is back at 45
/// seconds, if at all. No step disturbs the network, so whatever `outcome` says about it would be wrong.
fn walk(group: &str, steps: &[&str], comes_back: bool) -> Log {
    let yaml = TWO.replacen("GNBS", "[west]", 1).replacen(
        "{environment: urban_macro}",
        "{environment: urban_macro, lowest_level: -90}",
        1,
    );
    let (rests, more) = group.split_at(if group.starts_with(RESTS) {
        RESTS.len()
    } else {
        0
    });
    let area = "tracking_area: \"000001\"";
    let yaml = yaml.replacen(area, &format!("{area}{rests}"), 1);
    let open = "open_session_after: 1s";
    let yaml = yaml.replacen(open, &format!("{open}{more}"), 1);
    let mut steps = steps.to_vec();
    steps.push("away: {at: 10s, who: one, do: move, to: {x: 1800, y: 0}, speed: 500km/h}");
    if comes_back {
        steps.push("home: {at: 35s, who: one, do: move, to: {x: 100, y: 0}, speed: 500km/h}");
    }
    run_all(&format!("{yaml}  {}\n", steps.join("\n  "))).1
}

/// The gNB finds out for itself, five seconds after the phone gave up. Until then, it sends what comes from the core.
#[test]
fn a_gnb_does_not_know_at_once_that_a_phone_is_away() {
    let steps = [
        "ice: {at: 10s, who: west, do: weaken, by: 80}",
        "gone: {at: 13s, who: one, do: network_deregister}",
    ];
    let (_, log) = run("[west]", &steps);
    let expected = [
        (1000, "registered"),
        (11_000, "link failed"),
        (11_000, "no cell"),
        (13_000, "not heard"),
    ];
    assert_eq!(log.said[..4], expected, "{:?}", log.said);
    assert_eq!(log.said.last(), Some(&(16_000, "let go")));
}

/// What it wanted meanwhile gets lost, and nobody expects anything else.
#[test]
fn a_phone_that_was_away_goes_on() {
    let seldom = format!("{RESTS}{}", TRAFFIC.replace("1s", "5s"));
    for group in ["", RESTS, TRAFFIC, &seldom] {
        for comes_back in [false, true] {
            let log = walk(
                group,
                &["pings: {at: 8s, who: one, do: ping, every: 700ms, times: 60}"],
                comes_back,
            );
            let has = |what: &str| log.said.iter().any(|(_, said)| *said == what);
            assert!(has("no cell"), "{group}");
            assert_eq!(has("cell found"), comes_back, "{group}");
        }
    }
}

/// The core may still look for the phone where it was, or take it for connected. So the phone does not hear at once what
/// the network ends, although it hears its gNB.
#[test]
fn nobody_blames_a_phone_for_what_it_misses_after_it_was_away() {
    let seldom = "traffic: {news: {every: 9s, downlink: {packets: 1, octets: 500}}}";
    let start = TWO.replacen("GNBS", "[west]", 1).replacen("60s", "100s", 1);
    let start = start.replacen(
        "open_session_after: 1s",
        &format!("open_session_after: 1s, {seldom}"),
        1,
    );
    let area = "tracking_area: \"000001\"";
    let resting = start.replace(area, &format!("{area}, rest_after: 1s"));
    let cases = [
        (
            &start,
            1500,
            36,
            "gone: {at: 42s, who: one, do: network_deregister}",
        ),
        (
            &resting,
            3000,
            31,
            "gone: {at: 51s, who: one, do: network_close_session}",
        ),
        // It rests all the time, so only its traffic shows that it was away.
        (&resting, 1500, 99, ""),
    ];
    for (yaml, to, back, gone) in cases {
        run_all(&format!(
            "{yaml}  away: {{at: 10s, who: one, do: move, to: {{x: {to}, y: 0}}, speed: 350km/h}}
  home: {{at: {back}s, who: one, do: move, to: {{x: 100, y: 0}}, speed: 350km/h}}\n  {gone}\n"
        ));
    }
}

/// It opens a data session while it hears nothing for a moment, and has it until it leaves. The host sends on.
#[test]
fn nobody_counts_the_traffic_that_a_phone_asked_for_while_it_heard_nothing() {
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let yaml = yaml.replacen(
        "open_session_after: 1s",
        &format!("open_session_after: 9200ms{TRAFFIC}"),
        1,
    );
    let (_, log) = run_all(&format!(
        "{yaml}  ice: {{at: 10s, for: 500ms, who: west, do: weaken, by: 80}}
  leave: {{at: 20s, who: one, do: deregister}}\n"
    ));
    assert!(!log.said.iter().any(|(_, said)| *said == "link failed"));
}

/// It lost its connection to the one in the west, so some of its traffic can be lost.
#[test]
fn nobody_counts_the_traffic_of_a_phone_that_lost_its_link() {
    let yaml = TWO.replacen("GNBS", "[west, east]", 1);
    let yaml = yaml.replacen(
        "open_session_after: 1s",
        &format!("open_session_after: 1s{TRAFFIC}"),
        1,
    );
    let ice = "  ice: {at: 10s, who: west, do: weaken, by: 100}\n";
    for (steps, is_counted) in [("", true), (ice, false)] {
        // Without handovers, it goes there only once the link failed.
        let yaml = yaml.replacen(
            "{environment: urban_macro}",
            "{environment: urban_macro, handover: {time_to_trigger: 5s}}",
            1,
        );
        let (simulation, log) = run_all(&format!("{yaml}{steps}"));
        let said: Vec<_> = log.said.iter().map(|(_, said)| *said).collect();
        assert_eq!(said.contains(&"link failed"), !is_counted, "{said:?}");
        assert!(!said.contains(&"no cell"), "{said:?}");
        assert_eq!(
            simulation.expected().uncounted_traffic.is_empty(),
            is_counted
        );
    }
}

/// The core gives it up after about an hour without a sign of it, and nobody blames the phone.
#[test]
fn a_phone_can_be_away_for_hours() {
    let yaml = TWO.replacen("GNBS", "[west]", 1).replacen("60s", "3h", 1);
    let away = "  away: {at: 10s, who: one, do: move, to: {x: 9000, y: 0}, speed: 500km/h}\n";
    let (mut simulation, mut log) = start(&format!("{yaml}{away}"));
    let end = Time::ZERO.after(Duration::from_hours(3));
    simulation.sim.run_until(end, &mut log);
    let (totals, failed) = simulation.outcome();
    assert_eq!(failed, [""; 0]);
    let totals = totals.to_string();
    assert!(totals.contains("0 of 1 phones registered"), "{totals}");
}

/// The network cannot end what it does not know yet.
#[test]
fn a_phone_that_had_no_network_yet_still_registers() {
    let far = "{x: 3000, y: 0}, to: {x: 3000, y: 0}";
    let yaml =
        (TWO.replacen("GNBS", "[west]", 1)).replacen("{x: 100, y: 0}, to: {x: 100, y: 0}", far, 1);
    for order in ["network_deregister", "network_close_session"] {
        let steps = format!(
            "  no: {{at: 10s, who: one, do: {order}}}\n  home: {{at: 20s, who: one, do: move, to: {{x: 100, y: 0}}, speed: 500km/h}}\n"
        );
        let (_, log) = run_all(&format!("{yaml}{steps}"));
        assert_eq!(log.said.last().unwrap().1, "registered");
    }
}

const RESTS: &str = r", rest_after: 2s";
/// Packets that come without being asked for, so that some do when the phone is away already.
const TRAFFIC: &str = ", traffic: {news: {every: 1s, downlink: {packets: 5, octets: 500}}}";

#[test]
fn nobody_blames_a_phone_for_what_happens_while_it_is_away() {
    let again = "again: {at: 28s, who: one, do: register}";
    for group in ["", RESTS, TRAFFIC] {
        for order in [
            "do: register",
            "do: deregister",
            "do: switch_off",
            "do: network_deregister",
            "do: open_session, session: 2",
            "do: close_session, session: 1",
            "do: network_close_session, session: 1",
            "do: ping",
            "do: vanish",
        ] {
            for comes_back in [false, true] {
                for at in ["9900ms", "13s", "17s", "25s"] {
                    let order = format!("order: {{at: {at}, who: one, {order}}}");
                    println!("{group} {order} {comes_back}");
                    walk(group, &[&order], comes_back);
                    walk(group, &[&order, again], comes_back);
                }
            }
        }
    }
}

/// It is at the edge of the one in the east, which would take it.
#[test]
fn no_phone_changes_to_a_better_gnb_that_is_too_weak() {
    let yaml = TWO.replacen("GNBS", "[west, east]", 1);
    let yaml = yaml.replacen("x: 400", "x: 600", 1);
    let yaml = yaml.replacen("urban_macro", "urban_macro, lowest_level: -95", 1);
    let ice = "  ice: {at: 10s, who: west, do: weaken, by: 75}\n";
    let (_, log) = run_all(&format!("{yaml}{ice}"));
    let expected = [
        (1000, "registered"),
        (11_000, "link failed"),
        (11_000, "no cell"),
        (16_000, "let go"),
    ];
    assert_eq!(log.said, expected);
}

/// The levels for a second gNB would allow it.
#[test]
fn no_phone_adds_a_second_gnb_that_is_too_weak() {
    for (lowest, uses_two) in [(-140, true), (-95, false)] {
        let yaml = TWO.replacen("GNBS", "[west, east], two_gnbs: 100%", 1);
        let yaml = yaml.replacen("x: 400", "x: 600", 1);
        let second = "second_gnb: {add_above: -120, drop_below: -125}";
        let yaml = yaml.replacen(
            "urban_macro",
            &format!("urban_macro, lowest_level: {lowest}, {second}"),
            1,
        );
        let open = "open_session_after: 1s";
        let yaml = yaml.replacen(open, &format!("{open}{TRAFFIC}"), 1);
        let (_, log) = run_all(&yaml);
        let found = log.said.iter().any(|(_, said)| *said == "uses two");
        assert_eq!(found, uses_two, "{:?}", log.said);
    }
}

/// So the gNB does not call it for each packet that comes meanwhile.
#[test]
fn a_phone_without_a_connection_does_not_listen_to_a_gnb_that_is_too_weak() {
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let area = "tracking_area: \"000001\"";
    let yaml = yaml.replacen(area, &format!("{area}, inactivity_timer: 2s"), 1);
    let open = "open_session_after: 1s";
    let seldom = TRAFFIC.replace("1s", "5s");
    let yaml = yaml.replacen(open, &format!("{open}{seldom}"), 1);
    let ice = "  ice: {at: 10s, for: 20s, who: west, do: weaken, by: 90}\n";
    let (_, log) = run_all(&format!("{yaml}{ice}"));
    let has = |what: &str| log.said.iter().any(|(_, said)| *said == what);
    assert!(has("no cell") && has("cell found"), "{:?}", log.said);
    assert!(!has("link failed") && !has("not heard"), "{:?}", log.said);
}

#[test]
fn what_does_not_change_has_no_ramp() {
    let steps = ["same: {at: 10s, who: west, do: weaken, by: 0, ramp: 10s}"];
    let (_, log) = run("[west]", &steps);
    assert_eq!(log.changes, [(10_000, 0, Duration::ZERO)]);
}

/// The level of a cell has to be above the lowest one (TS 38.304 §5.2.3.2). This one sinks by a hundredth of a dB
/// from each measurement to the next.
#[test]
fn a_gnb_at_exactly_the_lowest_level_is_too_weak() {
    let (_, log) = run("[west]", &[]);
    let lowest = log.levels[&2000].1.div_euclid(100);
    let yaml = TWO.replacen("GNBS", "[west]", 1).replacen(
        "urban_macro",
        &format!("urban_macro, lowest_level: {lowest}"),
        1,
    );
    let sinks = "  ice: {at: 10s, who: west, do: weaken, by: 1, ramp: 20s}\n";
    let (_, log) = run_all(&format!("{yaml}{sinks}"));
    let reached = (log.levels.iter()).find(|(_, (_, level))| *level == lowest * 100);
    let (at, _) = reached.unwrap();
    assert_eq!(log.said[1], (at + 1000, "link failed"));
}

/// The phone registers and opens its data session only once it hears the gNB, so an order then
/// meets that, however long ago it was told to register.
#[test]
fn nobody_judges_what_meets_a_phone_that_is_just_back() {
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let yaml = yaml.replacen("\ngnbs:", SLOW, 1);
    let yaml = yaml.replacen("100, y: 0}, to: {x: 100,", "3000, y: 0}, to: {x: 3000,", 1);
    let home = "home: {at: 20s, who: one, do: move, to: {x: 100, y: 0}, speed: 500km/h}";
    let (_, log) = run_all(&format!("{yaml}  {home}\n"));
    let found = (log.said.iter()).find(|(_, said)| *said == "cell found");
    let found = found.unwrap().0;
    for order in ["do: close_session", "do: ping", "do: network_deregister"] {
        for after in (100..3000).step_by(100) {
            let at = found + after;
            let order = format!("order: {{at: {at}ms, who: one, {order}}}");
            run_all(&format!("{yaml}  {home}\n  {order}\n"));
        }
    }
}

/// It lost the gNB while it registered, and tries again ten seconds later, when it has long been back.
#[test]
fn nobody_judges_what_meets_a_phone_that_registers_late() {
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let yaml = yaml.replacen("\ngnbs:", SLOW, 1);
    for lasts in ["1200ms", "3s"] {
        let ice = format!("ice: {{at: 1500ms, for: {lasts}, who: west, do: weaken, by: 80}}");
        let (_, log) = run_all(&format!("{yaml}  {ice}\n"));
        let registered = (log.said.iter()).find(|(_, said)| *said == "registered");
        let registered = registered.unwrap().0;
        assert!(registered > 12_000);
        for order in ORDERS {
            for at in (registered - 800..registered + 1500).step_by(100) {
                let order = format!("order: {{at: {at}ms, who: one, do: {order}}}");
                run_all(&format!("{yaml}  {ice}\n  {order}\n"));
            }
        }
    }
}

/// It never hears no gNB, but has to register again with the other one, after ten seconds.
#[test]
fn nobody_judges_a_phone_that_loses_one_gnb_and_registers_with_another() {
    let yaml = TWO.replacen("GNBS", "[west, east]", 1);
    let yaml = yaml.replacen("\ngnbs:", SLOW, 1);
    let ice = "ice: {at: 1500ms, who: west, do: weaken, by: 80}";
    let (_, log) = run_all(&format!("{yaml}  {ice}\n"));
    let said: Vec<_> = log.said.iter().map(|(_, said)| *said).collect();
    assert!(!said.contains(&"no cell"), "{said:?}");
    let registered = (log.said.iter()).find(|(_, said)| *said == "registered");
    let registered = registered.unwrap().0;
    assert!(registered > 12_000);
    for order in ORDERS {
        for at in (registered - 800..registered + 1500).step_by(100) {
            let order = format!("order: {{at: {at}ms, who: one, do: {order}}}");
            run_all(&format!("{yaml}  {ice}\n  {order}\n"));
        }
    }
}

/// All that a phone can be told and that the network can do to it.
const ORDERS: [&str; 7] = [
    "ping",
    "open_session, session: 2",
    "close_session",
    "register",
    "deregister",
    "network_deregister",
    "network_close_session",
];

/// Each message needs 90 ms.
const SLOW: &str = "
limits: {cell: {delay: 90ms}, links: {n2: {delay: 90ms}, n3: {delay: 90ms}, n4: {delay: 90ms}, n6: {delay: 90ms}, sbi: {delay: 90ms}}}
gnbs:";

/// The second gNB gets too weak in the moment in which the phone would tell the first one that it is weak. The first one
/// has let the second one go then, and wonders about the report.
#[test]
fn a_lost_second_gnb_is_no_matter_of_reports() {
    let yaml = TWO.replacen("GNBS", "[west, east], two_gnbs: 100%", 1);
    let second = "second_gnb: {add_above: -105, drop_below: -110}";
    let yaml = yaml.replacen("urban_macro", &format!("urban_macro, {second}"), 1);
    let open = "open_session_after: 1s";
    let yaml = yaml.replacen(open, &format!("{open}{TRAFFIC}"), 1);
    let ice = "  ice: {at: 10s, who: east, do: weaken, by: 40, ramp: 1s}\n";
    let (_, log) = run_all(&format!("{yaml}{ice}"));
    let said: Vec<_> = log.said.iter().map(|(_, said)| *said).collect();
    assert_eq!(said, ["registered", "uses two", "lost second"]);
}

/// The phone must not take it for heard again and wait for another second.
#[test]
fn a_gnb_that_is_on_again_but_too_weak_gives_no_more_time() {
    let steps = [
        "off: {at: 10s, for: 500ms, who: west, do: fail}",
        "ice: {at: 10100ms, who: west, do: weaken, by: 80}",
    ];
    let (_, log) = run("[west]", &steps);
    assert_eq!(log.said[1], (11_000, "link failed"));
}

#[test]
fn a_phone_tells_only_a_gnb_that_is_on_that_it_is_gone() {
    for (step, ends) in [("weaken, by: 80", 1), ("fail", 0)] {
        let step = format!("ice: {{at: 10s, for: 20s, who: west, do: {step}}}");
        let (_, log) = run("[west]", &[&step]);
        assert!(log.said.contains(&(11_000, "link failed")));
        assert_eq!(log.ends, ends, "{step}");
    }
}

/// What waits for it would take time from the other phones of the cell.
#[test]
fn a_cell_does_not_send_to_a_phone_that_its_gnb_let_go() {
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let yaml = yaml.replacen("\ngnbs:", "\nlimits: {cell: {downlink: 1Mbps}}\ngnbs:", 1);
    let open = "open_session_after: 1s";
    let traffic = "traffic: {t: {every: 20ms, downlink: {packets: 4, octets: 1000}}}";
    let yaml = yaml.replacen(open, &format!("{open}, {traffic}"), 1);
    let (mut simulation, mut log) = start(&format!(
        "{yaml}  ice: {{at: 12s, who: west, do: weaken, by: 80}}\n"
    ));
    let end = Time::ZERO.after(Duration::from_secs(60));
    simulation.sim.run_until(end, &mut log);
    let at = |what| (log.said.iter()).rposition(|(_, said)| *said == what);
    let (last_sent, let_go) = (at("not heard").unwrap(), at("let go").unwrap());
    assert!(last_sent < let_go, "{:?}", &log.said[let_go..]);
}

/// It does not listen to any gNB.
#[test]
fn a_phone_that_is_off_misses_nothing() {
    for order in ["switch_off", "deregister"] {
        let off = format!("off: {{at: 5s, who: one, do: {order}}}");
        let ice = "ice: {at: 10s, for: 20s, who: west, do: weaken, by: 80}";
        let (_, log) = run("[west]", &[&off, ice]);
        assert_eq!(log.said, [(1000, "registered")], "{order}");
    }
}

/// It looks at its gNB before it asks it for something, because its last measurement can be out of date.
#[test]
fn a_phone_notices_between_two_measurements_that_its_gnb_is_too_weak() {
    let area = "tracking_area: \"000001\"";
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let yaml = yaml.replacen(area, &format!("{area}{RESTS}"), 1);
    let (_, log) = run_all(&format!(
        "{yaml}  ice: {{at: 10050ms, for: 20s, who: west, do: weaken, by: 80}}
  ping: {{at: 10100ms, who: one, do: ping}}\n"
    ));
    assert_eq!(log.said[2], (10_100, "no cell"), "{:?}", log.said);
}

/// The network reaches it, so there is no excuse.
#[test]
fn a_quiet_phone_that_was_never_away_hears_what_the_network_ends() {
    let area = "tracking_area: \"000001\"";
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let yaml = yaml.replacen(area, &format!("{area}{RESTS}"), 1);
    let gone = "gone: {at: 20s, who: one, do: network_close_session}";
    let (simulation, _) = run_all(&format!("{yaml}  {gone}\n"));
    assert!(simulation.expected().unpredictable.is_empty());
}

/// Its pings wait for a gNB, and it forgets them when it vanishes.
#[test]
fn nobody_expects_answers_for_a_phone_that_vanishes_while_it_is_away() {
    let steps = [
        "pings: {at: 16s, who: one, do: ping, every: 300ms, times: 3}",
        "gone: {at: 18s, who: one, do: vanish}",
    ];
    for comes_back in [false, true] {
        walk("", &steps, comes_back);
    }
}

/// It was away long before, and what it is told to do has enough time.
#[test]
fn a_phone_that_was_away_is_judged_again_later() {
    let yaml = TWO.replacen("GNBS", "[west]", 1);
    let yaml = yaml.replacen("\ngnbs:", SLOW, 1);
    let (simulation, log) = run_all(&format!(
        "{yaml}  ice: {{at: 12s, for: 3s, who: west, do: weaken, by: 80}}
  again: {{at: 30s, who: one, do: register}}
  more: {{at: 34s, who: one, do: open_session, session: 2}}\n"
    ));
    assert!(log.said.iter().any(|(_, said)| *said == "no cell"));
    assert!(simulation.expected().unpredictable.is_empty());
}
