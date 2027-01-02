//! gNBs that fail, start again or lose their link to the core, and what the phones and the core make
//! of it.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::fmt::Write;
use std::time::Duration;

use rusty_core_gnb as gnb;
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, Between, Event, LimitEvent, Message, Simulation, StepEvent, Timer,
};
use rusty_core_sim::{RandomStream, Sim};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

const MOVING: &str = include_str!("../../../../scenarios/moving-phones.yaml");
const TWO: &str = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
  gnb-2: {id: 000002/24, tracking_area: "000001"}
phones:
  phone-1: {supi: imsi-999700000000001, gnb: gnb-1}
  phone-2: {supi: imsi-999700000000002, gnb: gnb-2}
capture: {interfaces: []}
stop: {at: 5min}
timeline:
  join: {at: 1s, who: phone-1, do: register}
  join-too: {at: 1s, who: phone-2, do: register}
  open: {at: 2s, who: phone-1, do: open_session}
"#;

/// What is of interest here, with the time in milliseconds and the name of the node.
#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    said: Vec<(u128, String, String)>,
    /// The handovers, with the new gNB.
    moves: Vec<(u128, NodeId)>,
    /// The cause of each event, and what it was if it is of interest.
    causes: BTreeMap<EventId, (Option<EventId>, Option<String>)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let what = match &event.kind {
            EventKind::Fault { effect, .. } => match effect {
                FaultEffect::Failed => Some("failed"),
                FaultEffect::Started => Some("started"),
                FaultEffect::Restarted => Some("restarted"),
                FaultEffect::Disconnected { .. } => Some("disconnected"),
                FaultEffect::Dropped => Some("dropped"),
                _ => None,
            },
            EventKind::Reported(Event::Phone(event)) => match event {
                ue::Event::RadioLinkFailed { .. } => Some("link failed"),
                ue::Event::NoCell => Some("no cell"),
                ue::Event::Rests => Some("rests"),
                ue::Event::NotResumed => Some("not resumed"),
                ue::Event::Unexpected { .. } => Some("unexpected"),
                ue::Event::CellFound { .. } => Some("cell found"),
                ue::Event::Registered { .. } => Some("registered"),
                ue::Event::PingAnswered { .. } => Some("answered"),
                _ => None,
            },
            EventKind::Reported(Event::Gnb(gnb::Event::SetupComplete { .. })) => Some("ready"),
            EventKind::Reported(Event::Gnb(
                gnb::Event::PhonePaged { .. } | gnb::Event::RestingPhoneCalled { .. },
            )) => Some("called"),
            EventKind::Reported(Event::Step(StepEvent::Undone(_))) => Some("undone"),
            EventKind::Reported(Event::Limit(LimitEvent::SentAgain { .. })) => Some("sent again"),
            EventKind::Input(Input::Message { message, .. })
                if matches!(message.with_keys(), Message::Command(ue::Command::Register)) =>
            {
                Some("told to register")
            }
            _ => None,
        };
        let what = what.map(str::to_owned);
        if let EventKind::Reported(Event::Phone(ue::Event::HandedOver { to })) = &event.kind {
            let at = event.time.since(Time::ZERO).as_millis();
            self.moves.push((at, *to));
        }
        if let Some(what) = &what {
            let at = event.time.since(Time::ZERO).as_millis();
            let name = self.names.get(&event.node).cloned().unwrap_or_default();
            self.said.push((at, name, what.clone()));
        }
        self.causes.insert(event.id, (event.cause, what));
    }
}

impl Log {
    /// When this happened to this node.
    fn times(&self, node: &str, what: &str) -> Vec<u128> {
        let said = self.said.iter();
        let said = said.filter(|(_, name, said)| name == node && said == what);
        said.map(|(at, ..)| *at).collect()
    }

    /// Whether each event of the second kind goes back to one of the first.
    fn all_follow(&self, from: &str, what: &str) -> bool {
        let of_kind = self
            .causes
            .values()
            .filter(|(_, own)| own.as_deref() == Some(what));
        of_kind.clone().count() > 0
            && of_kind.clone().all(|(cause, _)| {
                let mut cause = *cause;
                while let Some((next, own)) = cause.and_then(|id| self.causes.get(&id)) {
                    if own.as_deref() == Some(from) {
                        return true;
                    }
                    cause = *next;
                }
                false
            })
    }
}

fn ready(yaml: &str) -> Simulation {
    Simulation::new(&Scenario::parse(yaml).unwrap_or_else(|error| panic!("{yaml}{error:?}")))
        .unwrap()
}

/// Runs until the end. What the steps expect has to be true then.
fn run(steps: &[&str]) -> (Simulation, Log) {
    run_in(TWO, steps)
}

/// Runs this scenario, which ends with its timeline, with more steps.
fn run_in(scenario: &str, steps: &[&str]) -> (Simulation, Log) {
    let steps = steps.iter().map(|step| format!("  {step}\n"));
    let yaml = format!("{scenario}{}", steps.collect::<String>());
    let mut simulation = ready(&yaml);
    let mut log = Log {
        names: simulation.names.clone(),
        ..Log::default()
    };
    let end = Scenario::parse(&yaml).unwrap().stop.at;
    simulation.sim.run_until(Time::ZERO.after(end), &mut log);
    assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
    assert_eq!(simulation.wrong_steps(), [""; 0], "{yaml}");
    (simulation, log)
}

fn node<'a>(simulation: &'a Simulation, name: &str) -> &'a AnyNode {
    let mut names = simulation.names.iter();
    let (id, _) = names.find(|(_, own)| *own == name).unwrap();
    simulation.sim.node(*id).unwrap()
}

/// Whether the AMF has an association with so many gNBs.
fn associations(simulation: &Simulation) -> usize {
    let AnyNode::Amf(amf) = node(simulation, "amf") else {
        panic!("no AMF");
    };
    let gnbs = simulation.sim.nodes().filter_map(|(id, node)| match node {
        AnyNode::Gnb(_) => amf.gnb(id),
        _ => None,
    });
    gnbs.count()
}

