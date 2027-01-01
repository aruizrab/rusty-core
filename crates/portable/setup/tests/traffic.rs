//! The traffic of groups of phones through the whole core, against `scenarios/traffic.yaml`.

use rusty_core_codec::traffic::Amount;
use rusty_core_gnb::Downlink;
use rusty_core_node::{EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Between, Event, Message, Simulation, Timer};
use rusty_core_sim::Sim;
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue::{self as ue, TrafficCounts};

const EXAMPLE: &str = include_str!("../../../../scenarios/traffic.yaml");
const APPS: &str = include_str!("../../../../scenarios/apps.yaml");

fn edited(changes: &[(&str, &str)]) -> String {
    changed(EXAMPLE, changes)
}

fn changed(example: &str, changes: &[(&str, &str)]) -> String {
    let mut yaml = example.to_owned();
    for (from, to) in changes {
        assert!(yaml.contains(from), "the example does not contain {from:?}");
        yaml = yaml.replace(from, to);
    }
    yaml
}

/// What phones report about their traffic, by name, and how many packets crossed N3.
#[derive(Default)]
struct Log {
    phones: BTreeMap<String, Vec<(u64, ue::Event)>>,
    on_n3: usize,
    /// How often the core called a phone that slept.
    calls: usize,
}

struct Watch<'a>(&'a Simulation, Log);

impl Observer<AnyNode> for Watch<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let report = match event.kind {
            EventKind::Reported(Event::Phone(report)) => report,
            EventKind::Sent { message, .. } => {
                self.1.on_n3 += usize::from(matches!(message.with_keys(), Message::N3(_)));
                let call = matches!(message.with_keys(), Message::Downlink(Downlink::Page(_)));
                self.1.calls += usize::from(call);
                return;
            }
            _ => return,
        };
        if matches!(
            report,
            ue::Event::BurstSent { .. }
                | ue::Event::BurstNotSent { .. }
                | ue::Event::TrafficOrdered { .. }
        ) {
            let phone = self.0.names[&event.node].clone();
            let events = self.1.phones.entry(phone).or_default();
            events.push((event.time.as_nanos(), report.clone()));
        }
    }
}

/// What one phone did, and when, and how much it was in the end.
type Phone<'a> = (&'a String, &'a Vec<(u64, ue::Event)>, &'a TrafficCounts);

/// What is left of a run at its end.
struct Run {
    log: Log,
    phones: BTreeMap<String, TrafficCounts>,
    /// The phones whose traffic may get lost.
    uncounted: Vec<String>,
    /// What the last line of the run says.
    totals: String,
    /// What is not as it should be.
    wrong: Vec<String>,
    /// Uplink, downlink and what was dropped, for all sessions in the UPF.
    upf: [Amount; 3],
}

impl Run {
    fn new(yaml: &str) -> Self {
        let scenario = Scenario::parse(yaml).expect("a valid scenario");
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let mut sim = simulation.sim.clone();
        let mut watch = Watch(&simulation, Log::default());
        sim.run_until(Time::ZERO.after(scenario.stop.at), &mut watch);
        let uncounted = sim.hook().expected.uncounted_traffic.iter();
        let uncounted = uncounted.map(|id| simulation.names[id].clone());
        let mut run = Self {
            log: watch.1,
            phones: BTreeMap::new(),
            uncounted: uncounted.collect(),
            totals: String::new(),
            wrong: Vec::new(),
            upf: [Amount::default(); 3],
        };
        for (id, node) in sim.nodes() {
            match node {
                AnyNode::Phone(phone) => {
                    let name = simulation.names[&id].clone();
                    run.phones.insert(name, phone.traffic());
                }
                AnyNode::Upf(upf) => {
                    for (_, session) in upf.sessions() {
                        let traffic = session.traffic();
                        let found = [traffic.uplink, traffic.downlink, traffic.dropped];
                        for (all, found) in run.upf.iter_mut().zip(found) {
                            *all = all.plus(found);
                        }
                    }
                }
                _ => {}
            }
        }
        simulation.sim = sim;
        let (totals, wrong) = simulation.outcome();
        run.totals = totals.to_string();
        run.wrong = wrong;
        run
    }

