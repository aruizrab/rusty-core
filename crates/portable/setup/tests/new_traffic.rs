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
    /// When a phone got something.
    got: Vec<u128>,
    /// How many bursts and orders a phone could not send, and how many packets it did not expect.
    not_sent: usize,
    unexpected: usize,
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
            EventKind::Reported(Event::Phone(ue::Event::TrafficReceived { .. })) => {
                self.got.push(at);
            }
            EventKind::Reported(Event::Phone(ue::Event::BurstNotSent { .. })) => self.not_sent += 1,
            EventKind::Reported(Event::Phone(ue::Event::PacketDropped { .. })) => {
                self.unexpected += 1;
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

/// A stream that has nothing to send before the run ends.
const NOT_YET: &str = "own: {every: 400s, uplink: {packets: 1, octets: 100}}";

/// Runs a single phone with these streams of its own, this timer and these steps, also with faults. Returns
/// what would be wrong without them, too.
fn run_one(own: &str, idle: &str, steps: &str) -> (Log, Vec<String>) {
    run_yaml(&yaml_of_one(own, idle, steps))
}

fn yaml_of_one(own: &str, idle: &str, steps: &str) -> String {
    format!(
        r#"
format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"]}}
gnbs: {{g1: {{id: 000001/24, tracking_area: "000001"{idle}}}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [g1]
    open_session_after: 100ms
    traffic: {{{own}}}
capture: {{interfaces: []}}
stop: {{at: 300s}}
timeline:
  join: {{at: 1s, who: g, do: register}}
{steps}"#
    )
}

fn run_yaml(yaml: &str) -> (Log, Vec<String>) {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    let mut wrong = simulation.outcome().1;
    wrong.extend(simulation.wrong_steps());
    (log, wrong)
}

/// A step that begins with a packet of a burst comes at the time of that burst. All of it counts, and so
/// does what comes later.
#[test]
fn a_change_at_the_moment_of_a_burst_loses_nothing() {
    for size in [
        "packets: 3, octets: 1000",
        "size: {each_time: {from: 1kB, to: 9kB}}",
    ] {
        for nth in 1..=8 {
            let (log, wrong) = run_one(
                &format!("own: {{every: 1s, downlink: {{{size}}}}}"),
                "",
                &format!(
                    "  c:
    {{when: {{kind: reported, node: g-1, name: TrafficReceived, nth: {nth}}}, at: 2s, who: g, do: change_traffic,
     traffic: {{up: {{every: 1s, uplink: {{packets: 1, octets: 100}}, downlink: {{packets: 1, octets: 1000}}}}}}}}
"
                ),
            );
            assert_eq!(wrong, [""; 0], "{size} {nth}");
            assert_eq!(log.unexpected, 0, "{size} {nth}");
        }
    }
}

/// The change hides both kinds of streams from their start on. They come when they would without it.
#[test]
fn a_change_from_before_the_session_shifts_nothing() {
    let own = "push: {every: 60s, downlink: {packets: 1, octets: 100}}, up: {every: 60s, uplink: {packets: 1, octets: 100}}";
    let (without, _) = run_one(own, "", "");
    let quiet = "  quiet: {at: 500ms, for: 30s, who: g, do: change_traffic, traffic: none}\n";
    let (log, wrong) = run_one(own, "", quiet);
    assert_eq!(wrong, [""; 0]);
    assert_eq!(log.pushed, [61_100, 121_100, 181_100, 241_100]);
    assert_eq!(log.pushed, without.pushed);
    assert_eq!(log.bursts("g-1", "up"), without.bursts("g-1", "up"));
}

/// Two changes at once while the phone sleeps. What it wanted to tell hosts for the first leaves room for the
/// second.
#[test]
fn a_sleeping_phone_orders_all_streams_of_the_last_change() {
    let streams = |name: &str, count: usize, every: &str| {
        let streams = (1..=count).map(|number| {
            format!("{name}{number}: {{every: {every}, downlink: {{packets: 1, octets: 100}}}}")
        });
        streams.collect::<Vec<_>>().join(", ")
    };
    for count in [12, 32] {
        let step = format!(
            "  new: {{at: 10s, every: 90s, for: 90s, times: 3, who: g, do: change_traffic, traffic: {{{}}}}}\n",
            streams("new", count, "20s")
        );
        let (log, wrong) = run_one(
            &streams("own", count, "60s"),
            ", inactivity_timer: 5s",
            &step,
        );
        assert_eq!(wrong, [""; 0]);
        assert_eq!(log.not_sent, 0);
        for at in [120_000, 140_000, 160_000, 180_000] {
            let near = log.pushed.iter().filter(|it| (at..at + 100).contains(*it));
            assert_eq!(near.count(), count, "at {at}");
        }
    }
}

/// A phone orders a stream whose bursts are overdue, and changes at that moment. The host never sends them, so
/// the phone does not wait for them.
#[test]
fn a_change_at_the_moment_of_an_order_leaves_nothing_missing() {
    for (kind, wait) in [("change", "0s"), ("change", "1ms"), ("home", "0s")] {
        let action = match kind {
            "change" => "do: change_traffic, traffic: none",
            _ => "do: resume_habits",
        };
        let (_, wrong) = run_one(
            "own: {every: 50ms, downlink: {packets: 1, octets: 100}}",
            ", inactivity_timer: 5s",
            &format!(
                "  quiet: {{at: 10s, for: 20s, who: g, do: change_traffic, traffic: none}}
  slow: {{at: 25s, for: 20s, who: {{interface: n2}}, do: delay, by: 200ms}}
  c: {{when: {{kind: reported, node: g-1, name: TrafficOrdered, nth: 1}}, at: 28s, wait: {wait}, who: g, {action}}}
"
            ),
        );
        assert_eq!(wrong, [""; 0], "{kind} {wait}");
    }
}

/// A host that does not hear of the end sends for long. The port stays with its stream meanwhile.
#[test]
fn a_port_is_not_free_while_something_comes() {
    let (log, _) = run_one(
        "own: {every: 1s, uplink: {packets: 1, octets: 100}}",
        "",
        "  news: {at: 10s, for: 10001ms, who: g, do: change_traffic, traffic: {news: {every: 1s, downlink: {packets: 1, octets: 1000}}}}
  lost: {at: 20s, for: 15s, who: {interface: n3, to: upf}, do: drop}
  two:
    {at: 32s, who: g, do: change_traffic,
     traffic: {a: {every: 1s, downlink: {packets: 1, octets: 50}}, b: {every: 1s, uplink: {packets: 1, octets: 50}}}}
",
    );
    assert!(log.pushed.contains(&34_000));
    assert_eq!(log.unexpected, 0);
}

/// Bursts that wait for a connection go out after a change, too, and their answers count. The orders of the
/// new streams still have a place.
#[test]
fn a_burst_that_waits_for_a_connection_outlasts_the_change() {
    let own: Vec<_> = (1..=32)
        .map(|number| {
            format!("up{number}: {{every: 20s, uplink: {{packets: 1, octets: 100}}, downlink: {{packets: 1, octets: 200}}}}")
        })
        .collect();
    let new: Vec<_> = (1..=32)
        .map(|number| format!("new{number}: {{every: 10s, downlink: {{packets: 1, octets: 60}}}}"))
        .collect();
    for traffic in ["none".to_owned(), format!("{{{}}}", new.join(", "))] {
        let (log, wrong) = run_one(
            &own.join(", "),
            ", inactivity_timer: 5s",
            &format!(
                "  slow: {{at: 20s, for: 10s, who: {{interface: n2}}, do: delay, by: 200ms}}
  c: {{at: 21200ms, who: g, do: change_traffic, traffic: {traffic}}}
  d: {{at: 21250ms, who: g, do: change_traffic, traffic: {traffic}}}
"
            ),
        );
        assert_eq!(wrong, [""; 0]);
        assert_eq!((log.not_sent, log.unexpected), (0, 0));
        assert_eq!(log.sent.len(), 32);
        assert!(log.sent.iter().all(|(at, ..)| *at > 21_250));
        let orders = if traffic == "none" { 0 } else { 32 };
        assert_eq!(log.orders, orders);
    }
}

/// Many changes while the phone has no connection leave no more behind than it can keep.
#[test]
fn only_so_many_bursts_outlast_changes() {
    let new: Vec<_> = (1..=8)
        .map(|number| format!("s{number}: {{every: 8ms, uplink: {{packets: 1, octets: 100}}}}"))
        .collect();
    let (log, wrong) = run_one(
        "up: {every: 20s, uplink: {packets: 1, octets: 100}}",
        ", inactivity_timer: 5s",
        &format!(
            "  slow: {{at: 20s, for: 10s, who: {{interface: n2}}, do: delay, by: 1s}}
  c: {{at: 21200ms, every: 10ms, for: 9ms, times: 50, who: g, do: change_traffic, traffic: {{{}}}}}
",
            new.join(", ")
        ),
    );
    assert_eq!(wrong, [""; 0]);
    // One of its own and 8 for each change were due.
    let waited = log.sent.iter().filter(|(at, ..)| *at < 40_000).count();
    assert_eq!((waited, log.not_sent), (32, 1 + 50 * 8 - 32));
}

/// A burst that never gets a connection is reported, also after a change.
#[test]
fn a_burst_that_cannot_go_out_is_reported_after_a_change() {
    let (log, _) = run_one(
        "up: {every: 20s, uplink: {packets: 1, octets: 100}}",
        ", inactivity_timer: 5s",
        "  cut: {at: 20s, for: 280s, who: {interface: n2}, do: drop}
  c: {at: 21200ms, who: g, do: change_traffic, traffic: none}
",
    );
    assert_eq!((log.sent.len(), log.not_sent), (0, 1));
}

/// With another address, the phone does not hear any more that the host still sends.
#[test]
fn a_new_session_repeats_an_end_that_got_lost() {
    let (log, _) = run_one(
        "push: {every: 5s, downlink: {packets: 1, octets: 200}}",
        "",
        "  lost: {at: 8s, for: 100ms, who: {interface: n3, to: upf}, do: drop}
  c: {at: 8050ms, who: g, do: change_traffic, traffic: none}
  close: {at: 9s, who: g, do: close_session}
  open: {at: 10s, who: g, do: open_session}
",
    );
    assert_eq!(log.pushed, [6_100]);
    assert_eq!(log.ends, [10_000]);
}

/// Also one that is listed by itself.
#[test]
fn a_single_phone_goes_on_with_its_own_traffic() {
    let steps = format!("  tv: {{at: 10300ms, for: 10s, who: g, do: change_traffic, {VIDEO}}}\n");
    let own = "app: {every: 1s, uplink: {packets: 1, octets: 100}}";
    let yaml = yaml_of_one(own, "", &steps);
    let (i, j) = (
        yaml.find("phones: {}").unwrap(),
        yaml.find("capture:").unwrap(),
    );
    let phone = format!(
        "phones:\n  g: {{supi: imsi-999700000001001, gnb: g1, open_session_after: 100ms, traffic: {{{own}}}}}\n"
    );
    let (log, wrong) = run_yaml(&format!("{}{phone}{}", &yaml[..i], &yaml[j..]));
    assert_eq!(wrong, [""; 0]);
    assert_eq!(log.changes("g"), [(10_300, "video"), (20_300, "app")]);
    assert_eq!(log.bursts("g", "video").len(), 20);
    let own = log.bursts("g", "app");
    assert!(own.contains(&10_100) && own.contains(&21_100) && !own.contains(&15_100));
}

/// When a phone gets the packets that a host sends it each second. Its contract includes so much data, and it
/// buys more at 50 s.
fn got_with_data(included: &str, steps: &str) -> Vec<u128> {
    let (log, wrong) = run_yaml(&format!(
        r#"
format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"], pcf: {{}}}}
contracts: {{prepaid: {{data: {{included: {included}, then: stop}}}}}}
gnbs: {{g1: {{id: 000001/24, tracking_area: "000001"}}}}
phones: {{}}
groups:
  g: {{count: 1, first_supi: imsi-999700000000001, gnbs: [g1], open_session_after: 100ms, contract: prepaid,
    traffic: {{news: {{every: 1s, downlink: {{packets: 1, octets: 1000}}}}}}}}
capture: {{interfaces: []}}
stop: {{at: 100s}}
timeline:
  join: {{at: 1s, who: g, do: register}}
  buy: {{at: 50s, who: g, do: add_data, amount: 1MB}}
{steps}"#
    ));
    assert_eq!(wrong, [""; 0]);
    log.got
}

/// A change can end while the phone has no data left. Then neither the end nor the order reaches the host, or only
/// the end does.
#[test]
fn a_stream_comes_back_after_the_data_ran_out() {
    let used_up = "  out: {at: 20s, who: g, do: use_up_data}\n";
    for (included, begin, steps) in [("20kB", 25, ""), ("1MB", 15, used_up)] {
        let without = got_with_data(included, steps);
        let change = format!(
            "{steps}  c: {{at: {begin}s, for: 10s, who: g, do: change_traffic, traffic: none}}\n"
        );
        let with = got_with_data(included, &change);
        // It asks again each 10 s.
        let later =
            |got: Vec<u128>| -> Vec<u128> { got.into_iter().filter(|at| *at > 61_000).collect() };
        let without = later(without);
        assert_eq!(without.len(), 38);
        assert_eq!(later(with), without);
    }
}

/// A phone that sleeps where its UPF has no gNB cannot order a stream. It does so when it is back.
#[test]
fn a_stream_comes_back_with_the_phone() {
    let run = |own: &str, step: &str| {
        run_yaml(&format!(
            r#"
format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"], upfs: {{edge: {{gnbs: [west]}}, central: {{gnbs: [east]}}}}}}
radio: {{environment: urban_macro}}
gnbs:
  west: {{id: 000001/24, tracking_area: "000001", inactivity_timer: 2s, position: {{x: 0, y: 0}}}}
  east: {{id: 000002/24, tracking_area: "000001", inactivity_timer: 2s, position: {{x: 1000, y: 0}}}}
phones:
  g: {{supi: imsi-999700000000001, gnbs: [west, east], position: {{x: 10, y: 0}}, open_session_after: 100ms{own}}}
capture: {{interfaces: []}}
stop: {{at: 200s}}
timeline:
  join: {{at: 1s, who: g, do: register}}
  there: {{at: 35s, who: g, do: move, to: {{x: 990, y: 0}}, speed: 300km/h}}
  back: {{at: 120s, who: g, do: move, to: {{x: 10, y: 0}}, speed: 300km/h}}
  c: {{at: 60s, who: g, do: change_traffic, {step}}}
"#
        ))
        .0
    };
    let news = "traffic: {news: {every: 9s, downlink: {packets: 1, octets: 1000}}}";
    let own = format!(", {news}");
    let later = |log: &Log| log.got.iter().filter(|at| **at > 130_000).count();
    // What it had before goes on, and what a step begins there comes too.
    let back = "  hidden: {at: 40s, who: g, do: change_traffic, traffic: none}\n";
    for (own, step) in [
        (
            own.as_str(),
            format!("traffic: none, for: 1s}}\n{back}  end: {{at: 61s, who: g, do: resume_habits"),
        ),
        ("", news.to_owned()),
    ] {
        let log = run(own, &step);
        assert_eq!(later(&log), 7, "{own}");
        assert_eq!((log.not_sent, log.unexpected), (4, 0), "{own}");
    }
}

/// The host knows the first order, but nothing of it came, so the phone wants to order the stream again and cannot.
/// If a change ends the stream then, the host still has to stop.
#[test]
fn a_host_stops_after_an_order_that_did_not_go_out() {
    let push = "every: 5s, downlink: {packets: 1, octets: 100}";
    for new in ["none".to_owned(), format!("{{other: {{{push}}}}}")] {
        let steps = format!(
            "  p: {{at: 20s, who: g, do: change_traffic, traffic: {{p: {{{push}}}}}}}
  lost: {{at: 23s, for: 22s, who: {{interface: n2}}, do: drop}}
  end: {{at: 40s, who: g, do: change_traffic, traffic: {new}}}
"
        );
        let (log, _) = run_one(NOT_YET, ", inactivity_timer: 2s", &steps);
        assert_eq!(log.ends.len(), 1, "{new}");
        let late = log.pushed.iter().filter(|at| **at > 60_000).count();
        assert_eq!(late, if new == "none" { 0 } else { 47 }, "{new}");
    }
}

/// If the way there and back takes longer than the phone waits, it orders a stream again, but not for ever.
#[test]
fn a_slow_way_does_not_repeat_a_stream_for_ever() {
    for (delay, orders) in [(4, 1), (6, 3), (13, 5)] {
        let steps = format!(
            "  slow: {{at: 15s, who: {{interface: n3}}, do: delay, by: {delay}s}}
  p: {{at: 20s, who: g, do: change_traffic, traffic: {{p: {{every: 1s, downlink: {{packets: 1, octets: 100}}}}}}}}
"
        );
        let (log, _) = run_one(NOT_YET, "", &steps);
        assert_eq!(log.orders, orders, "{delay}");
        // What comes by an earlier order counts too.
        assert_eq!(log.unexpected, 0, "{delay}");
    }
}

/// Nothing gets through for a while, in which a stream goes and comes back. The host still goes by the first order, for
/// a port that the phone gives to other streams meanwhile. It has to stop when the phone hears it again.
#[test]
fn a_host_stops_after_several_changes_that_it_never_heard_of() {
    let news = "news: {every: 1s, downlink: {packets: 1, octets: 1000}}";
    // Only streams that a step gives go to other ports when they come back.
    let given = format!("  base: {{at: 3s, who: g, do: change_traffic, traffic: {{{news}}}}}\n");
    let lost = "  lost: {at: 20s, for: 40s, who: {interface: n3}, do: drop}\n";
    let streams = [
        "none",
        "{other: {every: 100s, uplink: {packets: 1, octets: 100}}}",
    ];
    for (own, base) in [(news, ""), (NOT_YET, given.as_str())] {
        for (pause, times) in [("every: 6s, for: 3s", 1), ("every: 1s, for: 500ms", 28)] {
            for new in streams {
                let steps = format!(
                    "{base}{lost}  a: {{at: 22s, {pause}, times: {times}, who: g, do: change_traffic, traffic: {new}}}
  b: {{at: 55s, who: g, do: change_traffic, traffic: {new}}}
"
                );
                let (log, _) = run_one(own, "", &steps);
                let late = log.pushed.iter().filter(|at| **at > 62_000).count();
                let case = format!("{times} {new} {base}");
                assert_eq!(late, 0, "{case}");
                assert_eq!(log.ends.len(), 1, "{case}");
                // The one that made the phone say it again, and what came until the host knew.
                assert!(log.unexpected <= 1, "{case}: {}", log.unexpected);
            }
        }
    }
}

/// Its phone forgets some of so many orders, among them the one by which the host goes. It heard nothing of any.
/// What it gets of other streams afterwards does not make it say any end again.
#[test]
fn a_host_stops_after_more_changes_than_a_phone_remembers() {
    let traffic = "news: {every: 20s, downlink: {packets: 1, octets: 1000}}, \
                   more: {every: 20s, downlink: {packets: 1, octets: 500}}";
    let chat = "{chat: {every: 5s, uplink: {packets: 1, octets: 100}, downlink: {packets: 1, octets: 1000}}}";
    for times in [30, 32, 33, 40, 70] {
        for (during, after) in [
            ("none", "none"),
            ("none", chat),
            (chat, "none"),
            (chat, chat),
        ] {
            // A step gives the streams, so they go to other ports each time. The first round ends before the outage,
            // so the host goes by the second order.
            let steps = format!(
                "  base: {{at: 3s, who: g, do: change_traffic, traffic: {{{traffic}}}}}
  a: {{at: 5s, every: 1s, for: 500ms, times: {times}, who: g, do: change_traffic, traffic: {during}}}
  lost: {{at: 5800ms, for: 80s, who: {{interface: n3}}, do: drop}}
  b: {{at: 80s, who: g, do: change_traffic, traffic: {after}}}
"
            );
            let (log, _) = run_one(NOT_YET, "", &steps);
            let late = |from: u128| log.pushed.iter().filter(|at| **at > from).count();
            let case = format!("{times} {during} {after}");
            // After the first round and after the outage, one for each stream.
            assert_eq!(log.ends.len(), 4, "{case}");
            assert_eq!(
                late(110_000),
                if after == "none" { 0 } else { 37 },
                "{case}"
            );
            assert!(log.unexpected <= 2, "{case}: {}", log.unexpected);
        }
    }
}

/// The same, but then the phone goes on with its own traffic.
#[test]
fn many_lost_changes_leave_no_end_that_is_said_again_and_again() {
    let news = "news: {every: 5s, downlink: {packets: 1, octets: 1000}}";
    for times in [30, 40, 70] {
        let steps = format!(
            "  lost: {{at: 9s, for: 80s, who: {{interface: n3}}, do: drop}}
  a: {{at: 10s, every: 1s, for: 500ms, times: {times}, who: g, do: change_traffic, traffic: {{chat: {{every: 5s, downlink: {{packets: 1, octets: 100}}}}}}}}
  b: {{at: 90s, who: g, do: resume_habits}}
"
        );
        let (log, _) = run_one(news, "", &steps);
        assert!(log.ends.len() <= 1, "{times}: {}", log.ends.len());
        let got = log.got.iter().filter(|at| **at > 110_000).count();
        assert_eq!(got, 38, "{times}");
    }
}

/// It goes on by an old order for a stream that the phone wants, until the phone orders that again.
#[test]
fn a_stream_comes_back_after_several_changes_that_were_lost() {
    let news = "news: {every: 1s, downlink: {packets: 1, octets: 1000}}";
    let steps = "  lost: {at: 20s, for: 40s, who: {interface: n3}, do: drop}
  a: {at: 22s, every: 6s, for: 3s, times: 5, who: g, do: change_traffic, traffic: none}
";
    let given = format!("  base: {{at: 3s, who: g, do: change_traffic, traffic: {{{news}}}}}\n");
    for (own, base) in [(news, ""), (NOT_YET, given.as_str())] {
        let (log, _) = run_one(own, "", &format!("{base}{steps}"));
        let late = log.got.iter().filter(|at| **at > 70_000).count();
        assert!((228..=230).contains(&late), "{base}: {late}");
    }
}

/// The core knows the streams of a flow by the ports of the phone. So nothing of the call is lost before a change
/// and after it, and what another change gives has no part in the flow.
#[test]
fn a_call_keeps_its_flow_through_a_change() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"], pcf: {}}
gnbs: {g1: {id: 000001/24, tracking_area: "000001"}}
contracts:
  caller:
    session_rate: {uplink: 5Mbps, downlink: 5Mbps}
    flows:
      call:
        streams: [call]
        five_qi: 2
        guaranteed: {uplink: 1Mbps, downlink: 1Mbps}
        highest: {uplink: 2Mbps, downlink: 2Mbps}
phones: {}
groups:
  g:
    count: 1
    first_supi: imsi-999700000001001
    gnbs: [g1]
    open_session_after: 100ms
    contract: caller
    traffic:
      call: {every: 100ms, uplink: {packets: 12, octets: 1000}, downlink: {packets: 12, octets: 1000}}
      update: {every: 10ms, downlink: {packets: 10, octets: 1000}}
capture: {interfaces: []}
stop: {at: 60s}
timeline:
  join: {at: 1s, who: g, do: register}
  film: {at: 30s, every: 6s, for: 3s, times: 3, who: g, do: change_traffic, traffic: {film: {every: 10ms, downlink: {packets: 10, octets: 1000}}}}
  long: {at: 10s, for: 14s, who: g, do: change_traffic, traffic: {film: {every: 10ms, downlink: {packets: 10, octets: 1000}}}}
  again: {at: 15s, for: 5s, who: g, do: change_traffic, traffic: {film: {every: 10ms, downlink: {packets: 10, octets: 1000}}}}
"#;
    let scenario = Scenario::parse(yaml).unwrap_or_else(|error| panic!("{error:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut got = Got::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut got);
    let in_second = |stream: &str, second: u64| -> u64 {
        let of = got.0.get(&(stream.to_owned(), second));
        of.copied().unwrap_or_default()
    };
    for second in [5, 8, 27, 34, 40, 46, 55] {
        assert_eq!(in_second("call", second), 120, "{second}");
    }
    // Everything together has 5 Mbit/s, which are about 610 packets. In the flow of the call, it would be 2 Mbit/s. At
    // 15 s, one change comes while another one lasts, so the port of the call is not among those of just before.
    for second in [12, 17, 22, 31, 37, 43] {
        assert_eq!(in_second("call", second), 0, "{second}");
        let film = in_second("film", second);
        assert!((590..640).contains(&film), "{second}: {film}");
    }
}

/// How many packets of each stream came in each second.
#[derive(Default)]
struct Got(BTreeMap<(String, u64), u64>);

impl Observer<AnyNode> for Got {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Phone(ue::Event::TrafficReceived {
            stream,
            amount,
            ..
        })) = event.kind
        {
            let second = event.time.since(Time::ZERO).as_secs();
            let got = self.0.entry((stream.to_string(), second)).or_default();
            *got += amount.packets;
        }
    }
}