/// When phones sent something of their traffic, dropped it, or told a host to begin with it, in milliseconds.
#[derive(Default)]
struct Bursts {
    sent: Vec<u128>,
    dropped: Vec<u128>,
    ordered: Vec<u128>,
}

impl Observer<AnyNode> for Bursts {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let at = event.time.since(Time::ZERO).as_millis();
        match &event.kind {
            EventKind::Reported(Event::Phone(ue::Event::BurstSent { .. })) => self.sent.push(at),
            EventKind::Reported(Event::Phone(ue::Event::TrafficOrdered { .. })) => {
                self.ordered.push(at);
            }
            EventKind::Reported(Event::Phone(ue::Event::BurstNotSent { reason, .. })) => {
                assert_eq!(*reason, ue::SendFailure::NoCell);
                self.dropped.push(at);
            }
            _ => {}
        }
    }
}

/// Without any gNB, a phone keeps only what it wanted to send in the last 1.5 seconds.
#[test]
fn traffic_does_not_pile_up_while_all_gnbs_are_off() {
    let run = |every: &str, off: &str| {
        let yaml = format!(
            r#"
format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"]}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: "000001"}}
  gnb-2: {{id: 000002/24, tracking_area: "000001"}}
phones: {{}}
groups:
  one: {{count: 1, first_supi: imsi-999700000000001, gnbs: [gnb-1], open_session_after: 1s, traffic: {{app: {{every: {every}, uplink: {{packets: 1, octets: 100}}}}}}}}
capture: {{interfaces: []}}
stop: {{at: 60s}}
timeline:
  join: {{at: 1500ms, who: one, do: register}}
  gone: {{at: 10s, for: {off}, who: [gnb-1, gnb-2], do: fail}}
  ping: {{at: 20s, who: one, do: ping}}
  late: {{at: 39800ms, who: one, do: ping, every: 30ms, times: 5}}
"#
        );
        let mut simulation = ready(&yaml);
        let mut bursts = Bursts::default();
        let end = Time::ZERO.after(Duration::from_secs(60));
        simulation.sim.run_until(end, &mut bursts);
        let (totals, failed) = simulation.outcome();
        assert_eq!(failed, [""; 0]);
        let is_long = off == "30s";
        let totals = totals.to_string();
        assert_eq!(totals.contains(", 1 pings not sent"), is_long);
        // The late ones are among the newest, however much waits.
        let answered = if is_long { 5 } else { 6 };
        let answered = format!(", {answered} pings answered");
        assert!(totals.contains(&answered), "{totals}");
        bursts
    };
    let bursts = run("1s", "30s");
    // The link fails at 11 s.
    let while_off = bursts
        .sent
        .iter()
        .filter(|at| (11_000..40_000).contains(*at));
    assert_eq!(while_off.count(), 0);
    let first = bursts.sent.iter().find(|at| **at >= 40_000).unwrap();
    let at_once = bursts.sent.iter().filter(|at| *at == first).count();
    assert!((1..=2).contains(&at_once), "{:?}", bursts.sent);
    // Each is dropped at its own time.
    let (dropped, _) = bursts.dropped.as_chunks::<2>();
    assert!(bursts.dropped.len() >= 26, "{:?}", bursts.dropped);
    assert!(dropped.iter().all(|[one, next]| next - one == 1000));

    // Nothing gets lost if a gNB is soon back.
    assert_eq!(run("1s", "2s").dropped, [0; 0]);

    // Only 32 can wait, with the five pings. The newest ones do.
    let bursts = run("10ms", "30s");
    let first = bursts.sent.iter().find(|at| **at >= 40_000).unwrap();
    let last = bursts.dropped.last().unwrap();
    let at_once = bursts.sent.iter().filter(|at| *at == first).count();
    assert!((27..=28).contains(&at_once), "{at_once}");
    // One is dropped whenever a new one comes, until a gNB is back.
    assert!((39_900..=40_000).contains(last), "{last}");
}

/// Once a gNB is back, what waited goes out, however long the core needs for the connection.
#[test]
fn a_phone_is_patient_again_once_it_hears_a_gnb() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
limits: {links: {n2: {delay: 600ms}}}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
phones: {}
groups:
  one: {count: 1, first_supi: imsi-999700000000001, gnbs: [gnb-1], open_session_after: 5s}
capture: {interfaces: []}
stop: {at: 60s}
timeline:
  join: {at: 12s, who: one, do: register}
  gone: {at: 30s, for: 2s, who: gnb-1, do: fail}
  ping: {at: 31800ms, who: one, do: ping}
"#;
    let mut simulation = Simulation::new(&Scenario::parse(yaml).unwrap()).unwrap();
    let end = Time::ZERO.after(Duration::from_secs(60));
    simulation.sim.run_until(end, &mut ());
    let totals = simulation.outcome().0.to_string();
    assert!(totals.contains("1 pings answered"), "{totals}");
}

/// The phone tells the host as soon as there is a gNB, and not only ten seconds after it first wanted to.
#[test]
fn what_tells_a_host_to_begin_waits_for_as_long_as_it_takes() {
    let news = "news: {every: 1s, downlink: {packets: 1, octets: 300}}";
    let fast = "fast: {every: 2ms, uplink: {packets: 1, octets: 100}}";
    for (at, traffic) in [
        ("15s", news.to_owned()),
        // With more bursts than can wait.
        ("15s", format!("{news}, {fast}")),
        // Only the newest of many changes still counts, and the others take no place from the ping.
        ("15s, every: 100ms, times: 40", news.to_owned()),
    ] {
        let yaml = format!(
            r#"
format: 2
seed: 1
network: {{plmn: 999-70, slices: ["1"]}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: "000001"}}
phones:
  phone-1: {{supi: imsi-999700000000001, gnbs: [gnb-1]}}
capture: {{interfaces: []}}
stop: {{at: 30s}}
timeline:
  join: {{at: 1s, who: phone-1, do: register}}
  open: {{at: 2s, who: phone-1, do: open_session}}
  gone: {{at: 10s, for: 10s, who: gnb-1, do: fail}}
  old: {{at: 18400ms, who: phone-1, do: ping}}
  ping: {{at: 18950ms, who: phone-1, do: ping}}
  change: {{at: {at}, who: phone-1, do: change_traffic, traffic: {{{traffic}}}}}
"#
        );
        let mut simulation = ready(&yaml);
        let mut bursts = Bursts::default();
        let end = Time::ZERO.after(Duration::from_secs(30));
        simulation.sim.run_until(end, &mut bursts);
        assert_eq!(bursts.ordered, [20_000], "{at}");
        let totals = simulation.outcome().0.to_string();
        let is_answered = totals.contains("1 pings answered");
        assert_eq!(is_answered, !traffic.contains("fast"), "{totals}");
    }
}

