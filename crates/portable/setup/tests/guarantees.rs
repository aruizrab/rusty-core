//! Which flows with a guaranteed rate a cell takes, in the network of `scenarios/emergency-crews.yaml`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_smf as smf;
use rusty_core_types::{
    Supi,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_ue as ue;

const EXAMPLE: &str = include_str!("../../../../scenarios/emergency-crews.yaml");

#[derive(Default)]
struct Log {
    names: BTreeMap<NodeId, String>,
    /// What the gNB did, with the second and the phone.
    refused: Vec<(u64, String)>,
    ended: Vec<(u64, String)>,
    /// Whose guaranteed rate the gNB no longer keeps, or keeps again.
    news: Vec<(u64, String, bool)>,
    /// How many of these the SMF heard of.
    heard: usize,
    /// The phones that have the flow after the SMF.
    with_flow: BTreeSet<Supi>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let second = event.time.as_nanos() / 1_000_000_000;
        match &event.kind {
            EventKind::Reported(Event::Gnb(gnb::Event::FlowRefused { phone, .. })) => {
                let phone = self.names[&phone.unwrap()].clone();
                self.refused.push((second, phone));
            }
            EventKind::Reported(Event::Gnb(gnb::Event::FlowEnded { phone, .. })) => {
                self.ended.push((second, self.names[phone].clone()));
            }
            EventKind::Reported(Event::Smf(
                smf::Event::DataSessionOpened { supi, flows, .. }
                | smf::Event::DataSessionChanged { supi, flows, .. },
            )) => {
                if flows.is_empty() {
                    self.with_flow.remove(supi);
                } else {
                    self.with_flow.insert(*supi);
                }
            }
            EventKind::Reported(Event::Gnb(gnb::Event::RateNotKept { phone, .. })) => {
                self.news.push((second, self.names[phone].clone(), false));
            }
            EventKind::Reported(Event::Gnb(gnb::Event::RateKeptAgain { phone, .. })) => {
                self.news.push((second, self.names[phone].clone(), true));
            }
            EventKind::Reported(Event::Smf(smf::Event::GuaranteeChanged { .. })) => self.heard += 1,
            _ => {}
        }
    }
}

fn run(yaml: &str) -> Log {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log {
        names: (simulation.names.iter())
            .map(|(node, name)| (*node, name.clone()))
            .collect(),
        ..Log::default()
    };
    let end = Time::from_nanos(20_000_000_000);
    simulation.sim.run_until(end, &mut log);
    log
}

fn phones(numbers: &[(u64, &str)]) -> Vec<(u64, String)> {
    let numbers = numbers.iter();
    numbers
        .map(|(second, name)| (*second, (*name).to_owned()))
        .collect()
}

#[test]
fn the_lowest_number_gets_in_first() {
    let log = run(EXAMPLE);
    let refused = phones(&[(1, "residents-7"), (1, "residents-8")]);
    assert_eq!(log.refused, refused);
    let ended = phones(&[
        (10, "residents-6"),
        (10, "residents-5"),
        (10, "residents-4"),
    ]);
    assert_eq!(log.ended, ended);
    // The SMF knows who still has a flow: three residents and all rescuers.
    let known: Vec<_> = log.with_flow.iter().map(ToString::to_string).collect();
    let expected =
        [1_u64, 2, 3, 1001, 1002, 1003].map(|it| format!("imsi-{}", 999_700_000_000_000 + it));
    assert_eq!(known, expected);
}

/// A flow can say it instead of its contract, and nobody loses anything to one that is alike.
#[test]
fn a_flow_can_have_its_own_priority() {
    let own = EXAMPLE.replace(
        "        five_qi: 2 #",
        "        admission_priority: 10\n        five_qi: 2 #",
    );
    assert_ne!(own, EXAMPLE);
    let log = run(&own);
    assert_eq!(log.ended, []);
    assert_eq!(log.refused.len(), 5);
}

/// From 1 s on, the cell carries as much as three of them need.
#[test]
fn a_step_changes_how_much_a_cell_guarantees() {
    let step = "timeline:\n  fog: {at: 1s, for: 11s, who: valley, do: change_limits, uplink: 5Mbps, phones: 100}\n";
    let log = run(&EXAMPLE.replace("timeline:\n", step));
    // Three got in before, and nobody loses that to the fog.
    let refused = [(1, "residents-4"), (1, "residents-5"), (1, "residents-6")];
    assert_eq!(log.refused[..3], phones(&refused));
    let ended: Vec<_> = log.ended.iter().map(|(second, _)| *second).collect();
    assert_eq!(ended, [10, 10, 10]);
}

