//! The traffic of groups of phones through the whole core, against `scenarios/traffic.yaml`.

use std::collections::BTreeMap;

use rusty_core_codec::traffic::Amount;
use rusty_core_node::{EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::{Action, Scenario};
use rusty_core_setup::{AnyNode, Between, Event, Message, Simulation, Timer};
use rusty_core_sim::Sim;
use rusty_core_ue::{self as ue, TrafficCounts};

const EXAMPLE: &str = include_str!("../../../../scenarios/traffic.yaml");
/// The host sends on its own, and the phones sleep in between.
const PUSH: &str = include_str!("../../../../scenarios/push.yaml");

fn edited(changes: &[(&str, &str)]) -> String {
    let mut yaml = EXAMPLE.to_owned();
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
    /// How often the network called each phone, by name.
    paged: BTreeMap<String, u32>,
}

struct Watch<'a>(&'a Simulation, Log);

impl Observer<AnyNode> for Watch<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let report = match event.kind {
            EventKind::Reported(Event::Phone(report)) => report,
            EventKind::Sent { message, .. } => {
                self.1.on_n3 += usize::from(matches!(message.with_keys(), Message::N3(_)));
                return;
            }
            _ => return,
        };
        if matches!(report, ue::Event::Paged) {
            let phone = self.0.names[&event.node].clone();
            *self.1.paged.entry(phone).or_default() += 1;
        }
        if matches!(
            report,
            ue::Event::BurstSent { .. }
                | ue::Event::BurstNotSent { .. }
                | ue::Event::PushOrdered { .. }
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
    /// Uplink, downlink and what was dropped, for all sessions in the UPF.
    upf: [Amount; 3],
}

