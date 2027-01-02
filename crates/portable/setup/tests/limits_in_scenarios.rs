//! Limits that a scenario sets and changes, in the network of `scenarios/crowded-cell.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_gnb::{self as gnb, Downlink};
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, Between, Event, Limit, LimitEvent, LinkKind, LinkLimits, Message, NetworkLimits,
    Simulation, StepEvent, Timer,
};
use rusty_core_sim::Sim;
use rusty_core_types::{
    Random,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_upf as upf;

const EXAMPLE: &str = include_str!("../../../../scenarios/crowded-cell.yaml");
/// Its end.
const END: Time = seconds(20);

const fn seconds(number: u64) -> Time {
    Time::from_nanos(number * 1_000_000_000)
}

/// A message that arrived.
struct Arrived {
    sent: Time,
    at: Time,
    on: &'static str,
    ends: [String; 2],
    octets: u64,
}

#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    sent: BTreeMap<EventId, Time>,
    arrived: Vec<Arrived>,
    /// Every event in words, to compare runs, if somebody does.
    events: Option<Vec<String>>,
    /// Who is connected to the village, and how many are, from when on.
    here: BTreeSet<NodeId>,
    counts: Vec<(Time, usize)>,
    /// In which seconds the village learned how many phones it takes.
    told: Vec<(u64, u32)>,
    /// The first message that a cell gave back.
    given_back: Option<EventId>,
    /// The event for which a step waited.
    waited_for: Option<EventId>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let Some(events) = &mut self.events {
            events.push(format!("{event:?}"));
        }
        let is_village = self.names[&event.node] == "village";
        match &event.kind {
            EventKind::Sent { .. } => {
                self.sent.insert(event.id, event.time);
            }
            EventKind::Reported(Event::Step(StepEvent::Began {
                event: Some(it), ..
            })) => {
                self.waited_for = Some(*it);
            }
            EventKind::Input(Input::Message { from, message }) => {
                if message.without_keys().name() == Some("NotSent") {
                    self.given_back.get_or_insert(event.id);
                }
                if is_village
                    && let Message::GnbCommand(gnb::Command::TakePhones(most)) = message.with_keys()
                {
                    let second = event.time.as_nanos() / 1_000_000_000;
                    self.told.push((second, most.unwrap_or_default()));
                    return;
                }
                let cause = event.cause.unwrap();
                let (on, octets) = match message.with_keys() {
                    Message::N2(_) => ("n2", 0),
                    Message::N3(_) => ("n3", 0),
                    Message::N4(_) => ("n4", 0),
                    Message::N6(_) => ("n6", 0),
                    Message::Namf(_) | Message::Nausf(_) | Message::Nudm(_) => ("sbi", 0),
                    Message::Downlink(Downlink::Data { packet, .. }) => {
                        ("radio", packet.amount().octets)
                    }
                    _ => return,
                };
                let Some(&sent) = self.sent.get(&cause) else {
                    return;
                };
                let ends = [from, &event.node].map(|node| self.names[node].clone());
                let at = event.time;
                self.arrived.push(Arrived {
                    sent,
                    at,
                    on,
                    ends,
                    octets,
                });
            }
            EventKind::Reported(Event::Gnb(said)) if is_village => {
                match said {
                    gnb::Event::PhoneConnected { phone, .. } => self.here.insert(*phone),
                    gnb::Event::PhoneReleased { phone, .. } => self.here.remove(phone),
                    _ => return,
                };
                self.counts.push((event.time, self.here.len()));
            }
            EventKind::Fault {
                effect: FaultEffect::Restarted | FaultEffect::Failed,
                ..
            } if is_village => self.here.clear(),
            _ => {}
        }
    }
}

impl Log {
    /// The messages on an interface between two nodes, one of them perhaps any.
    fn on(&self, on: &str, [from, to]: [&str; 2]) -> impl Iterator<Item = &Arrived> {
        let is = |name: &str, other: &str| name.is_empty() || name == other;
        let arrived = self.arrived.iter().filter(move |it| it.on == on);
        let arrived: Vec<_> = arrived
            .filter(|it| is(from, &it.ends[0]) && is(to, &it.ends[1]))
            .collect();
        arrived.into_iter()
    }

