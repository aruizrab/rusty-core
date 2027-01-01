//! Steps that change what phones send and get, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_data_network as data_network;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, StepEvent, Timer};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

const NETWORK: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"], servers: {tv: {}}}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
phones:
  phone-1: {supi: imsi-999700000000001, gnb: gnb-1}
groups:
  crowd:
    count: 3
    first_supi: imsi-999700000001001
    gnbs: [gnb-1]
    open_session_after: 100ms
    traffic: {app: {every: 1s, first: 0s, uplink: {packets: 1, octets: 100}, downlink: {packets: 2, octets: 200}}}
capture: {interfaces: []}
stop: {at: 60s}
timeline:
  join: {at: 1s, who: [crowd, phone-1], do: register}
  open: {at: 3s, who: phone-1, do: open_session}
"#;
const VIDEO: &str = "traffic: {video: {every: 500ms, uplink: {packets: 3, octets: 900}, downlink: {packets: 1, octets: 60}}}";

/// What the phones say about their traffic, with the time in milliseconds.
#[derive(Default)]
struct Log {
    /// Who has which streams from then on.
    changed: Vec<(u128, String, String)>,
    sent: Vec<(u128, String, String)>,
    undone: Vec<u128>,
    /// How often a host was told to begin a stream, when to end one, and when it sent something by itself.
    orders: usize,
    ends: Vec<u128>,
    pushed: Vec<u128>,
    names: BTreeMap<NodeId, String>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let at = event.time.since(Time::ZERO).as_millis();
        let name = self.names.get(&event.node).cloned().unwrap_or_default();
        match event.kind {
            EventKind::Reported(Event::Phone(ue::Event::TrafficChanged { streams })) => {
                self.changed.push((at, name, streams.join(" ")));
            }
            EventKind::Reported(Event::Phone(ue::Event::BurstSent { stream, .. })) => {
                self.sent.push((at, name, stream.to_string()));
            }
            EventKind::Reported(Event::Step(StepEvent::Undone(_))) => self.undone.push(at),
            EventKind::Reported(Event::DataNetwork(event)) => match event {
                data_network::Event::TrafficOrdered { .. } => self.orders += 1,
                data_network::Event::TrafficEnded { .. } => self.ends.push(at),
                data_network::Event::TrafficSent { .. } => self.pushed.push(at),
                _ => {}
            },
            _ => {}
        }
    }
}

impl Log {
    /// When this phone sends bursts of this stream.
    fn bursts(&self, phone: &str, stream: &str) -> Vec<u128> {
        let sent = self.sent.iter();
        sent.filter(|(_, by, name)| by == phone && name == stream)
            .map(|(at, ..)| *at)
            .collect()
    }

    fn changes(&self, phone: &str) -> Vec<(u128, &str)> {
        let changed = self.changed.iter().filter(|(_, by, _)| by == phone);
        changed.map(|(at, _, to)| (*at, to.as_str())).collect()
    }
}

/// Runs the network with these steps until the end. Everybody has to get all packets then.
fn run(steps: &str) -> Log {
    let yaml = format!("{NETWORK}{steps}");
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
    assert_eq!(simulation.wrong_steps(), [""; 0], "{yaml}");
    log
}

/// A single phone, which has no traffic of its own, gets some, then other traffic, and then none.
#[test]
fn a_step_gives_a_single_phone_traffic() {
    let log = run(&format!(
        "  tv: {{at: 10s, who: phone-1, do: change_traffic, server: tv, {VIDEO}}}
  slow: {{at: 20s, who: phone-1, do: change_traffic, traffic: {{chat: {{every: 2s, uplink: {{packets: 1, octets: 60}}}}}}}}
  end: {{at: 30s, who: phone-1, do: change_traffic, traffic: none}}
"
    ));
    let expected = [(10_000, "video"), (20_000, "chat"), (30_000, "")];
    assert_eq!(log.changes("phone-1"), expected);
    let video: Vec<_> = (1..=20).map(|turn| 10_000 + 500 * turn).collect();
    assert_eq!(log.bursts("phone-1", "video"), video);
    assert_eq!(
        log.bursts("phone-1", "chat"),
        [22_000, 24_000, 26_000, 28_000, 30_000]
    );
    // Nobody else hears of it.
    assert_eq!(log.changes("crowd-1"), []);
}

/// After the step, everybody goes on where they would be without it.
#[test]
fn a_group_goes_on_with_its_own_traffic() {
    let without = run("");
    for (step, end) in [
        (
            format!("  tv: {{at: 10300ms, for: 10s, who: crowd, do: change_traffic, {VIDEO}}}\n"),
            20_300,
        ),
        (
            format!(
                "  tv: {{at: 10300ms, who: crowd, do: change_traffic, {VIDEO}}}
  home: {{at: 20300ms, who: crowd, do: resume_habits}}\n"
            ),
            20_300,
        ),
    ] {
        let log = run(&step);
        for phone in ["crowd-1", "crowd-2", "crowd-3"] {
            assert_eq!(log.changes(phone), [(10_300, "video"), (end, "app")]);
            let mut own = without.bursts(phone, "app");
            own.retain(|at| !(10_300..end).contains(at));
            assert_eq!(log.bursts(phone, "app"), own);
            assert_eq!(log.bursts(phone, "video").len(), 20);
        }
        let undone = if step.contains("for:") { 3 } else { 0 };
        assert_eq!(log.undone.len(), undone);
    }
}