/// What a change of traffic leaves waiting counts with the rest, and hosts take no place from it.
#[test]
fn only_the_newest_wait_whatever_changes() {
    let head = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
phones:
  phone-1: {supi: imsi-999700000000001, gnbs: [gnb-1]}
capture: {interfaces: []}
stop: {at: 30s}
timeline:
  join: {at: 1s, who: phone-1, do: register}
  open: {at: 2s, who: phone-1, do: open_session}
  gone: {at: 10s, for: 10s, who: gnb-1, do: fail}
"#;
    let run = |steps: &str| {
        let mut simulation = ready(&format!("{head}{steps}"));
        let mut bursts = Bursts::default();
        let end = Time::ZERO.after(Duration::from_secs(30));
        // It asserts that each was dropped because there was no gNB.
        simulation.sim.run_until(end, &mut bursts);
        (bursts, simulation.outcome().0.to_string())
    };
    let change = |name: &str, at: &str| {
        let traffic = format!("{{{name}: {{every: 10ms, uplink: {{packets: 1, octets: 100}}}}}}");
        format!("  {name}: {{at: {at}, who: phone-1, do: change_traffic, traffic: {traffic}}}\n")
    };
    for last in ["19500ms", "19900ms"] {
        let steps = [
            change("one", "18s"),
            change("two", "19s"),
            change("three", last),
        ];
        let (bursts, _) = run(&steps.concat());
        let first = *bursts.sent.first().unwrap();
        assert_eq!(first, 20_000);
        let at_once = bursts.sent.iter().filter(|at| **at == first).count();
        // One more may begin at that moment.
        assert!((32..=33).contains(&at_once), "{last}: {at_once}");
        // Each new one takes the place of an older one, so this goes on until the end.
        assert!(bursts.dropped.last().unwrap() >= &19_980);
    }
    let stream =
        |number| format!("s{number}: {{every: 1s, downlink: {{packets: 1, octets: 100}}}}");
    let streams: Vec<_> = (1..=32).map(stream).collect();
    let steps = format!(
        "  many: {{at: 15s, who: phone-1, do: change_traffic, traffic: {{{}}}}}
  pings: {{at: 19500ms, who: phone-1, do: ping, every: 100ms, times: 5}}\n",
        streams.join(", ")
    );
    let (bursts, totals) = run(&steps);
    assert_eq!(bursts.ordered, [20_000; 32]);
    assert!(totals.contains(", 5 pings answered"), "{totals}");
}

/// However much else waits, the host still hears that it need not send any more, as soon as there is a gNB.
#[test]
fn bursts_do_not_push_out_the_end_of_a_stream() {
    let yaml = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001"}
phones: {}
groups:
  one: {count: 1, first_supi: imsi-999700000000001, gnbs: [gnb-1], open_session_after: 500ms, traffic: {video: {every: 500ms, downlink: {packets: 2, octets: 500}}}}
capture: {interfaces: []}
stop: {at: 24s}
timeline:
  join: {at: 1s, who: one, do: register}
  gone: {at: 10s, for: 10s, who: gnb-1, do: fail}
  other: {at: 19900ms, who: one, do: change_traffic, traffic: {fast: {every: 2ms, uplink: {packets: 1, octets: 100}}}}
"#;
    let mut simulation = ready(yaml);
    let end = Time::ZERO.after(Duration::from_secs(24));
    simulation.sim.run_until(end, &mut ());
    // Two came every half second from 2 s to 9.5 s, and the two of 20 s get lost.
    let totals = simulation.outcome().0.to_string();
    assert!(totals.contains(" and 32 received"), "{totals}");
}

const FAIL: &str = "gone: {at: 10s, for: 30s, who: gnb-1, do: fail}";

#[test]
fn a_gnb_fails_and_starts_again() {
    let ping = "ping: {at: 60s, who: phone-1, do: ping}";
    let (_, log) = run(&[FAIL, ping]);
    assert_eq!(log.times("gnb-1", "failed"), [10_000]);
    // T310 runs for a second (TS 38.331 §5.3.10.3).
    assert_eq!(log.times("phone-1", "link failed"), [11_000]);
    assert_eq!(log.times("phone-1", "no cell"), [11_000]);
    // The AMF gets no answer any more.
    assert_eq!(log.times("gnb-1", "disconnected"), [30_000]);
    assert_eq!(log.times("gnb-1", "undone"), [40_000]);
    assert_eq!(log.times("gnb-1", "started"), [40_000]);
    assert_eq!(log.times("gnb-1", "ready"), [0, 40_000]);
    assert_eq!(log.times("phone-1", "cell found"), [40_000]);
    assert_eq!(log.times("phone-1", "answered"), [60_000]);
    // It stays registered all the time, and nobody at the other gNB notices anything.
    assert_eq!(log.times("phone-1", "registered"), [1000]);
    assert!(
        !log.said
            .iter()
            .any(|(at, name, _)| *at > 1000 && name == "phone-2")
    );
    for (from, what) in [
        ("failed", "link failed"),
        ("failed", "no cell"),
        ("failed", "disconnected"),
        ("undone", "started"),
        ("started", "cell found"),
    ] {
        assert!(log.all_follow(from, what), "{what}");
    }
}