/// Six residents have 1500 kbit/s each in a cell of 10 Mbit/s. A flow that cannot get more keeps what it had.
#[test]
fn a_step_that_asks_for_too_much_takes_nothing_away() {
    let raised = |megabits: &str| {
        let rate = format!("{{uplink: {megabits}, downlink: {megabits}}}");
        let step = format!(
            "timeline:\n  more: {{at: 5s, for: 3s, who: pcf, do: change_policy, flows: {{video: {{streams: [video], \
             five_qi: 2, guaranteed: {rate}, highest: {rate}}}}}}}\n"
        );
        let yaml = EXAMPLE.replace("timeline:\n", &step);
        let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
        let mut simulation = Simulation::new(&scenario).unwrap();
        let mut flows = Rates::default();
        let end = Time::from_nanos(7_000_000_000);
        simulation.sim.run_until(end, &mut flows);
        let mut kilobits: Vec<_> = flows.0.into_values().collect();
        kilobits.sort_unstable();
        kilobits
    };
    assert_eq!(raised("3Mbps"), [0, 0, 1500, 1500, 1500, 1500, 1500, 1500]);
    assert_eq!(raised("2Mbps"), [0, 0, 1500, 1500, 1500, 1500, 2000, 2000]);
    assert_eq!(raised("1Mbps"), [1000; 8]);
}

/// The guaranteed rate of each phone after the SMF, in kilobits up.
#[derive(Default)]
struct Rates(BTreeMap<Supi, u64>);

impl Observer<AnyNode> for Rates {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Smf(
            smf::Event::DataSessionOpened { supi, flows, .. }
            | smf::Event::DataSessionChanged { supi, flows, .. },
        )) = &event.kind
        {
            let rates = flows.first().and_then(|flow| flow.rates);
            let kilobits = rates.map_or(0, |rates| rates.guaranteed_uplink.get() / 1000);
            self.0.insert(*supi, kilobits);
        }
    }
}

/// The gNB says whose rate it cannot keep for a while (TS 23.501 §5.7.2.4).
#[test]
fn a_smaller_cell_does_not_keep_every_rate() {
    let step =
        "timeline:\n  fog: {at: 5s, for: 3s, who: valley, do: change_limits, uplink: 7Mbps}\n";
    let log = run(&EXAMPLE.replace("timeline:\n", step));
    let news = [(5, false), (8, true)].map(|(second, is_kept)| {
        ["residents-5", "residents-6"].map(|name| (second, name.to_owned(), is_kept))
    });
    assert_eq!(log.news, news.concat());
    assert_eq!(log.heard, 4);
    // Everybody keeps the flow until the rescuers come.
    assert!(log.ended.iter().all(|(second, _)| *second == 10));
}

/// A phone whose flow needs 1 Mbit/s in each direction, between two cells of 4 and 1 Mbit/s.
const TWO_GNBS: &str = "
format: 2
seed: 1
network: {plmn: 999-70, slices: ['1'], pcf: {}}
radio: {environment: urban_macro, handover: {offset: 15, hysteresis: 15}, second_gnb: {automatic: false}}
gnbs:
  west:
    id: 000001/24
    tracking_area: '000001'
    position: {x: 0, y: 0}
    limits: {cell: {downlink: 4Mbps, uplink: 4Mbps}}
  east:
    id: 000002/24
    tracking_area: '000001'
    position: {x: 600, y: 0}
    channel: 650000
    limits: {cell: {downlink: 1Mbps, uplink: 1Mbps}}
contracts:
  caller:
    flows:
      video:
        streams: [video]
        five_qi: 2
        guaranteed: {uplink: 1Mbps, downlink: 1Mbps}
        highest: {uplink: 1Mbps, downlink: 1Mbps}
phones: {}
groups:
  callers:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    two_gnbs: 100%
    area: {from: {x: 290, y: 0}, to: {x: 290, y: 0}}
    contract: caller
    open_session_after: 500ms
    traffic: {video: {every: 40ms, uplink: {packets: 2, octets: 1100}, downlink: {packets: 2, octets: 1100}}}
timeline:
  join: {at: 0s, who: callers, do: register}
capture: {interfaces: [n2]}
stop: {at: 9s}
";

/// What gNBs and the SMF say about flows and second gNBs.
#[derive(Default)]
struct News {
    names: BTreeMap<NodeId, String>,
    lines: Vec<String>,
}