    /// All phones together.
    fn sent_and_received(&self) -> [Amount; 2] {
        let counts = self.phones.values();
        counts.fold([Amount::default(); 2], |[sent, received], counts| {
            [sent.plus(counts.sent), received.plus(counts.received)]
        })
    }

    /// What the phones of a group did.
    fn group(&self, name: &str) -> Vec<Phone<'_>> {
        let phones = self.log.phones.iter();
        let phones = phones.filter(|(phone, _)| phone.starts_with(&format!("{name}-")));
        phones
            .map(|(phone, events)| (phone, events, &self.phones[phone]))
            .collect()
    }
}

#[test]
fn every_packet_arrives_and_the_upf_counts_it() {
    let run = Run::new(EXAMPLE);
    let [sent, received] = run.sent_and_received();
    assert_eq!(run.upf, [sent, received, Amount::default()]);
    assert!(sent.packets > 10_000 && received.packets > 1000);
    for (phone, counts) in &run.phones {
        assert_eq!(counts.received, counts.wanted, "{phone}");
        assert_eq!(counts.bursts_not_sent, 0, "{phone}");
    }
    // From 3 s to 28 s.
    let camera = run.phones["cameras-1"];
    let (packets, octets) = (26 * 100, 26 * 100 * 1358);
    assert_eq!(camera.sent, Amount { packets, octets });
    let (packets, octets) = (26 * 5, 26 * 5 * 60);
    assert_eq!(camera.received, Amount { packets, octets });
}

/// Sending fewer messages must not change the result.
#[test]
fn examples_count_like_real_packets() {
    let none = Run::new(&edited(&[("\"10%\"", "\"0%\"")]));
    let all = Run::new(&edited(&[("\"10%\"", "\"100%\""), ("\"0%\"", "\"100%\"")]));
    assert_eq!(none.phones, all.phones);
    assert_eq!(none.upf, all.upf);
    assert_eq!(none.log.phones, all.log.phones);
    let [uplink, downlink, _] = all.upf;
    assert_eq!(all.log.on_n3 as u64, uplink.packets + downlink.packets);
    assert!(none.log.on_n3 * 5 < all.log.on_n3, "{}", none.log.on_n3);
}

#[test]
fn a_group_sends_the_same_whatever_the_others_do() {
    let original = Run::new(EXAMPLE);
    let people = original.group("people");
    assert!(people.len() > 10);
    for change in [
        ("count: 30", "count: 60"),
        ("simple_camera/1", "simple_phone/1"),
        ("every: 5s", "every: 700ms"),
        ("cameras", "aliens"),
        ("\"0%\"", "\"100%\""),
    ] {
        let changed = Run::new(&edited(&[change]));
        assert_eq!(changed.group("people"), people, "{change:?}");
    }
    let other_seed = Run::new(&edited(&[("seed: 1", "seed: 2")]));
    assert_ne!(other_seed.group("people"), people);
}

#[test]
fn a_phone_that_the_core_refuses_sends_nothing() {
    let refused = (
        "simple_camera/1",
        "simple_camera/1\n    subscription: wrong_key",
    );
    let run = Run::new(&edited(&[refused]));
    let camera = run.phones["cameras-1"];
    assert_eq!(camera, TrafficCounts::default());
}

#[test]
fn a_saved_run_goes_on_with_its_traffic() {
    for (yaml, saved, end) in [(EXAMPLE, 7, 15), (APPS, 50, 70)] {
        let scenario = Scenario::parse(yaml).unwrap();
        let mut sim = Simulation::new(&scenario).unwrap().sim;
        sim.run_until(Time::from_nanos(saved * 1_000_000_000), &mut ());
        let text = serde_json::to_string(&sim).unwrap();
        let mut restored: Sim<AnyNode, Between> = serde_json::from_str(&text).unwrap();
        let end = Time::from_nanos(end * 1_000_000_000);
        sim.run_until(end, &mut ());
        restored.run_until(end, &mut ());
        assert_eq!(
            serde_json::to_string(&restored).unwrap(),
            serde_json::to_string(&sim).unwrap()
        );
    }
}