/// Such a step has nothing to tell the gNB when it ends.
#[test]
fn a_step_that_changes_only_the_delay_does_not_start_a_gnb() {
    for change in ["delay: 20ms", "downlink: 50Mbps", "queue: 9kB"] {
        let slow = format!("slow: {{at: 20s, for: 5s, who: gnb-1, do: change_limits, {change}}}");
        let larger = "larger: {at: 21s, who: gnb-1, do: change_limits, downlink: 60Mbps}";
        let (_, log) = run(&[FAIL, &slow, larger]);
        assert_eq!(log.times("gnb-1", "started"), [40_000], "{change}");
        // No step tells it to register, as it would tell a phone that comes back.
        let (_, log) = run(&[&slow, larger]);
        assert_eq!(log.times("gnb-1", "started"), [0; 0], "{change}");
        assert_eq!(log.times("phone-1", "told to register"), [1000]);
        assert_eq!(log.times("gnb-1", "told to register"), [0; 0], "{change}");
    }
}

/// Nobody misses it if it is back soon enough.
#[test]
fn a_gnb_is_back_before_anybody_notices() {
    for away in ["1ns", "999ms"] {
        let gone = format!("gone: {{at: 10s, for: {away}, who: gnb-1, do: fail}}");
        let ping = "ping: {at: 12s, who: phone-1, do: ping}";
        let again = "again: {at: 60s, who: phone-1, do: ping}";
        let (_, log) = run(&[&gone, ping, again]);
        assert_eq!(log.times("phone-1", "link failed"), [0; 0], "{away}");
        assert_eq!(log.times("gnb-1", "disconnected"), [0; 0], "{away}");
        assert_eq!(
            log.times("phone-1", "answered").last(),
            Some(&60_000),
            "{away}"
        );
    }
}

#[test]
fn a_gnb_stays_off_until_the_end() {
    let (simulation, log) = run(&["gone: {at: 10s, who: gnb-1, do: fail}"]);
    assert_eq!(log.times("gnb-1", "started"), [0; 0]);
    let totals = simulation.outcome().0.to_string();
    assert!(totals.starts_with("1 of 2 gNBs connected"), "{totals}");
    assert_eq!(associations(&simulation), 1);
}

/// Another step changes when it is back, and what is off cannot restart.
#[test]
fn the_newest_failure_counts() {
    for (other, back) in [
        (
            "more: {at: 20s, for: 1min, who: gnb-1, do: fail}",
            vec![80_000],
        ),
        (
            "more: {at: 20s, for: 1s, who: gnb-1, do: fail}",
            vec![21_000],
        ),
        ("more: {at: 20s, who: gnb-1, do: fail}", vec![]),
        ("more: {at: 20s, who: gnb-1, do: restart}", vec![40_000]),
        ("more: {at: 20s, who: gnb-1, do: disconnect}", vec![40_000]),
        // It fails again at the moment when it is back.
        (
            "more: {at: 40s, for: 5s, who: gnb-1, do: fail}",
            vec![40_000, 45_000],
        ),
    ] {
        let (_, log) = run(&[FAIL, other]);
        assert_eq!(log.times("gnb-1", "started"), back, "{other}");
        assert_eq!(log.times("gnb-1", "restarted"), [0; 0], "{other}");
    }
}

/// The AMF hears of each loss once, and an AMF that restarted has nothing to lose.
#[test]
fn the_amf_loses_a_gnb_once() {
    for (other, lost) in [
        ("amf: {at: 20s, who: amf, do: restart}", vec![20_000]),
        ("amf: {at: 30s, who: amf, do: restart}", vec![30_000]),
        (
            "cut: {at: 9s, for: 10s, who: gnb-1, do: disconnect}",
            vec![9000],
        ),
        (
            "cut: {at: 9s, for: 40s, who: gnb-1, do: disconnect}",
            vec![9000],
        ),
        ("cut: {at: 9999ms, who: gnb-1, do: disconnect}", vec![9999]),
        // It learns that at 20 s, and not later because of that.
        (
            "cut: {at: 15s, for: 40s, who: gnb-1, do: disconnect}",
            vec![30_000],
        ),
    ] {
        let again = "z: {at: 100s, who: [phone-1, phone-2], do: register}";
        let open = "z-open: {at: 200s, who: phone-1, do: open_session}";
        let (simulation, log) = run(&[FAIL, other, again, open]);
        let is_amf = other.starts_with("amf");
        let gnb = if is_amf { "gnb-2" } else { "gnb-1" };
        assert_eq!(log.times(gnb, "disconnected"), lost, "{other}");
        if is_amf {
            assert_eq!(log.times("gnb-1", "disconnected"), [0; 0], "{other}");
        }
        assert_eq!(associations(&simulation), 2, "{other}");
    }
}

/// Also if the gNB is on again by then, or failed once more, because the AMF hears nothing of that without
/// a link.
#[test]
fn the_amf_notices_a_failure_behind_a_lost_link() {
    let gone = "gone: {at: 20s, for: 5s, who: gnb-1, do: fail}";
    let cut = "cut: {at: 22s, for: 4min, who: gnb-1, do: disconnect}";
    let again = "gone-again: {at: 28s, who: gnb-1, do: fail}";
    let (simulation, log) = run(&[gone, cut]);
    assert_eq!(log.times("amf", "disconnected"), [40_000]);
    assert_eq!(log.times("gnb-1", "disconnected"), [0; 0]);
    assert!(log.all_follow("failed", "disconnected"));
    assert_eq!(associations(&simulation), 2);
    let (simulation, log) = run(&[gone, cut, again]);
    assert_eq!(log.times("gnb-1", "disconnected"), [40_000]);
    assert_eq!(log.times("amf", "disconnected"), [0; 0]);
    assert_eq!(associations(&simulation), 1);
}

