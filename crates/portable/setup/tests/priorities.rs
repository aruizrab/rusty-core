//! Who goes first in a full cell, in the network of `scenarios/full-cell.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/full-cell.yaml");

/// How many packets phones got, by group, contract, stream and time: before, during and after the step.
#[derive(Default)]
struct Log {
    kinds: BTreeMap<NodeId, String>,
    got: BTreeMap<(String, usize), u64>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Phone(ue::Event::TrafficReceived {
            stream,
            amount,
            ..
        })) = &event.kind
        {
            let second = event.time.as_nanos() / 1_000_000_000;
            let part = [10, 20, 30].partition_point(|end| *end <= second);
            let key = (format!("{} {stream}", self.kinds[&event.node]), part);
            *self.got.entry(key).or_default() += amount.packets;
        }
    }
}

impl Log {
    /// The packets for each phone in each second of the ten before the step, the ten of it, and the ten after it.
    fn each_second(&self, what: &str, phones: u64) -> [u64; 3] {
        [1, 2, 3].map(|part| {
            let got = self.got.get(&(what.to_owned(), part)).copied();
            got.unwrap_or_default() / (10 * phones)
        })
    }
}

fn run(yaml: &str) -> Log {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let phones = scenario.every_phone().into_iter().map(|(name, phone)| {
        let name = name.to_string();
        let (group, _) = name.split_once('-').unwrap();
        let kind = format!("{group} {}", phone.contract.unwrap());
        (name, kind)
    });
    let phones: BTreeMap<_, _> = phones.collect();
    let kinds = simulation.names.iter();
    let kinds = kinds.filter_map(|(node, name)| Some((*node, phones.get(name)?.clone())));
    let mut log = Log {
        kinds: kinds.collect(),
        ..Log::default()
    };
    let end = Time::from_nanos(40_000_000_000);
    simulation.sim.run_until(end, &mut log);
    log
}

/// Every phone asks for about 300 packets of its pages in a second.
#[test]
fn the_lowest_number_goes_first() {
    let log = run(EXAMPLE);
    let premium = log.each_second("fans premium pages", 4);
    assert!(premium.iter().all(|got| *got > 250), "{premium:?}");
    let basic = log.each_second("fans basic pages", 12);
    assert!(basic.iter().all(|got| *got < 180), "{basic:?}");
    let staff = log.each_second("staff basic pages", 4);
    assert!(staff[1] > 280, "{staff:?}");
    assert!(staff[0] < 180 && staff[2] < 180, "{staff:?}");
    // Nothing of the calls is lost. They end a second before the run does.
    let calls = log.each_second("talkers caller call", 2);
    assert_eq!(calls, [50, 50, 45]);
}

/// Without a number of its own, traffic has that of its 5QI (TS 23.501 table 5.7.4-1).
#[test]
fn a_5qi_brings_a_priority() {
    let yaml = EXAMPLE
        .replace("serving_priority: 20", "five_qi: 5")
        .replace("serving_priority: 5", "five_qi: 69");
    let log = run(&yaml);
    let premium = log.each_second("fans premium pages", 4);
    assert!(premium.iter().all(|got| *got > 250), "{premium:?}");
    let staff = log.each_second("staff basic pages", 4);
    assert!(staff[1] > 280 && staff[0] < 180, "{staff:?}");
}

/// Its rates stay as they are, so only the full cell makes it slower.
#[test]
fn a_phone_goes_last_once_it_has_used_up_its_data() {
    let yaml = EXAMPLE
        .replace(
            "serving_priority: 20",
            "serving_priority: 20\n    data: {included: 1GB, then: {slow_down: {serving_priority: 100}}}",
        )
        .replace(
            "timeline:\n",
            "timeline:\n  gone: {at: 20s, who: {contract: premium}, do: use_up_data}\n  \
             anew: {at: 30s, who: {contract: premium}, do: renew_data}\n",
        );
    let log = run(&yaml);
    let premium = log.each_second("fans premium pages", 4);
    assert!(premium[0] > 250 && premium[2] > 250, "{premium:?}");
    let basic = log.each_second("fans basic pages", 12);
    assert!(premium[1] < basic[1] / 2, "{premium:?} {basic:?}");
}

/// A call sends 80 kbit/s with its headers.
#[test]
fn only_the_guaranteed_rate_goes_first() {
    let last = "five_qi: 1\n        serving_priority: 127";
    let yaml = EXAMPLE
        .replace("five_qi: 1 #", &format!("{last} #"))
        .replace("cell: {downlink: 40Mbps", "cell: {downlink: 20Mbps");
    let calls = |yaml: &str| run(yaml).each_second("talkers caller call", 2);
    assert_eq!(calls(&yaml), [50, 50, 45]);
    let half = "guaranteed: {uplink: 40kbps, downlink: 40kbps}";
    let yaml = yaml.replace("guaranteed: {uplink: 100kbps, downlink: 100kbps}", half);
    let calls = calls(&yaml);
    assert!((20..40).contains(&calls[1]), "{calls:?}");
}