    /// The most phones of the village at once in this time.
    fn most(&self, from: Time, to: Time) -> usize {
        let counts = self.counts.iter();
        let counts = counts.filter(|(at, _)| (from..to).contains(at));
        counts.map(|(_, count)| *count).max().unwrap()
    }
}

/// The example with these steps instead of its fault.
fn with(steps: &[&str]) -> String {
    let start = EXAMPLE.find("  # The packets to the phones").unwrap();
    let end = EXAMPLE.find("capture:").unwrap();
    let steps = (1..).zip(steps);
    let steps: Vec<_> = steps
        .map(|(number, step)| format!("  s{number}: {{{step}}}\n"))
        .collect();
    format!(
        "{}{}\n{}",
        &EXAMPLE[..start],
        steps.concat(),
        &EXAMPLE[end..]
    )
}

fn simulation(yaml: &str) -> (Simulation, Log) {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let simulation = Simulation::new(&scenario).unwrap();
    let log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    (simulation, log)
}

fn run(yaml: &str) -> Log {
    let (mut simulation, mut log) = simulation(yaml);
    simulation.sim.run_until(END, &mut log);
    log
}

#[test]
fn links_take_time_and_a_step_changes_it() {
    let change = "at: 5s, for: 5s, who: {interface: n3, from: upf, to: town}, do: change_limits";
    let yaml = with(&[&format!("{change}, delay: \"400%\"")]);
    // Every packet for itself, so that some are alone on the link.
    let yaml = yaml.replace("real_packets: \"10%\"", "real_packets: \"100%\"");
    let log = run(&yaml.replace("packets: 200", "packets: 10"));
    let millis = Duration::from_millis;
    let fastest = |ends, from: Time, to: Time| {
        let sent = log
            .on("n3", ends)
            .filter(|it| (from..to).contains(&it.sent));
        sent.map(|it| it.at.since(it.sent)).min().unwrap()
    };
    let (there, back) = (["upf", "town"], ["town", "upf"]);
    for (ends, from, to, delay) in [
        (there, 1, 5, 5),
        (there, 5, 10, 20),
        (there, 10, 20, 5),
        (back, 5, 10, 5),
        (["upf", "village"], 5, 10, 5),
    ] {
        let fastest = fastest(ends, seconds(from), seconds(to));
        // A packet also takes up to 11 microseconds at 1 Gbit/s.
        let expected = millis(delay)..millis(delay) + Duration::from_micros(20);
        assert!(expected.contains(&fastest), "{ends:?}, {from}: {fastest:?}");
    }
    // What is sent later never arrives earlier, also right after the step.
    for ends in [there, back] {
        let sent: Vec<_> = log.on("n3", ends).map(|it| it.sent).collect();
        assert!(sent.is_sorted(), "{ends:?}");
    }
    let n2 = log.on("n2", ["amf", ""]).map(|it| it.at.since(it.sent));
    assert_eq!(n2.min(), Some(millis(5)));
}

/// The example where nothing else than delays makes messages wait.
fn with_delays(delay: &str) -> String {
    let from = EXAMPLE.find("limits:\n").unwrap();
    let to = EXAMPLE.find("\ngnbs:\n").unwrap();
    let links = ["n2", "n3", "n4", "n6", "sbi"];
    let links = links.map(|link| format!("    {link}: {{delay: {delay}}}\n"));
    let start = &EXAMPLE[..from];
    let own = "    limits:\n      cell: {downlink: 80Mbps, uplink: 5Mbps, phones: 18}\n";
    let end = EXAMPLE[to..].replace(own, "");
    let digger = end.find("  # The packets to the phones").unwrap();
    let capture = end.find("capture:").unwrap();
    format!(
        "{start}limits:\n  cell: {{delay: {delay}}}\n  links:\n{}{}\n{}",
        links.concat(),
        &end[..digger],
        &end[capture..]
    )
}

/// The same, but every packet for itself.
fn with_single_packets(yaml: &str) -> String {
    let yaml = yaml.replace("real_packets: \"10%\"", "real_packets: \"100%\"");
    yaml.replace("packets: 200", "packets: 10")
}