impl Run {
    fn new(yaml: &str) -> Self {
        let scenario = Scenario::parse(yaml).expect("a valid scenario");
        let simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let mut sim = simulation.sim.clone();
        let mut watch = Watch(&simulation, Log::default());
        sim.run_until(Time::ZERO.after(scenario.stop.at), &mut watch);
        let mut run = Self {
            log: watch.1,
            phones: BTreeMap::new(),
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
        ("device: camera", "device: smartphone"),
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
        "device: camera",
        "device: camera\n    subscription: wrong_key",
    );
    let run = Run::new(&edited(&[refused]));
    let camera = run.phones["cameras-1"];
    let expected = TrafficCounts {
        bursts_not_sent: 26,
        ..TrafficCounts::default()
    };
    assert_eq!(camera, expected);
}

#[test]
fn a_saved_run_goes_on_with_its_traffic() {
    let scenario = Scenario::parse(EXAMPLE).unwrap();
    let mut sim = Simulation::new(&scenario).unwrap().sim;
    sim.run_until(Time::from_nanos(7_000_000_000), &mut ());
    let text = serde_json::to_string(&sim).unwrap();
    let mut restored: Sim<AnyNode, Between> = serde_json::from_str(&text).unwrap();
    let end = Time::from_nanos(15_000_000_000);
    sim.run_until(end, &mut ());
    restored.run_until(end, &mut ());
    assert_eq!(
        serde_json::to_string(&restored).unwrap(),
        serde_json::to_string(&sim).unwrap()
    );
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
    let simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
    let uncounted = simulation.uncounted_traffic.iter();
    let uncounted: Vec<_> = uncounted.map(|id| &simulation.names[id]).collect();
    assert_eq!(uncounted, ["cameras-1", "cameras-2", "cameras-3"]);
}

/// The wait for the session belongs to the registration before it.
#[test]
fn a_phone_that_leaves_before_it_opens_its_session_has_none() {
    let steps = "timeline:
  leave: {at: 1500ms, who: cameras-1, do: deregister}
  again: {at: 1500ms, who: cameras-2, do: register}
";
    let yaml = edited(&[("timeline:\n", steps)]);
    let scenario = Scenario::parse(&yaml).unwrap();
    let opens = |phone: &str| {
        let steps = scenario.every_step().into_iter();
        let steps = steps.filter(|step| step.phone.as_str() == phone);
        let opens = steps.filter(|step| matches!(step.action, Action::OpenSession(_)));
        opens.map(|step| step.at.as_millis()).collect::<Vec<_>>()
    };
    assert_eq!(opens("cameras-1"), [0; 0]);
    assert_eq!(opens("cameras-2"), [2500]);
    assert_eq!(opens("cameras-3"), [2000]);
}

/// Nobody can say what a phone gets that misbehaves, no matter whether it began before its
/// traffic. After its next registration it is like others, unless traffic was under way.
#[test]
fn traffic_of_phones_that_misbehave_is_not_checked() {
    let steps = "timeline:
  before: {at: 1500ms, who: cameras-1, do: replay, every: 200ms, times: 7}
  after: {at: 2500ms, who: cameras-2, do: replay, every: 200ms, times: 7}
  in-time: {at: 1500ms, who: cameras-3, do: replay}
  in-time-again: {at: 1700ms, who: cameras-3, do: register}
";
    let scenario = Scenario::parse(&edited(&[("timeline:\n", steps)])).unwrap();
    let simulation = Simulation::new(&scenario).unwrap();
    let uncounted = simulation.uncounted_traffic.iter();
    let uncounted: Vec<_> = uncounted.map(|id| &simulation.names[id]).collect();
    assert_eq!(uncounted, ["cameras-1", "cameras-2"]);
}

#[test]
fn a_host_wakes_phones_with_what_it_sends_on_its_own() {
    let run = Run::new(PUSH);
    let [sent, received] = run.sent_and_received();
    assert_eq!(run.upf, [sent, received, Amount::default()]);
    assert_eq!(run.phones.len(), 15);
    for (phone, counts) in &run.phones {
        assert_eq!(counts.received, counts.wanted, "{phone}");
        assert!(run.log.paged[phone] >= 2, "{phone}: {:?}", run.log.paged);
    }
    // From 2 s to 119 s, once in each 20 s and perhaps in the rest.
    let phone = run.phones["phones-1"].received;
    assert!([15, 18].contains(&phone.packets), "{phone:?}");
    assert_eq!(phone.octets, phone.packets * 500);
}

/// It orders again with each data session. The host goes on to send to one that has left.
#[test]
fn a_phone_that_registers_again_orders_again() {
    let steps = "timeline:
  again: {at: 50s, who: meters-1, do: register}
  leave: {at: 50s, who: meters-2, do: switch_off}
";
    let yaml = PUSH.replacen("timeline:\n", steps, 1);
    let run = Run::new(&yaml);
    let orders = |phone: &str| {
        let events = run.log.phones[phone].iter();
        let orders = events.filter(|(_, event)| matches!(event, ue::Event::PushOrdered { .. }));
        orders.count()
    };
    assert_eq!(["meters-1", "meters-2", "meters-3"].map(orders), [2, 1, 1]);
    // Two of the three packets of its first order come when it has another address.
    let missing = |phone: &str| {
        let counts = run.phones[phone];
        counts.wanted.packets - counts.received.packets
    };
    assert_eq!(missing("meters-1"), 2);
    assert_eq!(missing("meters-3"), 0);

    let simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
    let uncounted = simulation.uncounted_traffic.iter();
    let uncounted: Vec<_> = uncounted.map(|id| &simulation.names[id]).collect();
    assert_eq!(uncounted, ["meters-1", "meters-2"]);
}

/// The phones that get examples sleep and wake like the others.
#[test]
fn examples_from_the_host_count_like_real_packets() {
    let real = Run::new(PUSH);
    let examples = PUSH.replace(
        "open_session_after: 1s",
        "open_session_after: 1s\n    real_packets: \"0%\"",
    );
    let examples = Run::new(&examples);
    assert_eq!(examples.phones, real.phones);
    assert_eq!(examples.upf, real.upf);
    assert_eq!(examples.log.paged, real.log.paged);
    assert!(examples.log.on_n3 < real.log.on_n3);
}

#[test]
fn a_host_sends_the_same_to_a_phone_whatever_the_others_do() {
    let of_phones = |yaml: &str| {
        let run = Run::new(yaml);
        let mut phones = run.phones;
        phones.retain(|phone, _| phone.starts_with("phones-"));
        (phones, run.log.paged["phones-1"])
    };
    let original = of_phones(PUSH);
    let meters = PUSH.find("  meters:").unwrap();
    let timeline = PUSH.find("timeline:").unwrap();
    let others = "  meters-start: {at: 1s, who: meters, do: register, gap: 1s}\n";
    let steps = &PUSH[timeline..];
    assert!(steps.contains(others));
    let alone = format!("{}{}", &PUSH[..meters], steps.replace(others, ""));
    assert_eq!(of_phones(&alone), original);
    assert_ne!(of_phones(&PUSH.replace("seed: 1", "seed: 2")).0, original.0);
}

#[test]
fn a_saved_run_goes_on_with_what_the_host_sends() {
    let scenario = Scenario::parse(PUSH).unwrap();
    let mut sim = Simulation::new(&scenario).unwrap().sim;
    sim.run_until(Time::from_nanos(30_000_000_000), &mut ());
    let text = serde_json::to_string(&sim).unwrap();
    let mut restored: Sim<AnyNode, Between> = serde_json::from_str(&text).unwrap();
    let end = Time::from_nanos(119_500_000_000);
    sim.run_until(end, &mut ());
    restored.run_until(end, &mut ());
    let restored = serde_json::to_string(&restored).unwrap();
    assert_eq!(restored, serde_json::to_string(&sim).unwrap());
}