/// It opens its data session again each time, and its traffic goes on with it.
#[test]
fn traffic_goes_on_after_each_registration() {
    let steps = "timeline:
  again: {at: 10500ms, who: cameras-1, do: register}
  leave: {at: 10500ms, who: cameras-2, do: switch_off}
  return: {at: 20500ms, who: cameras-2, do: register}
  gone: {at: 20500ms, who: cameras-3, do: deregister}
  other: {at: 20500ms, who: cameras-4, do: open_session, session: 2}
  other-ends: {at: 22500ms, who: cameras-4, do: close_session, session: 2}
";
    let yaml = edited(&[("timeline:\n", steps)]);
    let run = Run::new(&yaml);
    let sent = |phone: &str| {
        let events = run.log.phones[phone].iter();
        let sent = events.filter(|(_, event)| matches!(event, ue::Event::BurstSent { .. }));
        let seconds = sent.map(|(time, _)| time / 1_000_000_000);
        seconds.collect::<Vec<_>>()
    };
    // Each has its session a second after it registers, and sends for the first time a second
    // later.
    let seconds = |ranges: &[std::ops::RangeInclusive<u64>]| {
        let seconds = ranges.iter().cloned().flatten();
        seconds.collect::<Vec<_>>()
    };
    assert_eq!(sent("cameras-1"), seconds(&[3..=10, 12..=28]));
    assert_eq!(sent("cameras-2"), seconds(&[3..=10, 22..=28]));
    assert_eq!(sent("cameras-3"), (3..=20).collect::<Vec<_>>());
    assert_eq!(sent("cameras-4"), (3..=28).collect::<Vec<_>>());

    // What was under way when a phone let go of its session may be lost.
    assert_eq!(run.uncounted, ["cameras-1", "cameras-2", "cameras-3"]);
}

/// Nobody can say what a phone gets that misbehaves, no matter whether it began before its
/// traffic. After its next registration it is like others, unless traffic was under way.
#[test]
fn traffic_of_phones_that_misbehave_is_not_checked() {
    let steps = "timeline:
  before: {at: 1500ms, who: cameras-1, do: replay, every: 200ms, times: 7}
  after: {at: 2500ms, who: cameras-2, do: replay, every: 200ms, times: 7}
  in-time: {at: 1500ms, who: cameras-3, do: replay}
  other: {at: 1600ms, who: cameras-3, do: open_session, session: 2}
  in-time-again: {at: 1700ms, who: cameras-3, do: register}
";
    let run = Run::new(&edited(&[("timeline:\n", steps)]));
    assert_eq!(run.uncounted, ["cameras-1", "cameras-2"]);
}

/// How many bursts of a stream a group sent, and how many octets they had.
fn of_stream(run: &Run, group: &str, wanted: &str) -> (u64, u64) {
    let mut found = (0, 0);
    for (_, events, _) in run.group(group) {
        for (_, event) in events {
            if let ue::Event::BurstSent { stream, amount, .. } = event
                && **stream == *wanted
            {
                found = (found.0 + 1, found.1 + amount.octets);
            }
        }
    }
    found
}

#[test]
fn phones_have_several_streams_and_hosts_wake_them_up() {
    let run = Run::new(APPS);
    assert_eq!(run.uncounted, [""; 0]);
    for (phone, counts) in &run.phones {
        assert_eq!(counts.received, counts.wanted, "{phone}");
        assert_eq!(counts.repeated, Amount::default(), "{phone}");
        assert_eq!(counts.bursts_not_sent, 0, "{phone}");
    }
    assert!(of_stream(&run, "people", "video").0 > 20 * 50);
    assert!(of_stream(&run, "people", "photos").0 > 10);
    for (phone, events, counts) in run.group("pagers") {
        let [(_, ue::Event::TrafficOrdered { stream, .. })] = &events[..] else {
            panic!("{phone}: {events:?}");
        };
        assert_eq!(&**stream, "messages");
        assert!(counts.wanted.packets > 0, "{phone}");
        assert_eq!(counts.sent.packets, 1, "{phone}");
    }
    assert!(run.log.calls > 20, "{}", run.log.calls);
}