/// Single packets so close together that some would overtake others.
fn with_many_packets(yaml: &str) -> String {
    let yaml = yaml.replace("{from: 0s, to: 1s}", "{from: 0s, to: 40ms}");
    let yaml = yaml.replace("packets: 200", "packets: 1");
    yaml.replace("uplink: {packets: 10", "uplink: {packets: 1")
}

/// It often falls faster than time passes, so that messages would overtake others if nothing kept their order.
const LONG_TAIL: &str = "{each_time: {median: 1ms, average: 39ms, at_most: 40ms}}";

impl Log {
    /// Nothing overtook on this interface, but some messages arrived together with one before them, because
    /// alone they would have been faster.
    fn assert_order(&self, on: &str, ends: [&str; 2]) {
        let mut last = BTreeMap::new();
        let mut held_up = 0;
        // In the order in which they arrive.
        for it in self.on(on, ends) {
            let (sent, at) = last.entry(&it.ends).or_insert((Time::ZERO, Time::ZERO));
            assert!(it.sent >= *sent, "{on}: something was overtaken");
            held_up += u32::from(it.sent > *sent && it.at == *at);
            (*sent, *at) = (it.sent, it.at);
        }
        assert!(held_up > 10, "{on}, {ends:?}: {held_up}");
    }
}

#[test]
fn delays_vary_as_written() {
    let yaml = with_delays("{each_time: {from: 2ms, to: 8ms}}");
    let log = run(&with_single_packets(&yaml));
    for on in ["radio", "n2", "n3", "n4", "n6", "sbi"] {
        let messages = log.on(on, ["", ""]);
        let taken: BTreeSet<_> = messages.map(|it| it.at.since(it.sent)).collect();
        let all = Duration::from_millis(2)..=Duration::from_millis(8);
        assert!(taken.iter().all(|took| all.contains(took)), "{on}");
        assert!(taken.len() > 50, "{on}: only {} times", taken.len());
    }
}

#[test]
fn nothing_overtakes_where_only_cells_have_delays_that_vary() {
    let yaml = with_delays("0s");
    let yaml = yaml.replace(
        "cell: {delay: 0s}",
        &format!("cell: {{delay: {LONG_TAIL}}}"),
    );
    run(&with_many_packets(&yaml)).assert_order("radio", ["", ""]);
}

#[test]
fn nothing_overtakes_where_only_one_gnb_has_delays_that_vary() {
    let yaml = with_delays("0s");
    let area = "    tracking_area: \"000001\"\n";
    let (start, end) = yaml.rsplit_once(area).unwrap();
    let own = format!("    limits:\n      links: {{n3: {{delay: {LONG_TAIL}}}}}\n");
    let log = run(&with_many_packets(&format!("{start}{area}{own}{end}")));
    log.assert_order("n3", ["village", "upf"]);
    log.assert_order("n3", ["upf", "village"]);
    assert!(log.on("n3", ["", "town"]).all(|it| it.at == it.sent));
}

#[test]
fn nothing_overtakes_where_only_one_upf_has_delays_that_vary() {
    let own = format!("{{upf: {{limits: {{links: {{n3: {{delay: {LONG_TAIL}}}}}}}}}}}");
    let network = format!("\nnetwork:\n  upfs: {own}\n");
    let yaml = with_delays("0s").replacen("\nnetwork:\n", &network, 1);
    let log = run(&with_many_packets(&yaml));
    log.assert_order("n3", ["", "upf"]);
    log.assert_order("n3", ["upf", ""]);
}

#[test]
fn nothing_overtakes_where_only_a_step_makes_a_delay_vary() {
    let yaml = with_delays("0s");
    let step = "  jitter: {at: 0s, for: 20s, who: {interface: n3}, do: change_limits, delay: ";
    let capture = yaml.find("capture:").unwrap();
    let (start, end) = yaml.split_at(capture);
    let log = run(&with_many_packets(&format!(
        "{start}{step}{LONG_TAIL}}}\n{end}"
    )));
    log.assert_order("n3", ["", "upf"]);
    log.assert_order("n3", ["upf", ""]);
}