/// What the gNB sent before it failed can arrive afterwards, and the AMF then takes it for connected.
#[test]
fn the_amf_notices_a_failure_after_a_late_setup() {
    let gone = "gone: {at: 10s, for: 1s, who: gnb-1, do: fail}";
    let restart = "again: {at: 10s, who: gnb-1, do: restart}";
    let off = |at| format!("off: {{at: {at}s, who: gnb-1, do: fail}}");
    let slow = |how| format!("slow: {{at: 9s, for: 40s, do: {how}, who: {{interface: n2}}}}");
    let register = "z: {at: 100s, who: [phone-1, phone-2], do: register}";
    let amf = "amf: {at: 13s, who: amf, do: restart}";
    for (first, at, how, lost) in [
        // In the middle of the time in which the AMF would notice the first failure.
        (gone, 12, "delay, by: 2s", 30_000),
        (restart, 11, "delay, by: 2s", 31_000),
        (restart, 12, "duplicate, by: 5s", 32_000),
        // The AMF notices, and with that nothing is under way any more.
        (gone, 12, "delay, by: 25s", 30_000),
        // At 30 s, it does not know the gNB, and it accepts it at 36 s.
        (&format!("{gone}\n  {amf}"), 12, "delay, by: 25s", 56_000),
    ] {
        let (simulation, log) = run(&[first, &off(at), &slow(how), register]);
        let last = log.times("gnb-1", "disconnected").last().copied();
        assert_eq!(last, Some(lost), "{first} {how}");
        assert_eq!(associations(&simulation), 1, "{first} {how}");
    }
}

/// The gNB takes the late answer for one to its newest request, and does not ask again. So it has to learn when the AMF
/// gives up the association that it had before.
#[test]
fn a_gnb_that_got_a_late_answer_learns_that_the_amf_gives_it_up() {
    let late = "z: {at: 100s, who: [phone-1, phone-2], do: register}";
    let slow = |at, by| {
        format!("slow: {{at: {at}ms, for: 24s, do: delay, by: {by}ms, who: {{interface: n2}}}}")
    };
    let again = "again: {at: 9s, who: gnb-1, do: restart}";
    let gone = "gone: {at: 10s, for: 19s, who: gnb-1, do: fail}";
    let cut = "cut: {at: 10500ms, for: 40s, who: gnb-1, do: disconnect}";
    let soon = "amf: {at: 15s, who: amf, do: restart}";
    let amf = "amf: {at: 29900ms, who: amf, do: restart}";
    // The request of 9 s arrives at 19.2 s, and the answer at 29.4 s. The gNB is on since 29 s.
    let slow_enough = slow(8000, 10_200);
    // The AMF answers at 10 s, before the link goes, and the gNB is on when that arrives.
    let slow_before = slow(8950, 1000);
    let short = "gone: {at: 9500ms, for: 1300ms, who: gnb-1, do: fail}";
    for (steps, lost) in [
        (vec![&*slow_enough, again, gone], vec![30_000]),
        (vec![&*slow_enough, again, gone, amf], vec![29_900]),
        (vec![&*slow_before, again, short, cut], vec![29_500]),
        (vec![&*slow_before, again, short, cut, soon], vec![15_000]),
    ] {
        let (simulation, log) = run(&[&steps[..], &[late]].concat());
        assert_eq!(log.times("gnb-1", "disconnected"), lost, "{steps:?}");
        assert_eq!(associations(&simulation), 2, "{steps:?}");
        assert_eq!(log.times("phone-1", "registered").last(), Some(&100_000));
    }
}

/// The AMF is so busy that a gNB fails twice before it handles anything of it.
#[test]
fn a_gnb_that_flickers_while_the_amf_is_busy_comes_back() {
    let busy = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
limits:
  functions: {amf: {at_once: 1, time: 1ms, back_off: none, ask_gnbs: none}}
gnbs:
  town: {id: 000001/24, tracking_area: "000001"}
  village: {id: 000002/24, tracking_area: "000001"}
phones: {}
groups:
  people: {count: 200, first_supi: imsi-999700000000101, gnbs: [town]}
  farmers: {count: 3, first_supi: imsi-999700000000901, gnbs: [village]}
capture: {interfaces: []}
stop: {at: 20min}
timeline:
  busy: {at: 9s, for: 30s, who: amf, do: change_limits, time: 25ms}
  early: {at: 1s, who: farmers, do: register}
  rush: {at: 9s, who: people, do: register, over: 1s}
  later: {at: 10min, who: farmers, do: register, over: 5s}
"#;
    let flicker = "flicker: {at: 10s, for: 4s, who: village, do: fail, every: 6s, times: 2}";
    let (simulation, log) = run_in(busy, &[flicker]);
    // It is on since 20 s, and the AMF answers at 21 s what it asked at 14 s.
    let ready = log.times("village", "ready");
    assert!(
        matches!(ready[..], [_, 21_000..22_000, 30_000..=50_000]),
        "{ready:?}"
    );
    assert_eq!(log.times("village", "disconnected"), [30_000]);
    assert_eq!(associations(&simulation), 2);
}

/// Without the failure, the setup would find no room on the link and be sent again.
#[test]
fn a_late_setup_is_lost_with_the_gnb_if_the_link_is_limited() {
    let full = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: "000001", limits: {links: {n2: {rate: 8kbps, queue: 2130B}}}}
phones: {}
groups:
  many: {count: 19, first_supi: imsi-999700000000101, gnbs: [gnb-1]}
capture: {interfaces: []}
stop: {at: 5min}
timeline:
  slow: {at: 7500ms, for: 20s, do: delay, by: 5s, who: {interface: n2, from: gnb-1}}
  join: {at: 8s, who: many, do: register}
  again: {at: 8001ms, who: gnb-1, do: restart}
"#;
    let (simulation, log) = run_in(full, &[]);
    assert_eq!(associations(&simulation), 1);
    assert!(
        log.times("gnb-1", "sent again")
            .iter()
            .any(|at| *at > 10_000)
    );

    let (simulation, log) = run_in(full, &["gone: {at: 10s, who: gnb-1, do: fail}"]);
    assert_eq!(log.times("gnb-1", "disconnected"), [30_000]);
    assert_eq!(associations(&simulation), 0);
    assert!(
        log.times("gnb-1", "sent again")
            .iter()
            .all(|at| *at < 10_000)
    );
}