/// What a scenario says is what a long run has on average.
#[test]
fn a_long_run_has_the_averages_of_its_scenario() {
    let yaml = changed(
        APPS,
        &[
            ("    inactivity_timer: 10s\n", ""),
            (
                "count: 20\n    first_supi: imsi-999700000000001",
                "count: 100\n    first_supi: imsi-999700000000001",
            ),
            ("at: 2min", "at: 20min"),
        ],
    );
    let run = Run::new(&yaml);
    let near = |found: u64, expected: u64, percent: u64, what: &str| {
        let allowed = expected * percent / 100;
        assert!(
            found.abs_diff(expected) < allowed,
            "{what}: {found}, not {expected}"
        );
    };
    let (videos, octets) = of_stream(&run, "people", "video");
    near(videos, 100 * 600, 1, "videos");
    assert_eq!(octets, videos * 1000);
    let (photos, octets) = of_stream(&run, "people", "photos");
    near(photos, 100 * 20, 10, "photos");
    // `at_most` takes a part of the average away.
    let average = octets / photos;
    assert!((600_000..800_000).contains(&average), "{average}");
    // 70% at 1 Mbit/s and 30% at 4 Mbit/s.
    let people = run.group("people");
    let received = people.iter().map(|(.., counts)| counts.received.octets);
    near(
        received.sum(),
        100 * 1200 * 1_900_000 / 8,
        15,
        "octets of videos",
    );
}

#[test]
fn streams_can_use_different_sessions() {
    let run = Run::new(&edited(&[
        (
            "        uplink: {packets: 2, octets: 200}\n",
            "        uplink: {packets: 2, octets: 200}\n      news:\n        every: 1s\n        session: 2\n        downlink: {packets: 1, octets: 100}\n",
        ),
        (
            "timeline:\n",
            "timeline:\n  second: {at: 15s, who: meters, do: open_session, session: 2}\n  end: {at: 20s, who: meters-1, do: close_session, session: 2}\n",
        ),
    ]));
    assert_eq!(run.uncounted, ["meters-1"]);
    for (phone, events, counts) in run.group("meters") {
        if phone != "meters-1" {
            assert_eq!(counts.received, counts.wanted, "{phone}");
            // The first one a second after the order, the last one before 29 s.
            assert_eq!(counts.received.packets, 13, "{phone}");
        }
        for (_, event) in events {
            let (ue::Event::BurstSent {
                session, stream, ..
            }
            | ue::Event::TrafficOrdered {
                session, stream, ..
            }) = event
            else {
                panic!("{phone}: {event:?}");
            };
            assert_eq!(session.get(), if **stream == *"news" { 2 } else { 1 });
        }
    }
}

/// Neither the copies of an order nor those of its packets count twice.
#[test]
fn copies_are_told_apart() {
    let faults = "timeline:\n  copies: {at: 0s, who: {interface: n3}, do: duplicate}\n";
    let without = Run::new(APPS);
    let run = Run::new(&changed(APPS, &[("timeline:\n", faults)]));
    let mut repeated = 0;
    for (phone, counts) in &run.phones {
        assert_eq!(counts.wanted, without.phones[phone].wanted, "{phone}");
        assert_eq!(counts.received, counts.wanted, "{phone}");
        repeated += counts.repeated.packets;
    }
    assert!(repeated > 1000, "{repeated}");
    let told = format!(", {repeated} packets received again");
    assert!(run.totals.contains(&told), "{}", run.totals);
}