#[test]
fn the_seed_decides_the_delays() {
    let words = |yaml: &str| {
        let (mut simulation, mut log) = simulation(yaml);
        log.events = Some(Vec::new());
        simulation.sim.run_until(seconds(5), &mut log);
        log.events.unwrap()
    };
    let yaml = with_delays("{each_time: {average: 5ms, at_most: 60ms}}");
    let same = words(&yaml);
    assert!(same == words(&yaml), "too many to show");
    let seed = yaml.lines().find(|line| line.starts_with("seed:")).unwrap();
    assert!(
        same != words(&yaml.replacen(seed, "seed: 987", 1)),
        "too many to show"
    );
}

/// Limits that are set later use the seed of the run too.
#[test]
fn limits_that_come_later_have_the_same_seed() {
    let first = |seed: u64| {
        let yaml = EXAMPLE.replacen("seed: 1", &format!("seed: {seed}"), 1);
        let (mut simulation, mut log) = simulation(&yaml);
        let varies = LinkLimits {
            delay: Random::Uniform {
                from: 0,
                to: 100_000_000,
            },
            ..LinkLimits::default()
        };
        let limits = NetworkLimits {
            links: [(LinkKind::N2, varies)].into(),
            ..NetworkLimits::default()
        };
        simulation.limit(&limits, Duration::ZERO);
        simulation.sim.run_until(seconds(2), &mut log);
        let mut all = log.on("n2", ["", "amf"]);
        all.next().map(|it| it.at.since(it.sent)).unwrap()
    };
    assert_eq!(first(1), first(1));
    assert_ne!(first(1), first(2));
}

#[test]
fn a_step_can_take_a_delay_away() {
    let step = "at: 3s, for: 5s, who: {interface: n3}, do: change_limits, delay: none";
    let yaml = with(&[step]);
    let log = run(&yaml.replace("rate: 1Gbps, delay: 5ms, queue: 2MB", "delay: 5ms"));
    let fastest = |from, to| {
        let sent = log
            .on("n3", ["", ""])
            .filter(|it| (seconds(from)..seconds(to)).contains(&it.sent));
        sent.map(|it| it.at.since(it.sent)).min().unwrap()
    };
    assert_eq!(fastest(0, 3), Duration::from_millis(5));
    assert_eq!(fastest(3, 8), Duration::ZERO);
    assert_eq!(fastest(8, 20), Duration::from_millis(5));
}

/// The step also makes the delay vary where it did not.
#[test]
fn a_step_makes_a_delay_vary() {
    let step = "at: 2s, for: 5s, who: {interface: n2}, do: change_limits, \
         delay: {each_time: {from: 20ms, to: 40ms}}";
    let log = run(&with(&[step]));
    let during = |from, to| -> BTreeSet<_> {
        let sent = log
            .on("n2", ["", ""])
            .filter(|it| (seconds(from)..seconds(to)).contains(&it.sent));
        sent.map(|it| it.at.since(it.sent)).collect()
    };
    assert_eq!(during(0, 2), [Duration::from_millis(5)].into());
    let varied = during(2, 7);
    assert!(varied.len() > 5, "{varied:?}");
    let all = Duration::from_millis(20)..=Duration::from_millis(40);
    assert!(varied.iter().all(|took| all.contains(took)), "{varied:?}");
}

#[test]
fn calls_between_functions_can_take_time() {
    let sbi = run(&EXAMPLE.replace("  links:\n", "  links:\n    sbi: {delay: 7ms}\n"));
    let took = |log: &Log| -> BTreeSet<_> {
        let calls = log.on("sbi", ["", ""]);
        calls.map(|it| it.at.since(it.sent)).collect()
    };
    assert_eq!(took(&sbi), [Duration::from_millis(7)].into());
    let step = "at: 0s, who: {interface: sbi, from: ausf}, do: change_limits, delay: 9ms";
    let log = run(&with(&[step]));
    let expected = [Duration::ZERO, Duration::from_millis(9)];
    assert_eq!(took(&log), expected.into());
    assert!(log.on("sbi", ["ausf", ""]).all(|it| it.at > it.sent));
}

