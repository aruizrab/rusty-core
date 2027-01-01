//! Phones whose contract includes an amount of data, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::time::Duration;

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_pcf as pcf;
use rusty_core_scenario::{OpenScenario, Scenario};
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::{Supi, collections::BTreeMap};
use rusty_core_ue as ue;
use rusty_core_upf as upf;

/// Each burst has 1,000 octets up and 9,000 down, so 10 kB in each second.
// Its app goes on whatever gets lost, so that what comes shows when data is there.
const TRAFFIC: &str = "traffic: {data: {every: 1s, uplink: {packets: 10, octets: 100}, \
                       downlink: {packets: 90, octets: 100}, \
    on_failure: {like: patient, answer_within: 1h}}}";

/// Phones with this contract, which begin to send at 2 s.
fn with(data: &str, network: &str, timeline: &str, stop: u32) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}{network}}}
gnbs: {{a: {{id: 000001/24, tracking_area: \"000001\"}}}}
contracts:
  some: {{data: {{{data}}}}}
  other: {{}}
phones: {{}}
groups:
  g: {{first_supi: imsi-999700000000001, count: 1, gnbs: [a], contract: some, open_session_after: 1s,
      real_packets: \"0%\", {TRAFFIC}}}
  h: {{first_supi: imsi-999700000000011, count: 1, gnbs: [a], contract: other, open_session_after: 1s,
      real_packets: \"0%\", {TRAFFIC}}}
capture: {{interfaces: []}}
stop: {{at: {stop}s}}
timeline:
  start: {{at: 1s, who: [g, h], do: register}}
  {timeline}
"
    )
}

/// What the PCF says about the data, and what each phone got in each second.
#[derive(Default)]
struct Log {
    data: Vec<(f64, pcf::Event)>,
    received: BTreeMap<NodeId, BTreeMap<u64, u64>>,
    stopped: u64,
    /// When which phone heard of a new rate to it for a data session, in bits per second.
    rates: Vec<(u64, NodeId, u64)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let seconds = event.time.since(Time::ZERO).as_secs_f64();
        match event.kind {
            EventKind::Reported(Event::Pcf(
                said @ (pcf::Event::DataUsedUp { .. }
                | pcf::Event::DataAdded { .. }
                | pcf::Event::DataTaken { .. }
                | pcf::Event::PeriodBegan { .. }),
            )) => self.data.push((seconds, *said)),
            EventKind::Reported(Event::Phone(ue::Event::TrafficReceived { amount, .. })) => {
                let of_phone = self.received.entry(event.node).or_default();
                let second = event.time.since(Time::ZERO).as_secs();
                *of_phone.entry(second).or_default() += amount.octets;
            }
            EventKind::Reported(Event::Phone(ue::Event::SessionChanged { ambr, .. })) => {
                let second = event.time.since(Time::ZERO).as_secs();
                let rate = ambr.downlink.get();
                self.rates.push((second, event.node, rate));
            }
            EventKind::Reported(Event::Upf(upf::Event::Stopped { amount, .. })) => {
                self.stopped += amount.octets;
            }
            _ => {}
        }
    }
}

struct Run {
    simulation: Simulation,
    log: Log,
}

impl Run {
    fn new(yaml: &str) -> Self {
        let scenario = Scenario::parse(yaml).unwrap_or_else(|error| panic!("{error:?}\n{yaml}"));
        Self {
            simulation: Simulation::new(&scenario).unwrap(),
            log: Log::default(),
        }
    }

    fn until(mut self, second: u64) -> Self {
        let end = Time::ZERO.after(Duration::from_secs(second));
        self.simulation.sim.run_until(end, &mut self.log);
        self
    }

    /// The octets that a phone got in these seconds.
    fn received(&self, name: &str, seconds: std::ops::Range<u64>) -> u64 {
        let names = &self.simulation.names;
        let (node, _) = names.iter().find(|(_, other)| *other == name).unwrap();
        let received = self.log.received.get(node);
        received.map_or(0, |all| all.range(seconds).map(|(_, octets)| octets).sum())
    }

    /// The end is what one expects.
    fn succeeds(&self) {
        assert_eq!(self.simulation.outcome().1, [""; 0]);
    }

    /// What the PCF said, with the second in which it did so.
    fn said(&self) -> Vec<(u64, pcf::Event)> {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a small number of seconds"
        )]
        let second = |seconds: f64| seconds as u64;
        let said = self.log.data.iter();
        said.map(|(at, event)| (second(*at), *event)).collect()
    }
}

fn first() -> Supi {
    "imsi-999700000000001".parse().unwrap()
}

/// The phone sends its first burst between 2 and 3 s, so 45 kB last until about 7 s.
#[test]
fn a_phone_is_stopped_when_its_data_is_used_up() {
    let run = Run::new(&with("included: 45kB, then: stop", "", "", 20)).until(20);
    let [(at, pcf::Event::DataUsedUp { supi })] = run.said()[..] else {
        panic!("{:?}", run.said());
    };
    assert_eq!(supi, first());
    assert!((5..=8).contains(&at), "{at}");
    assert!(run.received("g-1", 0..at + 1) > 35_000);
    assert_eq!(run.received("g-1", at + 1..20), 0);
    assert!(run.log.stopped > 5_000, "{}", run.log.stopped);
    // The other phone goes on.
    assert!(run.received("h-1", at + 1..20) > 80_000);
    // Nobody expects that everything arrives.
    run.succeeds();
}

/// A flow of its own uses up the same data and stops with the rest, although the rate of its data session does not
/// count for it. A slower data session does not slow it down, if its own rate is guaranteed.
#[test]
fn a_guaranteed_flow_stops_too_but_gets_no_slower() {
    let guaranteed = "five_qi: 2, guaranteed: {uplink: 100kbps, downlink: 100kbps}, \
                      highest: {uplink: 200kbps, downlink: 200kbps}";
    let flow = format!("flows: {{own: {{streams: [data], {guaranteed}}}}}");
    let of_contract = |then: &str, more: &str| {
        let data = format!("included: 45kB, then: {then}");
        let yaml = with(&data, "", more, 25);
        yaml.replace(
            &format!("data: {{{data}}}"),
            &format!("data: {{{data}}}, {flow}"),
        )
    };
    let more = "more: {at: 15s, who: g, do: add_data, amount: 1MB}";
    let by_step = format!("{more}\n  own: {{at: 10s, who: pcf, do: change_policy, {flow}}}");
    let stop = "included: 45kB, then: stop";
    for yaml in [of_contract("stop", more), with(stop, "", &by_step, 25)] {
        let run = Run::new(&yaml).until(25);
        let (over, _) = run.said()[0];
        assert!((5..=8).contains(&over), "{over}");
        assert_eq!(run.received("g-1", over + 1..15), 0, "{yaml}");
        assert!(run.log.stopped > 5_000, "{}", run.log.stopped);
        assert!(run.received("g-1", 16..25) > 60_000);
        run.succeeds();
    }

    let slower = "{slow_down: {session_rate: {downlink: 8kbps}, phone_rate: {downlink: 8kbps}}}";
    let run = Run::new(&of_contract(slower, "")).until(20);
    let (over, _) = run.said()[0];
    assert!(run.received("g-1", over + 1..20) >= 9_000 * (18 - over));
    run.succeeds();
}

/// 1 Mbit/s would be enough for all, so this can only be the lower rate: 8 kbit/s are 1 kB in each second.
#[test]
fn a_phone_gets_slower_and_faster_again() {
    let slower = "included: 45kB, then: {slow_down: {session_rate: {downlink: 8kbps}}}";
    let more = "more: {at: 15s, who: g, do: add_data, amount: 1MB}";
    let run = Run::new(&with(slower, "", more, 25)).until(25);
    let [
        (over, pcf::Event::DataUsedUp { .. }),
        (15, pcf::Event::DataAdded { left, .. }),
    ] = run.said()[..]
    else {
        panic!("{:?}", run.said());
    };
    assert_eq!(left, 1_000_000);
    // Two seconds may pass at once.
    let slow = run.received("g-1", over + 1..15);
    assert!((1..=2_000 + 1_000 * (15 - over)).contains(&slow), "{slow}");
    assert!(run.received("g-1", 16..25) > 60_000);
    assert_eq!(run.log.stopped, 0);
    run.succeeds();

    let of_phone = slower.replace("session_rate", "phone_rate");
    let run = Run::new(&with(&of_phone, "", more, 25)).until(25);
    let slow = run.received("g-1", over + 1..15);
    assert!((1..=2_000 + 1_000 * (15 - over)).contains(&slow), "{slow}");
    assert!(run.received("g-1", 16..25) > 60_000);
}

#[test]
fn a_new_period_begins() {
    let data =
        "included: 45kB, used_before: 45kB, renews_every: 10s, first_renewal: 4s, then: stop";
    let run = Run::new(&with(
        data,
        "",
        "now: {at: 20s, who: g, do: renew_data}",
        26,
    ))
    .until(26);
    let supi = first();
    let began = pcf::Event::PeriodBegan {
        supi,
        included: 45_000,
    };
    let over = pcf::Event::DataUsedUp { supi };
    let said = run.said();
    let began: Vec<_> = said
        .iter()
        .filter(|(_, event)| *event == began)
        .map(|(at, _)| *at)
        .collect();
    assert_eq!(began, [4, 14, 20, 24]);
    let over: Vec<_> = said
        .iter()
        .filter(|(_, event)| *event == over)
        .map(|(at, _)| *at)
        .collect();
    assert_eq!(over[0], 0);
    assert_eq!(run.received("g-1", 0..4), 0);
    assert!(run.received("g-1", 4..14) >= 27_000);
    assert!(run.received("g-1", 14..20) >= 27_000);
    run.succeeds();
}

/// The steps are about the contract, so they work for phones that are off, and do nothing for those without data.
#[test]
fn steps_reach_phones_that_are_off() {
    let steps = "a: {at: 100ms, who: g, do: use_up_data, amount: 5kB}
  b: {at: 200ms, who: g, do: add_data, amount: 1kB}
  c: {at: 300ms, who: g, do: use_up_data}
  d: {at: 400ms, who: g, do: add_data, amount: 7kB}
  e: {at: 500ms, who: [g, h], do: use_up_data, amount: 9kB}
  f: {at: 600ms, who: g, do: renew_data}";
    let run = Run::new(&with("included: 45kB, then: stop", "", steps, 5)).until(1);
    let supi = first();
    let expected = [
        pcf::Event::DataTaken {
            supi,
            amount: 5_000,
            left: 40_000,
        },
        pcf::Event::DataAdded {
            supi,
            amount: 1_000,
            left: 41_000,
        },
        pcf::Event::DataTaken {
            supi,
            amount: 41_000,
            left: 0,
        },
        pcf::Event::DataUsedUp { supi },
        pcf::Event::DataAdded {
            supi,
            amount: 7_000,
            left: 7_000,
        },
        pcf::Event::DataTaken {
            supi,
            amount: 7_000,
            left: 0,
        },
        pcf::Event::DataUsedUp { supi },
        pcf::Event::PeriodBegan {
            supi,
            included: 45_000,
        },
    ];
    let said: Vec<_> = run.log.data.iter().map(|(_, event)| *event).collect();
    assert_eq!(said, expected);
}

/// The step comes together with others for the same phone, and nobody mistakes it for one of them. If the phone
/// cannot register, that is still wrong.
#[test]
fn data_changes_nothing_that_is_expected() {
    let steps = "a: {at: 5s, who: g, do: deregister}
  b: {at: 5s, who: g, do: renew_data}
  c: {at: 7s, who: g, do: renew_data}";
    let run = Run::new(&with("included: 1MB, then: stop", "", steps, 9)).until(9);
    let totals = run.simulation.outcome().0.to_string();
    assert!(totals.contains("1 of 2 phones registered"), "{totals}");
    run.succeeds();

    let steps = "a: {when: {node: g-1, kind: sent}, who: g, do: renew_data}
  b: {at: 1s, for: 9s, who: {interface: radio}, do: drop, fault: false}";
    let run = Run::new(&with("included: 1MB, then: stop", "", steps, 9)).until(9);
    let wrong = run.simulation.outcome().1;
    assert!(
        wrong.contains(&"g-1 is not registered".to_owned()),
        "{wrong:?}"
    );
}

/// The PCF starts again, and still knows what is left and when periods begin.
#[test]
fn a_restart_of_the_pcf_keeps_the_amounts() {
    let data = "included: 45kB, renews_every: 12s, then: stop";
    let without = Run::new(&with(data, "", "", 16)).until(16);
    let restart = "crash: {at: 4s, who: pcf, do: restart}
  again: {at: 9s, who: pcf, do: restart}";
    let run = Run::new(&with(data, "", restart, 16)).until(16);
    assert_eq!(run.log.data, without.log.data);
    assert_eq!(run.received("g-1", 0..16), without.received("g-1", 0..16));
    assert_eq!(run.log.data.len(), 2);
}

/// All sessions of a phone use the same amount, and one that opens after its end is stopped too.
#[test]
fn every_session_follows() {
    let steps = "second: {at: 3s, who: g, do: open_session, session: 2}
  pings: {at: 4s, who: g, do: ping, session: 2}
  end: {at: 5s, who: g, do: use_up_data}
  third: {at: 6s, who: g, do: open_session, session: 3}
  silent: {at: 7s, who: g, do: ping, session: 2}
  silent-too: {at: 7500ms, who: g, do: ping, session: 3}
  more: {at: 10s, who: g, do: add_data, amount: 1MB}
  heard: {at: 11s, who: g, do: ping, session: 2}
  heard-too: {at: 12s, who: g, do: ping, session: 3}";
    let run = Run::new(&with("included: 1MB, then: stop", "", steps, 14)).until(14);
    let (totals, wrong) = run.simulation.outcome();
    assert_eq!(wrong, [""; 0]);
    let totals = totals.to_string();
    assert!(totals.contains(" 3 pings answered"), "{totals}");
}

/// A notice crosses a report of what was used, and the two say different things about how much is left. The phone gets
/// no more than otherwise. It sends 10 kB in each second, and has 110 kB.
#[test]
fn messages_that_cross_give_no_more_data() {
    let more = "more: {at: 4s, who: g, do: add_data, amount: 10kB}";
    let change = "do: change_policy, slice: \"1\", session_rate: {downlink: 90Mbps}";
    let lost = "lost: {at: 11s, for: 3s, who: {interface: sbi, from: smf, to: pcf}, do: drop}";
    let copied = "copied: {at: 3s, for: 900ms, who: {interface: sbi, from: pcf, to: smf}, \
                  do: duplicate, by: 10s}";
    let steps = [
        String::new(),
        format!("policy: {{at: 14100ms, who: pcf, {change}}}\n  {lost}"),
        format!("second: {{at: 14100ms, who: g, do: open_session, session: 2}}\n  {lost}"),
        format!("policy: {{at: 3s, who: pcf, {change}}}\n  {copied}"),
    ];
    for steps in steps {
        let timeline = format!("{more}\n  {steps}");
        let run = Run::new(&with("included: 100kB, then: stop", "", &timeline, 40)).until(40);
        let over = run
            .said()
            .into_iter()
            .find_map(|(at, said)| matches!(said, pcf::Event::DataUsedUp { .. }).then_some(at));
        // Without the lost report, 13 s.
        assert!((13..=16).contains(&over.unwrap()), "{over:?} with {steps}");
    }
}

/// Phones that come into a live run have their data from then on, and those with a time of their own draw it.
#[test]
fn phones_can_be_added() {
    let mut run = Run::new(&with("included: 1MB, then: stop", "", "", 60));
    let yaml = with("included: 1MB, then: stop", "", "", 60);
    let open = OpenScenario::parse(&yaml).unwrap();
    run = run.until(20);
    let piece = "contracts: {late: {data: {included: 45kB, renews_every: 10s, then: stop}}}
groups: {k: {first_supi: imsi-999700000000101, count: 1, gnbs: [a], contract: late, open_session_after: 1s,
  real_packets: \"0%\", traffic: {data: {every: 1s, uplink: {packets: 10, octets: 100}, downlink: {packets: 90, octets: 100}}}}}
timeline: {come: {at: 1s, who: k, do: register}, bye: {at: 22s, who: k, do: use_up_data}}";
    let added = open.add(piece, Duration::from_secs(20)).unwrap();
    run.simulation.change(&added, &mut run.log).unwrap();
    let run = run.until(47);
    let supi: Supi = "imsi-999700000000101".parse().unwrap();
    let began = pcf::Event::PeriodBegan {
        supi,
        included: 45_000,
    };
    let said = run.said();
    let began: Vec<_> = said
        .iter()
        .filter(|(_, event)| *event == began)
        .map(|(at, _)| *at)
        .collect();
    assert_eq!(began, [30, 40]);
    assert!(
        said.contains(&(42, pcf::Event::DataUsedUp { supi })),
        "{said:?}"
    );
    assert!(run.received("k-1", 20..45) >= 45_000);
}

/// The gNB releases a phone that is quiet for 2 s, and this one sends only every 10 s. So it sleeps when its data is
/// gone, and also when it gets more. It hears of the new rates when it wakes, and they count
/// from then on.
#[test]
fn a_sleeping_phone_gets_the_change_when_it_wakes() {
    let yaml = with(
        "included: 1MB, then: {slow_down: {session_rate: {downlink: 8kbps}}}",
        "",
        "gone: {at: 20s, who: g, do: use_up_data}\n  more: {at: 40s, who: g, do: add_data, amount: 1MB}",
        60,
    );
    let yaml = yaml.replacen("every: 1s", "every: 10s", 1);
    let yaml = yaml.replace("\"000001\"}", "\"000001\", inactivity_timer: 2s}");
    let run = Run::new(&yaml).until(60);
    let [(slower, _, 8_000), (faster, _, rate)] = &run.log.rates[..] else {
        panic!("{:?}", run.log.rates);
    };
    assert!((21..=31).contains(slower), "{slower}");
    assert!((41..=51).contains(faster), "{faster}");
    assert!(*rate > 8_000);
    // The first burst wakes the phone and gets there before the new rate, which lets 2 kB of the second pass.
    assert_eq!(run.received("g-1", 20..40), 11_000);
    // The same the other way round: 2 kB of the first, and all of the second.
    assert_eq!(run.received("g-1", 40..60), 11_000);
    run.succeeds();
}
