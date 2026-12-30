//! Limits that a scenario sets and changes, in the network of `scenarios/crowded-cell.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use rusty_core_gnb::{self as gnb, Downlink};
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, Between, Event, Limit, LimitEvent, Message, Simulation, StepEvent, Timer,
};
use rusty_core_sim::Sim;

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
                effect: FaultEffect::Restarted,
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

/// What a step waited for.
#[derive(Default)]
struct Reaction {
    /// When the step began that restarts the UDM, and because of what.
    began: Option<(Time, Option<EventId>)>,
    limits: Vec<(Time, EventId, LimitEvent)>,
    phones_full: Option<EventId>,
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
    let (mut simulation, mut log) = simulation(EXAMPLE);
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