#[test]
fn a_cell_carries_what_the_step_says() {
    let step = "at: 8s, for: 4s, who: village, do: change_limits, downlink";
    for (new, most) in [("\"25%\"", 20_u64), ("10Mbps", 10), ("none", u64::MAX)] {
        let log = run(&with(&[&format!("{step}: {new}")]));
        let during = |from: u64, to: u64| {
            let arrived = log.on("radio", ["village", ""]);
            let arrived = arrived.filter(|it| (seconds(from)..seconds(to)).contains(&it.at));
            8 * arrived.map(|it| it.octets).sum::<u64>() / (to - from)
        };
        // Large bursts go in parts of 10 ms, and one that began before can arrive in it. That is 0.33% of three seconds.
        assert!(during(9, 12) <= most.saturating_mul(1_003_400), "{new}");
        assert!(during(9, 12) >= most.min(60) * 980_000, "{new}");
        assert!(during(4, 8) <= 80_100_000 && during(4, 8) > 40_000_000);
        assert!(during(13, 20) <= 80_100_000 && during(13, 20) > 40_000_000);
    }
}

#[test]
fn a_change_can_repeat() {
    let step = "at: 8s, for: 1s, every: 3s, times: 2, who: village, do: change_limits, \
                downlink: 1Mbps";
    let log = run(&with(&[step]));
    let during = |from: u64, to: u64| {
        let arrived = log.on("radio", ["village", ""]);
        let arrived = arrived.filter(|it| (seconds(from)..seconds(to)).contains(&it.at));
        8 * arrived.map(|it| it.octets).sum::<u64>() / (to - from)
    };
    // The delay is 4 ms, so a little of the time before arrives in it.
    for (from, is_slow) in [(8, true), (9, false), (11, true), (12, false), (14, false)] {
        assert_eq!(during(from, from + 1) < 2_000_000, is_slow, "from {from}");
    }
}

/// With a small `scale`, a share of a queue can be less than that.
#[test]
fn the_longest_packet_fits_into_a_share_of_a_scaled_queue() {
    let of_n3 = ("interface: n3", "queue");
    let of_upf = ("upf", "user_plane");
    for (who, key) in [of_n3, of_upf] {
        // Of 20 kB, these are 200 B and 2 kB.
        let short = after_a_share(who, key, "1%");
        let is_same = ["10%", "20%"].map(|share| after_a_share(who, key, share) == short);
        assert_eq!(is_same, [true, false], "{who}");
    }
}

/// What happens with 1% of the phones if the queue of this limit gets smaller.
fn after_a_share(who: &str, key: &str, share: &str) -> Vec<String> {
    let (limit, change) = match key {
        "queue" => (
            "",
            format!("who: {{{who}}}, do: change_limits, queue: {share}"),
        ),
        _ => (
            "  functions: {upf: {user_plane: {rate: 1Gbps, queue: 2MB}}}\n",
            format!("who: {who}, do: change_limits, {key}: {{queue: {share}}}"),
        ),
    };
    let limits = format!("limits:\n  scale: 1%\n{limit}");
    let yaml = with(&[&format!("at: 5s, {change}")]).replacen("limits:\n", &limits, 1);
    let (mut simulation, mut log) = simulation(&yaml);
    log.events = Some(Vec::new());
    simulation.sim.run_until(END, &mut log);
    log.events.unwrap()
}

/// Nobody has to leave when the number falls. A gNB that starts again takes as many as before.
#[test]
fn a_gnb_takes_as_many_phones_as_the_step_says() {
    let step = "at: 0s, for: 6s, who: village, do: change_limits, phones: 7";
    let log = run(&with(&[step]));
    assert_eq!(log.most(seconds(0), seconds(6)), 7);
    // Some who were turned away wait for longer than the run.
    assert!((8..=18).contains(&log.most(seconds(6), END)));

    let step = "at: 8s, for: 7s, who: village, do: change_limits, phones: 7";
    let log = run(&with(&[step]));
    assert_eq!(log.most(seconds(0), seconds(8)), 18);
    assert!(log.here.len() == 18 && !log.counts.iter().any(|(at, _)| *at > seconds(8)));

    let log = run(&with(&[
        step,
        "at: 10s, who: village, do: restart, fault: true",
    ]));
    assert_eq!(log.most(seconds(10), seconds(15)), 7);
    assert!((8..=18).contains(&log.most(seconds(15), END)));

    // One that is off hears of a change when it starts.
    let log = run(&with(&[
        "at: 8s, for: 4s, who: village, do: fail",
        "at: 9s, who: village, do: change_limits, phones: 7",
    ]));
    assert_eq!(log.told, [(12, 7)]);
    assert_eq!(log.most(seconds(12), END), 7);
}