/// A phone that gets its packets in one stream, with these steps on their way.
fn downloads(app: &str, faults: &str) -> (TrafficCounts, String) {
    let yaml = format!(
        "
format: 2
seed: 1
network: {{plmn: 999-70, slices: ['1']}}
gnbs: {{gnb: {{id: 000001/24, tracking_area: '000001'}}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb]
    open_session_after: 1s
    real_packets: '100%'
    traffic: {{app: {app}}}
timeline:
  start: {{at: 1s, who: g, do: register}}
{faults}
capture: {{interfaces: []}}
stop: {{at: 45s}}"
    );
    let run = Run::new(&yaml);
    (run.phones["g-1"], run.totals)
}

/// What comes late is no copy, however much of a burst it is.
#[test]
fn late_packets_of_a_large_burst_are_no_copies() {
    for (app, chance) in [
        ("{every: 5s, downlink: {size: 5MB}}", "10%"),
        (
            "{every: 20s, downlink: {packets: 10000, octets: 1000}}",
            "50%",
        ),
    ] {
        let late = format!(
            "  late: {{at: 0s, do: delay, by: 300ms, chance: '{chance}', who: {{interface: n3}}}}"
        );
        let (counts, totals) = downloads(app, &late);
        assert!(counts.wanted.packets >= 20_000, "{counts:?}");
        assert_eq!(counts.received, counts.wanted);
        let zero = Amount::default();
        assert_eq!([counts.repeated, counts.too_late], [zero; 2], "{totals}");

        let copies = format!(
            "{late}\n  copies: {{at: 21500ms, for: 2s, do: duplicate, who: {{interface: n3}}}}"
        );
        let (counts, _) = downloads(app, &copies);
        assert_eq!(counts.received, counts.wanted);
        assert!(counts.repeated.packets > 1000, "{counts:?}");
        assert_eq!(counts.too_late, zero);
    }
}

/// Nobody can remember everything, but then nobody claims to know.
#[test]
fn packets_that_are_much_too_late_are_not_called_copies() {
    let app = "{every: 100ms, downlink: {packets: 200, octets: 100}}";
    let late =
        "  late: {at: 0s, for: 25s, do: delay, by: 15s, chance: '10%', who: {interface: n3}}";
    let (counts, totals) = downloads(app, late);
    assert_eq!(counts.repeated, Amount::default());
    assert!(counts.too_late.packets > 1000, "{counts:?}");
    assert_eq!(counts.received.plus(counts.too_late), counts.wanted);
    let told = format!(
        ", {} packets too late to know whether they came again",
        counts.too_late.packets
    );
    assert!(totals.contains(&told), "{totals}");
}

/// The UPF keeps only so many packets for a phone that sleeps. The run says how many it dropped, and
/// still finds out if others are missing.
#[test]
fn large_bursts_for_phones_that_sleep_lose_some() {
    let old = "downlink: {packets: {each_time: {from: 1, to: 5}}, octets: {from: 100, to: 1358}}";
    let large = |packets: &str, more: &[(&str, &str)]| {
        let burst = format!("downlink: {{packets: {packets}, octets: 100}}");
        Run::new(&changed(APPS, &[&[(old, &*burst)], more].concat()))
    };
    let small = large("32", &[]);
    assert_eq!(small.wrong, [""; 0]);
    assert!(!small.totals.contains("dropped"), "{}", small.totals);

    let run = large("33", &[]);
    assert_eq!(run.wrong, [""; 0]);
    assert_eq!(run.uncounted, [""; 0]);
    let counts = run.phones.values();
    let missing: u64 = counts
        .map(|counts| counts.wanted.packets - counts.received.packets)
        .sum();
    assert!(missing > 20, "{missing}");
    let told =
        format!(", {missing} packets dropped because too many waited for a phone in the UPF");
    assert!(run.totals.ends_with(&told), "{}", run.totals);

    // Here others are lost too.
    let all = "timeline:\n  lose: {at: 6s, for: 40s, who: {interface: n6}, do: drop}\n";
    let worse = large("33", &[("timeline:\n", all)]);
    assert!(
        worse.wrong.iter().any(|it| it.starts_with("pagers-")),
        "{:?}",
        worse.wrong
    );
}

/// Two streams that hosts begin, for one phone.
fn two_streams(more: &str, [first, second]: [&str; 2], steps: &str, stop: u32) -> Run {
    Run::new(&format!(
        "format: 2
seed: 3
network: {{plmn: 999-70, slices: [1]}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\"{more}}}
phones: {{}}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    open_session_after: 1s
    traffic:
      a: {{{first}}}
      b: {{{second}}}
timeline:
  join: {{at: 1s, who: g, do: register}}
{steps}capture: {{interfaces: []}}
stop: {{at: {stop}s}}
"
    ))
}

/// Each burst of the second stream loses some while the phone sleeps, more often than a phone can
/// remember. That is no reason to take what comes later for copies.
#[test]
fn many_gaps_make_no_copies() {
    let run = two_streams(
        ", inactivity_timer: 3s",
        [
            "every: 10s, downlink: {packets: 1, octets: 100}",
            "every: 29s, downlink: {packets: 45, octets: 100}",
        ],
        "",
        9000,
    );
    assert_eq!(run.wrong, [""; 0]);
    let counts = run.phones["g-1"];
    assert!(counts.wanted.packets - counts.received.packets > 256 * 5);
    assert_eq!(counts.repeated, Amount::default());
}

/// A fifth of the packets is late, so others of the same burst overtake them.
#[test]
fn packets_that_overtake_others_are_no_copies() {
    let run = two_streams(
        "",
        [
            "every: 1s, downlink: {packets: 400, octets: 100}",
            "every: 100ms, downlink: {packets: 1, octets: 100}",
        ],
        "  late: {at: 5s, for: 20s, who: {interface: n3}, do: delay, by: 50ms, chance: 20%}\n",
        60,
    );
    let counts = run.phones["g-1"];
    assert_eq!(counts.received, counts.wanted);
    assert_eq!(counts.repeated, Amount::default());
}

/// The phone sleeps, and its request to come back crosses with the page for the packet of the host.
#[test]
fn a_phone_and_a_host_can_begin_at_the_same_moment() {
    let run = two_streams(
        ", inactivity_timer: 10s",
        [
            "every: 1min, downlink: {size: 1kB}",
            "every: 1min, uplink: {size: 100B}, downlink: {size: 100B}",
        ],
        "",
        600,
    );
    assert_eq!(run.wrong, [""; 0]);
    let counts = run.phones["g-1"];
    assert_eq!((counts.wanted.packets, counts.received.packets), (18, 18));
}

/// Each time, the hosts were not done with what the phone had ordered.
#[test]
fn a_phone_that_comes_and_goes_gets_no_copies() {
    let steps = (1..=300).map(|minute| {
        let at = minute * 60;
        let back = at + 10;
        format!(
            "  leave-{minute}: {{at: {at}s, who: g, do: deregister}}
  return-{minute}: {{at: {back}s, who: g, do: register}}
"
        )
    });
    let steps = steps.collect::<Vec<_>>().concat();
    let stream = "every: 1s, downlink: {packets: 1, octets: 100}";
    let run = two_streams("", [stream; 2], &steps, 18100);
    let counts = run.phones["g-1"];
    // It is there for 48 seconds of each minute.
    assert!(counts.received.packets > 2 * 300 * 45, "{counts:?}");
    assert_eq!(counts.repeated, Amount::default());
}

/// The hosts do not learn that it is gone, and go on. It orders the streams anew when it is back.
#[test]
fn a_phone_that_vanishes_gets_its_streams_again() {
    let steps = "  dead: {at: 60s, who: g, do: vanish, for: 10s}\n";
    let stream = "every: 1s, downlink: {packets: 1, octets: 100}";
    let run = two_streams("", [stream; 2], steps, 120);
    let counts = run.phones["g-1"];
    // It is away for ten seconds, and opens its session a little later.
    assert!(
        (2 * 100..2 * 112).contains(&counts.received.packets),
        "{counts:?}"
    );
    assert_eq!(counts.repeated, Amount::default());
}

/// When a flow of its own comes or goes, packets are under way in the flow that they had before.
#[test]
fn no_packets_are_lost_when_flows_come_and_go() {
    let run = Run::new(
        "format: 2
seed: 1
network: {plmn: 999-70, slices: [1], pcf: {}}
limits: {cell: {delay: 20ms}}
gnbs: {gnb-1: {id: 000001/24, tracking_area: \"000001\"}}
phones: {}
groups:
  g:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    open_session_after: 500ms
    traffic: {video: {every: 40ms, uplink: {packets: 5, octets: 1100}, downlink: {packets: 5, octets: 1100}}}
timeline:
  join: {at: 0s, who: g, do: register}
  own: {at: 1s, every: 1010ms, times: 10, for: 500ms, who: pcf, do: change_policy,
    flows: {video: {streams: [video], five_qi: 80}}}
capture: {interfaces: []}
stop: {at: 12s}
",
    );
    assert_eq!(run.wrong, [""; 0]);
    let counts = run.phones["g-1"];
    assert!(counts.received.packets > 1200, "{counts:?}");
}