/// The last change counts. One that ends below another shows nothing.
#[test]
fn the_newest_change_counts() {
    let log = run(&format!(
        "  long: {{at: 10s, for: 30s, who: crowd, do: change_traffic, {VIDEO}}}
  short: {{at: 20s, for: 5s, who: crowd-1, do: change_traffic, traffic: none}}
  over: {{at: 35s, for: 15s, who: crowd-2, do: change_traffic, traffic: none}}
"
    ));
    let expected = [
        (10_000, "video"),
        (20_000, ""),
        (25_000, "video"),
        (40_000, "app"),
    ];
    assert_eq!(log.changes("crowd-1"), expected);
    let expected = [(10_000, "video"), (35_000, ""), (50_000, "app")];
    assert_eq!(log.changes("crowd-2"), expected);
    assert_eq!(log.undone.len(), 5);
}

/// `for` can take as long as `every`. Then one round ends right before the next one begins.
#[test]
fn a_step_can_be_repeated_without_a_pause() {
    let log = run(&format!(
        "  tv: {{at: 10s, every: 5s, times: 3, for: 5s, who: crowd-1, do: change_traffic, {VIDEO}}}\n"
    ));
    let expected = [
        (10_000, "video"),
        (15_000, "app"),
        (15_000, "video"),
        (20_000, "app"),
        (20_000, "video"),
        (25_000, "app"),
    ];
    assert_eq!(log.changes("crowd-1"), expected);
}

/// The change belongs to the phone, so it stays while the phone is away.
#[test]
fn a_change_outlasts_the_registration() {
    let log = run(&format!(
        "  tv: {{at: 500ms, who: crowd, do: change_traffic, {VIDEO}}}
  dead: {{at: 10s, for: 5s, who: crowd-1, do: vanish}}
  leave: {{at: 10s, who: crowd-2, do: deregister}}
  again: {{at: 15s, who: crowd-2, do: register}}
"
    ));
    for phone in ["crowd-1", "crowd-2"] {
        let bursts = log.bursts(phone, "video");
        assert!(bursts.iter().any(|at| *at < 10_000) && bursts.iter().any(|at| *at > 16_000));
        assert!(!bursts.iter().any(|at| (10_500..15_000).contains(at)));
        assert_eq!(log.bursts(phone, "app"), []);
    }
}

/// Many changes at once end in a run in which everybody still gets every packet.
#[test]
fn no_packet_is_lost_by_quick_changes() {
    let log = run(&format!(
        "  tv: {{at: 5s, every: 70ms, times: 500, for: 35ms, who: crowd, do: change_traffic, {VIDEO}}}
  news:
    at: 10s
    every: 300ms
    times: 100
    who: crowd
    do: change_traffic
    traffic: {{news: {{every: 100ms, first: 0s, downlink: {{packets: 3, octets: 1000}}}}}}
  home: {{at: 45s, who: crowd, do: resume_habits}}
"
    ));
    assert_eq!(log.changes("crowd-3").last(), Some(&(45_000, "app")));
}

/// While the AMF is away, a phone can't tell a host that a stream has ended. It does not ask for a
/// connection again and again. The host hears of the end when the phone opens the session anew.
#[test]
fn a_host_hears_of_an_end_after_the_core_was_away() {
    let yaml = format!(
        "{NETWORK}  news:
    at: 10s
    who: crowd-1
    do: change_traffic
    traffic: {{news: {{every: 100ms, downlink: {{packets: 1, octets: 500}}}}}}
  crash: {{at: 20s, who: amf, do: restart}}
  silence: {{at: 20001ms, who: crowd-1, do: change_traffic, traffic: none}}
  again: {{at: 30s, who: crowd-1, do: register}}
  more: {{at: 31s, who: crowd-1, do: open_session}}
"
    );
    let yaml = yaml.replace("count: 3", "count: 1");
    let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    // It would never get to the end.
    let end = Time::ZERO.after(Duration::from_secs(60));
    for _ in 0..200_000 {
        if simulation.sim.now() >= end {
            break;
        }
        simulation.sim.step(&mut log);
    }
    assert!(
        simulation.sim.now() >= end,
        "stuck at {:?}",
        simulation.sim.now()
    );
    assert_eq!((log.orders, log.ends.len()), (1, 1));
    assert!(
        log.pushed
            .last()
            .is_some_and(|at| (20_100..32_000).contains(at))
    );
}

/// The packet that ends a stream can get lost, here on a full link. The phone says it again as it still hears
/// the stream, but only then.
#[test]
fn a_phone_repeats_an_end_that_got_lost() {
    let limits = "limits: {links: {n3: {rate: 2Mbps, queue: 3kB}}}\ngnbs:";
    let run = |limits: &str| {
        let yaml = format!(
            "{NETWORK}  both:
    at: 10s
    who: phone-1
    do: change_traffic
    traffic:
      up: {{every: 100ms, uplink: {{size: 50kB}}}}
      news: {{every: 200ms, downlink: {{packets: 1, octets: 100}}}}
  silence: {{at: 12s, who: phone-1, do: change_traffic, traffic: none}}
"
        );
        let yaml = yaml.replace("gnbs:\n  gnb-1", &format!("{limits}\n  gnb-1"));
        // Nothing else comes from a host.
        let yaml = yaml.replace(", downlink: {packets: 2, octets: 200}", "");
        let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
        let mut log = Log::default();
        let end = Time::ZERO.after(Duration::from_secs(60));
        simulation.sim.run_until(end, &mut log);
        log
    };
    let log = run("gnbs:");
    assert_eq!(log.ends, [12_000]);

    let log = run(limits);
    let [end] = log.ends[..] else {
        panic!("{:?}", log.ends);
    };
    assert!((13_000..14_000).contains(&end), "{end}");
    assert!(log.pushed.iter().all(|at| *at <= end));
}