/// Like for slices: of several steps, the one that began last counts, and without it the others.
#[test]
fn the_newest_change_of_a_number_counts() {
    let village = "who: village, do: change_limits";
    let log = run(&with(&[
        &format!("at: 0s, for: 12s, {village}, phones: 7, downlink: 1Mbps"),
        &format!("at: 3s, for: 5s, {village}, phones: 2"),
        &format!("at: 9s, for: 9s, {village}, downlink: 10Mbps"),
        // It ends while the newer one holds, which changes nothing.
        &format!("at: 13s, for: 2s, {village}, phones: 12"),
        &format!("at: 14s, {village}, phones: 9"),
    ]));
    let during = |from: u64, to: u64| {
        let arrived = log.on("radio", ["village", ""]);
        let arrived = arrived.filter(|it| (seconds(from)..seconds(to)).contains(&it.at));
        8 * arrived.map(|it| it.octets).sum::<u64>() / (to - from)
    };
    assert!(during(4, 9) < 1_100_000);
    assert!((5_000_000..10_100_000).contains(&during(10, 18)));

    assert_eq!(
        log.told,
        [(0, 7), (3, 2), (8, 7), (12, 18), (13, 12), (14, 9)]
    );
}

/// Nobody sends such a message, so a step can only wait until it arrives.
#[test]
fn a_step_waits_for_what_a_cell_gives_back() {
    let moving = include_str!("../../../../scenarios/moving-phones.yaml");
    let yaml = moving
        .replacen(
            "\nradio:\n",
            "\nlimits: {cell: {downlink: 1Mbps, uplink: 100kbps}}\nradio:\n",
            1,
        )
        .replacen(
            "\ntimeline:\n",
            "\ntimeline:\n  back: {when: {kind: received, name: NotSent}, who: udm, do: restart}\n",
            1,
        )
        .replacen(
            "    preset: simple_phone/1\n",
            "    preset: simple_phone/1\n    traffic: {app: {every: 1s, uplink: \
             {packets: 5, octets: 1000}, downlink: {packets: 50, octets: 1300}}}\n",
            1,
        );
    let log = run(&yaml);
    assert!(log.given_back.is_some());
    assert_eq!(log.waited_for, log.given_back);
}

/// It begins in the moment of the row, also if the run was saved before.
#[test]
fn a_step_waits_until_something_is_full() {
    for (event, wanted) in [
        (
            "limit: downlink, node: village, name: Full",
            Limit::Downlink,
        ),
        (
            "limit: downlink, peer: villagers, name: Dropped",
            Limit::Downlink,
        ),
    ] {
        let step = format!("when: {{kind: limit, {event}}}, who: udm, do: restart");
        let narrow = "at: 2s, who: village, do: change_limits, downlink: 1Mbps";
        let yaml = with(&[narrow, &step]);
        let is_it = |event: &LimitEvent| match event {
            LimitEvent::Full { limit, .. } | LimitEvent::Dropped { limit, .. } => *limit == wanted,
            _ => false,
        };
        let (mut simulation, mut before) = simulation(&yaml);
        simulation.sim.run_until(seconds(1), &mut before);
        let saved = serde_json::to_string(&simulation.sim).unwrap();
        let mut restored: Sim<AnyNode, Between> = serde_json::from_str(&saved).unwrap();
        let logs = [&mut simulation.sim, &mut restored].map(|sim| {
            let mut log = Reaction::default();
            sim.run_until(END, &mut log);
            log
        });
        for log in &logs {
            let (began, cause) = log
                .began
                .unwrap_or_else(|| panic!("{event} {}", log.limits.len()));
            let mut rows = log.limits.iter().filter(|(_, id, _)| Some(*id) == cause);
            let (time, _, event) = rows.next().expect("the row that it waited for");
            assert!(*time == began && is_it(event), "{event:?}");
        }
        assert_eq!(logs[0].began, logs[1].began);
    }
}

