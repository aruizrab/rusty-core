//! Runs in which messages need a little time are judged like those in which they need none.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{NodeId, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{Message, Simulation};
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