/// All messages between the gNB and the AMF are lost for that time.
#[test]
fn a_gnb_loses_its_link_for_a_while() {
    let cut = "cut: {at: 10s, for: 30s, who: gnb-1, do: disconnect}";
    let ping = "ping: {at: 70s, who: phone-1, do: ping}";
    let (_, log) = run(&[cut, ping]);
    assert_eq!(log.times("gnb-1", "disconnected"), [10_000]);
    assert_eq!(log.times("gnb-1", "undone"), [40_000]);
    let ready = log.times("gnb-1", "ready");
    // It asks every five seconds.
    assert!(matches!(ready[..], [0, 40_000..=45_000]), "{ready:?}");
    assert!(log.times("gnb-1", "dropped").len() >= 5);
    assert_eq!(log.times("phone-1", "answered").len(), 1);
    // The phone hears its gNB all the time.
    assert_eq!(log.times("phone-1", "link failed"), [0; 0]);

    // A gNB that starts sends nothing before it is connected to the core.
    let longer = "cut: {at: 20s, for: 40s, who: gnb-1, do: disconnect}";
    let (_, log) = run(&[FAIL, longer]);
    assert_eq!(log.times("gnb-1", "started"), [40_000]);
    let ready = log.times("gnb-1", "ready");
    assert!(matches!(ready[..], [0, 60_000..=65_000]), "{ready:?}");
    assert_eq!(log.times("phone-1", "cell found"), ready[1..]);

    // The newest one says when the link is back, unless it only cuts what is there.
    for (other, back) in [
        (
            "more: {at: 20s, for: 1s, who: gnb-1, do: disconnect}",
            21_000,
        ),
        (
            "more: {at: 20s, for: 50s, who: gnb-1, do: disconnect}",
            70_000,
        ),
        ("more: {at: 20s, who: gnb-1, do: disconnect}", 40_000),
    ] {
        let (_, log) = run(&[cut, other]);
        assert_eq!(log.times("gnb-1", "undone"), [back], "{other}");
        assert_eq!(log.times("gnb-1", "ready").len(), 2, "{other}");
    }
}

/// It only listens, so it notices at once, and it rests on until it has something to say.
#[test]
fn a_phone_that_rests_hears_no_gnb() {
    let resting = TWO.replace(
        r#"tracking_area: "000001"}"#,
        r#"tracking_area: "000001", rest_after: 2s}"#,
    );
    assert_ne!(resting, TWO);
    let after = "ping: {at: 60s, who: phone-1, do: ping}";
    let (_, log) = run_in(&resting, &[FAIL, after]);
    assert_eq!(log.times("phone-1", "rests")[0], 4000);
    assert_eq!(log.times("phone-1", "link failed"), [0; 0]);
    assert_eq!(log.times("phone-1", "no cell"), [10_000]);
    assert_eq!(log.times("phone-1", "cell found"), [40_000]);
    // Only then it learns that the gNB forgot it.
    assert_eq!(log.times("phone-1", "not resumed"), [60_000]);
    assert_eq!(log.times("phone-1", "answered"), [60_000]);
    assert_eq!(log.times("phone-1", "unexpected"), [0; 0]);

    let during = "early: {at: 20s, who: phone-1, do: ping}";
    let (_, log) = run_in(&resting, &[FAIL, during, after]);
    // T319 (TS 38.331 §7.1.1).
    assert_eq!(log.times("phone-1", "not resumed"), [22_000]);
    assert_eq!(log.times("phone-1", "no cell"), [10_000]);
    assert_eq!(log.times("phone-1", "cell found"), [40_000]);
    assert_eq!(log.times("phone-1", "answered").last(), Some(&60_000));
    assert_eq!(log.times("phone-1", "unexpected"), [0; 0]);
    // It tells the core that it is there again (TS 24.501 §5.5.1.3.2 f).
    assert_eq!(log.times("phone-1", "registered"), [1000, 40_000]);

    // Also if it wants to say something at the very moment when the gNB fails. T319 ends with the cell (TS 38.331 §5.3.13.6).
    let at_once = "at-once: {at: 10s, who: phone-1, do: ping}";
    let (_, log) = run_in(&resting, &[FAIL, at_once, after]);
    assert_eq!(log.times("phone-1", "no cell"), [10_000]);
    assert_eq!(log.times("phone-1", "link failed"), [0; 0]);
    assert_eq!(log.times("phone-1", "not resumed"), [10_000]);
    assert_eq!(log.times("phone-1", "cell found"), [40_000]);
}

/// The gNB that starts again has forgotten who listened, so it does not call a phone that has gone elsewhere.
#[test]
fn a_gnb_that_starts_again_calls_no_phone_that_has_left() {
    let scenario = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, inactivity_timer: 3s}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 1000, y: 0}, inactivity_timer: 3s}
phones: {}
groups:
  walker:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 1s
    points: [{x: 50, y: 30}, {x: 950, y: 30}]
    mobility: {model: path, speed: 50km/h}
    traffic: {news: {every: 74s, downlink: {packets: 1, octets: 200}}}
capture: {interfaces: []}
stop: {at: 85s}
timeline:
  go: {at: 1s, who: walker, do: register}
"#;
    let gone = "gone: {at: 12s, for: 50s, who: west, do: fail}";
    let (_, log) = run_in(scenario, &[gone]);
    assert_eq!(log.times("east", "called"), [76_000]);
    assert_eq!(log.times("west", "called"), [0; 0]);
    assert_eq!(log.times("walker-1", "unexpected"), [0; 0]);
}

/// A phone that stayed tells the gNB again that it listens, so the core reaches it.
#[test]
fn a_phone_that_waited_for_its_gnb_can_be_called() {
    let scenario = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
gnbs:
  town: {id: 000001/24, tracking_area: "000001", inactivity_timer: 3s}
phones: {}
groups:
  one:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [town]
    open_session_after: 1s
    traffic: {news: {every: 74s, downlink: {packets: 1, octets: 200}}}
capture: {interfaces: []}
stop: {at: 85s}
timeline:
  go: {at: 1s, who: one, do: register}
"#;
    let cut = "cut: {at: 20s, for: 25s, who: town, do: disconnect}";
    let gone = "gone: {at: 12s, for: 10s, who: town, do: fail}";
    for steps in [&[gone][..], &[gone, cut]] {
        let (_, log) = run_in(scenario, steps);
        assert_eq!(log.times("one-1", "no cell"), [12_000], "{steps:?}");
        assert_eq!(log.times("town", "called"), [76_000], "{steps:?}");
        assert_eq!(log.times("one-1", "unexpected"), [0; 0], "{steps:?}");
    }
}