/// The phones that a gNB takes are a limit too.
#[test]
fn a_step_waits_until_no_phone_finds_room() {
    let step = "when: {kind: limit, limit: phones, name: Full}, who: udm, do: restart";
    let (mut simulation, _) = simulation(&with(&[step]));
    let mut log = Reaction::default();
    simulation.sim.run_until(END, &mut log);
    assert_eq!(log.began.map(|(_, cause)| cause), log.phones_full.map(Some));
}

/// So are the rates that the core sets. A phone and a UPF don't name another end, but a gNB does.
#[test]
fn a_step_waits_until_a_rate_is_too_low() {
    for (rate, event, node) in [
        (
            "slice: \"1\", session_rate: {uplink: 10kbps}",
            "limit: session_rate, node: PHONES",
            "phone",
        ),
        (
            "slice: \"1\", session_rate: {downlink: 10kbps}",
            "limit: session_rate, node: upf",
            "upf",
        ),
        (
            "phone_rate: {downlink: 10kbps}",
            "limit: phone_rate, peer: PHONES, name: Dropped",
            "gnb",
        ),
    ] {
        let change = format!("at: 2s, who: pcf, do: change_policy, {rate}");
        let step = format!("when: {{kind: limit, {event}}}, who: udm, do: restart");
        let step = step.replace("PHONES", "villagers");
        let yaml = with(&[&change, &step]);
        let yaml = yaml.replacen("\nnetwork:\n", "\nnetwork:\n  pcf: {}\n", 1);
        let (mut simulation, _) = simulation(&yaml);
        let names = &simulation.names;
        let mut log = Reaction::default();
        simulation.sim.run_until(END, &mut log);
        let (_, cause) = log.began.unwrap_or_else(|| panic!("{event}"));
        let mut dropped = log.above_rates.iter().filter(|(_, kind, phone)| {
            let phone = phone.map(|phone| &names[&phone]);
            *kind == node && phone.is_none_or(|phone| phone.starts_with("villagers"))
        });
        assert_eq!(dropped.next().map(|(id, ..)| *id), cause, "{event}");
    }
}

/// And that of a flow of its own. The gNB drops what is more from the phones, and the UPF what is more for them.
#[test]
fn a_step_waits_until_the_rate_of_a_flow_is_too_low() {
    let example = include_str!("../../../../scenarios/calls.yaml");
    let example = example.replace(
        "highest: {uplink: 2Mbps, downlink: 2Mbps}",
        "highest: {uplink: 1kbps, downlink: 1kbps}",
    );
    let example = example.replace(
        "guaranteed: {uplink: 1Mbps, downlink: 1Mbps}",
        "guaranteed: {uplink: 1kbps, downlink: 1kbps}",
    );
    for (event, node) in [("node: upf", "upf"), ("peer: people", "gnb")] {
        let step = format!(
            "\ntimeline:\n  react: {{when: {{kind: limit, limit: flow_rate, {event}}}, who: udm, do: restart}}\n"
        );
        let (mut simulation, _) = simulation(&example.replacen("\ntimeline:\n", &step, 1));
        let mut log = Reaction::default();
        simulation.sim.run_until(seconds(5), &mut log);
        let (_, cause) = log.began.unwrap_or_else(|| panic!("{event}"));
        let mut dropped = log.of_flows.iter().filter(|(_, kind)| *kind == node);
        assert_eq!(dropped.next().map(|(id, _)| *id), cause, "{event}");
    }
}

/// And what a phone may use in a slice.
#[test]
fn a_step_waits_until_the_rate_of_a_slice_is_too_low() {
    let example = include_str!("../../../../scenarios/calls.yaml");
    let example = example.replacen(
        "  plain:\n",
        "  plain:\n    slice_rate: {\"1\": {uplink: 1kbps, downlink: 1kbps}}\n",
        1,
    );
    let step = "\ntimeline:\n  react: {when: {kind: limit, limit: slice_rate, peer: people}, who: udm, do: restart}\n";
    let (mut simulation, _) = simulation(&example.replacen("\ntimeline:\n", step, 1));
    let mut log = Reaction::default();
    simulation.sim.run_until(seconds(5), &mut log);
    let (_, cause) = log.began.expect("the rate is too low");
    let mut dropped = log.above_rates.iter().filter(|(_, kind, _)| *kind == "gnb");
    assert_eq!(dropped.next().map(|(id, ..)| *id), cause);
}