impl Observer<AnyNode> for News {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Reported(reported) = &event.kind else {
            return;
        };
        let what = match reported {
            Event::Gnb(gnb::Event::FlowRefused { stays: true, .. }) => "no more room",
            Event::Gnb(gnb::Event::FlowRefused { .. }) => "no room",
            Event::Gnb(gnb::Event::FlowEnded { .. }) => "ended",
            Event::Gnb(gnb::Event::SecondGnbAdded { .. }) => "has a second gNB",
            Event::Gnb(gnb::Event::SecondGnbNotAdded { .. }) => "gets no second gNB",
            Event::Gnb(gnb::Event::SecondGnbReleased { .. }) => "has none",
            Event::Gnb(gnb::Event::RateNotKept { .. })
            | Event::Smf(smf::Event::GuaranteeChanged { is_kept: false, .. }) => "not kept",
            Event::Gnb(gnb::Event::RateKeptAgain { .. })
            | Event::Smf(smf::Event::GuaranteeChanged { .. }) => "kept",
            Event::Phone(ue::Event::ReportedBySmf { .. }) => "got an error",
            _ => return,
        };
        let second = event.time.as_nanos() / 1_000_000_000;
        let name = &self.names[&event.node];
        self.lines.push(format!("{second} {name} {what}"));
    }
}

/// What they say after these steps.
fn with_steps(yaml: &str, steps: &[&str]) -> Vec<String> {
    let steps = steps.iter().enumerate();
    let steps: Vec<_> = steps
        .map(|(i, step)| {
            format!(
                "  s{i}: {{{step}}}
"
            )
        })
        .collect();
    let steps = steps.concat();
    let yaml = yaml.replace("capture:", &format!("{steps}capture:"));
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let names = simulation.names.iter();
    let mut news = News {
        names: names.map(|(node, name)| (*node, name.clone())).collect(),
        lines: vec![],
    };
    let end = Time::from_nanos(9_000_000_000);
    simulation.sim.run_until(end, &mut news);
    news.lines
}

const SHARE: &str = "at: 3s, who: callers, do: add_second_gnb, to: east";
const SMALL_WEST: &str = "at: 4s, who: west, do: change_limits, downlink: 500kbps";
const SMALL_EAST: &str = "at: 5s, who: east, do: change_limits, downlink: 500kbps";

/// The flow stays where there is room.
#[test]
fn a_second_gnb_takes_a_session_only_with_all_flows() {
    let large = TWO_GNBS.replace(
        ": 1Mbps, downlink: 1Mbps}\n        ",
        ": 2Mbps, downlink: 2Mbps}\n        ",
    );
    let large = large.replace(
        "highest: {uplink: 1Mbps, downlink: 1Mbps}",
        "highest: {uplink: 2Mbps, downlink: 2Mbps}",
    );
    assert_ne!(large, TWO_GNBS);
    let news = with_steps(&large, &[SHARE]);
    assert_eq!(news, ["3 east no room", "3 west gets no second gNB"]);
    // The first gNB keeps the rate, so it says nothing.
    let news = with_steps(TWO_GNBS, &[SHARE, SMALL_EAST]);
    let back = [
        "3 west has a second gNB",
        "5 east not kept",
        "5 west has none",
    ];
    assert_eq!(news, back);
}

/// So its own limits count again only when the session comes back.
#[test]
fn a_first_gnb_does_not_count_what_its_phones_have_elsewhere() {
    let back = "at: 6s, who: callers, do: release_second_gnb";
    let news = with_steps(TWO_GNBS, &[SHARE, SMALL_WEST, back]);
    let expected = [
        "3 west has a second gNB",
        "6 west has none",
        "6 west not kept",
        "6 smf not kept",
    ];
    assert_eq!(news, expected);
    let news = with_steps(TWO_GNBS, &[SHARE, SMALL_WEST, SMALL_EAST]);
    let neither = [
        "3 west has a second gNB",
        "5 east not kept",
        "5 west has none",
        "5 west not kept",
        "5 smf not kept",
    ];
    assert_eq!(news, neither);
    // The other way round, the second gNB helps.
    let early = SMALL_WEST.replace("4s", "2s");
    let news = with_steps(TWO_GNBS, &[&early, SHARE]);
    let helped = [
        "2 west not kept",
        "2 smf not kept",
        "3 west kept",
        "3 west has a second gNB",
        "3 smf kept",
    ];
    assert_eq!(news, helped);
}