/// A phone that rests does not ask a gNB that is on again before the core has accepted that.
#[test]
fn a_phone_that_rests_waits_until_the_core_has_accepted_the_gnb() {
    let resting = TWO.replace(
        r#"tracking_area: "000001"}"#,
        r#"tracking_area: "000001", rest_after: 1s}"#,
    );
    let steps = [
        "gone: {at: 20s, for: 10s, who: gnb-1, do: fail}",
        "cut: {at: 25s, for: 20s, who: gnb-1, do: disconnect}",
        "ping: {at: 35s, who: phone-1, do: ping}",
        "young: {at: 44s, who: phone-1, do: ping}",
    ];
    let (_, log) = run_in(&resting, &steps);
    assert_eq!(log.times("phone-1", "no cell"), [20_000]);
    // Nobody answers, so T319 expires.
    assert_eq!(log.times("phone-1", "not resumed"), [37_000]);
    assert_eq!(log.times("phone-1", "cell found"), [45_000]);
    // Only the second one, because the first one has waited for too long.
    assert_eq!(log.times("phone-1", "answered"), [45_000]);
    assert_eq!(log.times("phone-1", "unexpected"), [0; 0]);
}

/// A phone rests on at a neighbor of the gNB that let it rest.
#[test]
fn phones_that_rest_at_another_gnb_survive_failures() {
    let scenario = r#"
format: 2
seed: 1
network: {plmn: 999-70, slices: ["1"]}
radio: {environment: urban_macro}
gnbs:
  west: {id: 000001/24, tracking_area: "000001", position: {x: 0, y: 0}, rest_after: 2s}
  east: {id: 000002/24, tracking_area: "000001", position: {x: 1000, y: 0}, rest_after: 2s}
phones: {}
groups:
  walker:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 1s
    points: [{x: 50, y: 30}, {x: 950, y: 30}]
    mobility: {model: path, speed: 50km/h}
    traffic: {news: {every: 124s, downlink: {packets: 1, octets: 200}}}
capture: {interfaces: []}
stop: {at: 140s}
timeline:
  go: {at: 1s, who: walker, do: register}
"#;
    // It is in the east from 42 s to 96 s, and otherwise in the west.
    let east = "gone: {at: 60s, for: 60s, who: east, do: fail}";
    let (_, log) = run_in(scenario, &[east]);
    assert_eq!(log.times("walker-1", "not resumed"), [0; 0]);
    assert_eq!(log.times("west", "called"), [126_000]);
    // It has forgotten that the phone was there.
    assert_eq!(log.times("east", "called"), [0; 0]);

    // The gNB that knows the phone fails, so the other one cannot ask it.
    let west = "gone: {at: 40s, for: 60s, who: west, do: fail}";
    let ping = "ping: {at: 50s, who: walker, do: ping}";
    let (_, log) = run_in(scenario, &[west, ping]);
    assert_eq!(log.times("walker-1", "not resumed").len(), 1);
    assert_eq!(log.times("walker-1", "answered").len(), 1);
    assert_eq!(log.times("walker-1", "unexpected"), [0; 0]);
}

/// A phone that wants to join while there is no gNB does so once it is back.
#[test]
fn a_phone_waits_for_a_gnb() {
    let off = "off: {at: 3s, who: phone-1, do: switch_off}";
    let on = "on: {at: 20s, who: phone-1, do: register}";
    let (_, log) = run(&[off, FAIL, on]);
    assert_eq!(log.times("phone-1", "no cell"), [20_000]);
    assert_eq!(log.times("phone-1", "registered"), [1000, 40_000]);
}

/// Also if it measures, or is told to do something, at the very moment when the gNB starts, or while that
/// waits for the core.
#[test]
fn no_phone_hears_a_gnb_before_the_core_has_accepted_it() {
    let (start, end) = MOVING.split_once("groups:").unwrap();
    let (_, end) = end.split_once("\ncapture:").unwrap();
    for (cut, back) in [
        ("", 15_000),
        ("cut: {at: 9s, for: 20s, who: west, do: disconnect}", 29_000),
    ] {
        let yaml = format!(
            "{start}groups:
  meter:
    count: 1
    first_supi: imsi-999700000000101
    gnbs: [west]
    area: {{from: {{x: 20, y: 20}}, to: {{x: 60, y: 60}}}}
timeline:
  reg: {{at: 1s, who: meter, do: register}}
  gone: {{at: 5s, for: 10s, who: west, do: fail}}
  open: {{at: 8s, who: meter, do: open_session}}
  ping: {{at: 40s, who: meter, do: ping}}
  {cut}
capture:{}",
            end.replacen("at: 30s", "at: 60s", 1)
        );
        let mut simulation = ready(&yaml);
        let mut log = Log {
            names: simulation.names.clone(),
            ..Log::default()
        };
        let end = Time::ZERO.after(Duration::from_secs(60));
        simulation.sim.run_until(end, &mut log);
        assert_eq!(simulation.outcome().1, [""; 0], "{cut}");
        let found = log.times("meter-1", "cell found");
        assert_eq!(found, log.times("west", "ready")[1..], "{cut}");
        assert!((back..=back + 5000).contains(&found[0]), "{found:?}");
        assert_eq!(log.times("meter-1", "answered"), [40_000], "{cut}");
    }

    let cut = "cut: {at: 20s, for: 40s, who: gnb-1, do: disconnect}";
    let ping = "ping: {at: 40s, who: phone-1, do: ping}";
    let (_, log) = run(&[FAIL, cut, ping]);
    let ready = log.times("gnb-1", "ready");
    assert_eq!(log.times("phone-1", "cell found"), ready[1..]);
}