/// The data of a contract is one too, if it stops the phone.
#[test]
fn a_step_waits_until_the_data_of_a_contract_is_used_up() {
    let step = "\ntimeline:\n  react: {when: {kind: limit, limit: included_data, node: upf, name: \
                Dropped}, who: udm, do: restart}\n";
    let example = include_str!("../../../../scenarios/included-data.yaml");
    let (mut simulation, _) = simulation(&example.replacen("\ntimeline:\n", step, 1));
    let mut log = Reaction::default();
    simulation.sim.run_until(seconds(40), &mut log);
    let (_, cause) = log.began.expect("the data is used up");
    let stopped = log
        .above_rates
        .iter()
        .find(|(_, kind, _)| *kind == "stopped");
    assert_eq!(stopped.map(|(id, ..)| *id), cause);
}

/// What a step waited for.
#[derive(Default)]
struct Reaction {
    /// When the step began that restarts the UDM, and because of what.
    began: Option<(Time, Option<EventId>)>,
    limits: Vec<(Time, EventId, LimitEvent)>,
    phones_full: Option<EventId>,
    /// The packets above a rate, with the kind of node that dropped them, and the phone if it says so.
    above_rates: Vec<(EventId, &'static str, Option<NodeId>)>,
    /// Those above the rate of their flow.
    of_flows: Vec<(EventId, &'static str)>,
}

impl Observer<AnyNode> for Reaction {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Limit(limit)) => {
                self.limits.push((event.time, event.id, limit.clone()));
            }
            EventKind::Reported(Event::Gnb(gnb::Event::Full)) => {
                self.phones_full.get_or_insert(event.id);
            }
            EventKind::Reported(report) if report.is_above_rate() => {
                match report {
                    Event::Upf(upf::Event::AboveRate { flow: Some(_), .. }) => {
                        self.of_flows.push((event.id, "upf"));
                    }
                    Event::Gnb(gnb::Event::AboveRate {
                        rate: gnb::Rate::Flow(_),
                        ..
                    }) => self.of_flows.push((event.id, "gnb")),
                    _ => {}
                }
                let (node, phone) = match report {
                    Event::Phone(_) => ("phone", Some(event.node)),
                    Event::Gnb(gnb::Event::AboveRate { phone, .. }) => ("gnb", Some(*phone)),
                    Event::Upf(upf::Event::Stopped { .. }) => ("stopped", None),
                    _ => ("upf", None),
                };
                self.above_rates.push((event.id, node, phone));
            }
            EventKind::Reported(Event::Step(StepEvent::Began { event: seen, .. }))
                if seen.is_some() =>
            {
                self.began.get_or_insert((event.time, *seen));
            }
            _ => {}
        }
    }
}

/// Also while a step holds, and while messages wait.
#[test]
fn a_saved_run_goes_on_as_the_original() {
    goes_on(EXAMPLE);
    goes_on(&with_delays("{each_time: {average: 9ms}}"));
}

fn goes_on(yaml: &str) {
    let (mut simulation, mut log) = simulation(yaml);
    simulation.sim.run_until(seconds(12), &mut log);
    let saved = serde_json::to_string(&simulation.sim).unwrap();
    let mut restored: Sim<AnyNode, Between> = serde_json::from_str(&saved).unwrap();
    let logs = [&mut simulation.sim, &mut restored].map(|sim| {
        let mut log = Log {
            names: log.names.clone(),
            sent: log.sent.clone(),
            events: Some(Vec::new()),
            ..Log::default()
        };
        sim.run_until(END, &mut log);
        log.events.unwrap()
    });
    assert!(logs[0].len() > 1000);
    assert!(logs[0].iter().eq(&logs[1]), "the same events");
}