/// A step asks for more than the second gNB has.
#[test]
fn a_second_gnb_checks_whether_a_higher_rate_fits() {
    let raise = |rate: &str| {
        let rate = format!("{{uplink: {rate}, downlink: {rate}}}");
        format!(
            "at: 5s, who: pcf, do: change_policy, flows: {{video: {{streams: [video], five_qi: 2, \
             guaranteed: {rate}, highest: {rate}}}}}"
        )
    };
    let news = with_steps(TWO_GNBS, &[SHARE, &raise("3Mbps")]);
    let expected = [
        "3 west has a second gNB",
        "5 east no more room",
        "5 west has none",
    ];
    assert_eq!(news, expected);
    let news = with_steps(TWO_GNBS, &[SHARE, &raise("900kbps")]);
    assert_eq!(news, ["3 west has a second gNB"]);
    // The first gNB does not have to have room as long as the session is elsewhere.
    let wide = TWO_GNBS.replace(
        "limits: {cell: {downlink: 1Mbps, uplink: 1Mbps}}",
        "limits: {cell: {downlink: 9Mbps}}",
    );
    let news = with_steps(&wide, &[SHARE, &raise("6Mbps")]);
    assert_eq!(news, ["3 west has a second gNB"]);
}

/// TS 23.501 §5.7.2.4.1a: a gNB that takes a flow can keep its rate.
#[test]
fn a_handover_makes_a_rate_kept_again() {
    let small = "at: 2s, who: west, do: change_limits, downlink: 500kbps";
    let go = "at: 3s, who: callers, do: hand_over, to: east";
    for xn in ["", "    xn: []\n"] {
        let yaml = TWO_GNBS.replace("    two_gnbs: 100%\n", "");
        let yaml = yaml.replace(
            "    channel: 650000\n",
            &format!("    channel: 650000\n{xn}"),
        );
        let news = with_steps(&yaml, &[small, go]);
        assert_eq!(news, ["2 west not kept", "2 smf not kept", "3 smf kept"]);
    }
}

/// It counts once for the phone, so nobody has to go for it.
#[test]
fn a_handover_to_the_own_second_gnb_counts_the_rate_once() {
    let go = "at: 5s, who: callers, do: hand_over, to: east";
    let news = with_steps(TWO_GNBS, &[SHARE, go]);
    assert_eq!(news, ["3 west has a second gNB", "5 west has none"]);
}

/// The phone answers the first command only after the SMF has sent the second one.
#[test]
fn a_flow_that_goes_for_another_one_of_its_session_confuses_nobody() {
    let step = |importance: u8| {
        let rates = "guaranteed: {uplink: 3Mbps, downlink: 3Mbps}, highest: {uplink: 3Mbps, downlink: 3Mbps}";
        format!(
            "at: 5s, who: pcf, do: change_policy, flows: {{call: {{streams: [call], five_qi: 2, \
             admission_priority: {importance}, {rates}}}}}"
        )
    };
    let large = TWO_GNBS.replace(": 1Mbps, downlink: 1Mbps}\n", ": 2Mbps, downlink: 2Mbps}\n");
    let large = large.replace(
        "traffic: {",
        "traffic: {call: {every: 40ms, uplink: {packets: 1, octets: 100}}, ",
    );
    assert_eq!(with_steps(&large, &[&step(1)]), ["5 west ended"]);
    assert_eq!(with_steps(&large, &[&step(15)]), ["5 west no room"]);
}

/// It starts without its state, and with the rates that count then.
#[test]
fn a_gnb_that_was_off_learns_what_its_cell_carries() {
    let yaml = TWO_GNBS.replace("at: 0s, who: callers", "at: 6s, who: callers");
    let broken = "at: 1s, for: 3s, who: west, do: fail";
    let small = "at: 2s, who: west, do: change_limits, downlink: 500kbps";
    let short = "at: 2s, for: 1s, who: west, do: change_limits, downlink: 500kbps";
    let news = with_steps(&yaml, &[broken, small]);
    assert!(news.iter().any(|it| it == "6 west no room"), "{news:?}");
    assert_eq!(with_steps(&yaml, &[broken, short]), [""; 0]);
    // What it heard before it was off does not count any more.
    for (usual, before, expected) in [("4Mbps", "500kbps", false), ("500kbps", "9Mbps", true)] {
        let yaml = yaml.replace(
            "cell: {downlink: 4Mbps",
            &format!("cell: {{downlink: {usual}"),
        );
        let step =
            format!("at: 500ms, for: 1500ms, who: west, do: change_limits, downlink: {before}");
        let news = with_steps(&yaml, &[broken, &step]);
        let is_refused = news.iter().any(|it| it == "6 west no room");
        assert_eq!(is_refused, expected, "{usual} {news:?}");
    }
}