/// Where the gNBs of a scenario are, the phones of the one that failed go to the others.
#[test]
fn phones_find_another_gnb() {
    let steps = "timeline:\n  gone: {at: 20s, who: middle, do: fail}\n";
    let yaml = MOVING.replacen("timeline:\n", steps, 1);
    let rests = "\n    rest_after: 1s\n    tracking_area:";
    let resting = yaml.replace("\n    tracking_area:", rests);
    assert_ne!(resting, yaml);
    let lost_links = [yaml, resting].map(|yaml| {
        let mut simulation = ready(&yaml);
        let mut log = Log::default();
        simulation
            .sim
            .run_until(Time::ZERO.after(Duration::from_secs(30)), &mut log);
        assert_eq!(simulation.outcome().1, [""; 0]);
        let count = |what| log.said.iter().filter(|(.., said)| said == what).count();
        assert_eq!(count("no cell"), 0);
        assert_eq!(count("unexpected"), 0);
        let names = simulation.names.clone();
        for (_, node) in simulation.sim.nodes() {
            if let AnyNode::Phone(phone) = node {
                assert_ne!(names[&phone.gnb()], "middle");
            }
        }
        count("link failed")
    });
    // Phones that rest have no link that can fail, but those without a data session do not rest.
    let [usual, resting] = lost_links;
    assert!(resting < usual && usual > 3, "{lost_links:?}");
}

/// Phones that hear another gNB better go there, whichever other gNBs are off.
#[test]
fn a_gnb_far_away_that_fails_changes_no_handover() {
    let yaml = |step: &str| {
        format!(
            "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
radio: {{environment: urban_macro}}
gnbs:
  a-far: {{id: 000001/24, tracking_area: \"000001\", position: {{x: -3000, y: 0}}}}
  b-middle: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}}}
  c-east: {{id: 000003/24, tracking_area: \"000001\", position: {{x: 800, y: 0}}}}
  d-remote: {{id: 000004/24, tracking_area: \"000001\", position: {{x: 800, y: 3000}}}}
phones: {{}}
groups:
  bus:
    count: 3
    first_supi: imsi-999700000001001
    gnbs: [a-far, b-middle, c-east, d-remote]
    open_session_after: 1s
    points: [{{x: 100, y: 30}}, {{x: 750, y: 30}}]
    mobility: {{model: path, speed: 50km/h}}
capture: {{interfaces: []}}
stop: {{at: 45s}}
timeline:
  go: {{at: 1s, who: bus, do: register}}
{step}"
        )
    };
    let way = |step| {
        let mut simulation = ready(&yaml(step));
        let mut log = Log::default();
        let end = Time::ZERO.after(Duration::from_secs(45));
        simulation.sim.run_until(end, &mut log);
        assert_eq!(simulation.outcome().1, [""; 0]);
        log.moves
            .iter()
            .map(|(at, to)| (*at, simulation.names[to].clone()))
            .collect::<Vec<_>>()
    };
    let usual = way("");
    assert!(usual.len() >= 3, "{usual:?}");
    assert_eq!(way("  gone: {at: 5s, who: a-far, do: fail}\n"), usual);
}

/// gNBs fail, start again, get weak and lose their link at any time, while phones move and other parts of the
/// core restart. Long after the last of it, everybody is served, and all agree about it.
#[test]
fn everybody_recovers() {
    for seed in 0..16 {
        let mut random = RandomStream::new(seed, NodeId::new(9, 9));
        let mut steps = String::from("timeline:\n");
        for number in 0..8 {
            let at = random.below(60_000) + 2000;
            let lasts = random.below(20_000) + 1;
            let gnb = match random.below(3) {
                0 => "west",
                1 => "middle",
                _ => "east",
            };
            let what = match random.below(9) {
                0..3 => format!("for: {lasts}ms, who: {gnb}, do: fail"),
                3 => format!("for: {lasts}ms, who: {gnb}, do: disconnect"),
                4 => format!("who: {gnb}, do: restart"),
                5 => format!("who: {gnb}, do: disconnect"),
                6 => format!("for: {lasts}ms, who: {gnb}, do: weaken, by: 70"),
                7 => format!(
                    "for: {lasts}ms, who: {gnb}, do: weaken, by: {{from: 20, to: 90}}, ramp: 5s"
                ),
                _ => "who: amf, do: restart".to_owned(),
            };
            writeln!(steps, "  z-{number}: {{at: {at}ms, {what}}}").unwrap();
        }
        // They register again, because some lost their sessions.
        steps.push_str(
            "  zz-again: {at: 200s, who: [walkers, bus, sensors], do: register, over: 5s}\n",
        );
        let yaml = MOVING.replacen("timeline:\n", &steps, 1);
        let yaml = yaml.replacen("at: 30s", "at: 240s", 1);
        let yaml = yaml.replacen("seed: 1", &format!("seed: {seed}"), 1);
        // The AMF is so slow that it handles much only after a gNB has failed or started, and phones rest.
        let yaml = if seed % 2 == 0 {
            // It turns nobody away. Phones that it turns away stay away for longer than this lasts.
            let slow = "limits:\n  functions: {amf: {at_once: 1, time: 15ms, back_off: none, ask_gnbs: none}}\nnetwork:\n";
            let rests = "\n    rest_after: 2s\n    tracking_area:";
            let yaml = yaml.replacen("network:\n", slow, 1);
            yaml.replace("\n    tracking_area:", rests)
        } else {
            yaml
        };
        let mut simulation = ready(&yaml);
        // A saved run goes on in the same way.
        let half = Time::ZERO.after(Duration::from_millis(random.below(80_000)));
        simulation.sim.run_until(half, &mut ());
        let saved = serde_json::to_string(&simulation.sim).unwrap();
        let mut restored: Sim<AnyNode, Between> = serde_json::from_str(&saved).unwrap();
        let end = Time::ZERO.after(Duration::from_secs(240));
        simulation.sim.run_until(end, &mut ());
        restored.run_until(end, &mut ());
        assert_eq!(
            serde_json::to_string(&simulation.sim).unwrap(),
            serde_json::to_string(&restored).unwrap(),
            "{yaml}"
        );
        assert_eq!(simulation.outcome().1, [""; 0], "{yaml}");
        assert_eq!(associations(&simulation), 3, "{yaml}");
    }
}
