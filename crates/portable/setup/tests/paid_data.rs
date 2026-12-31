//! Phones that pay for their data, through the whole core.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::ops::Range;
use std::time::Duration;

use rusty_core_chf::{self as chf, Charge};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::{OpenScenario, Scenario};
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_smf as smf;
use rusty_core_types::{Money, Supi};
use rusty_core_ue as ue;

/// Each burst has 1,000 octets up and 9,000 down. There is one in each second.
const TRAFFIC: &str = "traffic: {data: {every: 1s, uplink: {packets: 10, octets: 100}, \
                       downlink: {packets: 90, octets: 100}}}";

/// 45 kB are free, and then 20 kB can be paid, so 65 kB in all.
const PREPAID: &str = "included: 45kB, then: {pay: {price: 1, per: 10kB, balance: 2}}";

/// A phone with this contract and one without, which begin to send at 2 s.
fn with(data: &str, timeline: &str, stop: u32) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}, chf: {{portion: 50kB}}}}
gnbs: {{a: {{id: 000001/24, tracking_area: \"000001\"}}}}
contracts:
  some: {{data: {{{data}}}}}
  counted: {{data: {{included: 1GB, then: stop}}}}
phones: {{}}
groups:
  g: {{first_supi: imsi-999700000000001, count: 1, gnbs: [a], contract: some, open_session_after: 1s,
      real_packets: \"0%\", {TRAFFIC}}}
  h: {{first_supi: imsi-999700000000011, count: 1, gnbs: [a], contract: counted, open_session_after: 1s,
      real_packets: \"0%\", {TRAFFIC}}}
capture: {{interfaces: []}}
stop: {{at: {stop}s}}
timeline:
  start: {{at: 1s, who: [g, h], do: register}}
  {timeline}
"
    )
}

/// What the CHF says, and what each phone got in each second.
#[derive(Default)]
struct Log {
    said: Vec<(u64, chf::Event)>,
    received: BTreeMap<NodeId, BTreeMap<u64, u64>>,
    not_charged: Vec<(u64, smf::ChargingFailure)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let second = event.time.since(Time::ZERO).as_secs();
        match event.kind {
            EventKind::Reported(Event::Chf(said)) => self.said.push((second, *said)),
            EventKind::Reported(Event::Smf(smf::Event::NotCharged { reason, .. })) => {
                self.not_charged.push((second, *reason));
            }
            EventKind::Reported(Event::Phone(ue::Event::TrafficReceived { amount, .. })) => {
                let of_phone = self.received.entry(event.node).or_default();
                *of_phone.entry(second).or_default() += amount.octets;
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
    fn received(&self, name: &str, seconds: Range<u64>) -> u64 {
        let names = &self.simulation.names;
        let (node, _) = names.iter().find(|(_, other)| *other == name).unwrap();
        let received = self.log.received.get(node);
        received.map_or(0, |all| all.range(seconds).map(|(_, octets)| octets).sum())
    }

    /// The end is what one expects.
    fn succeeds(&self) {
        assert_eq!(self.simulation.outcome().1, [""; 0]);
    }

    /// What all bills together say.
    fn charged(&self) -> (u64, Charge) {
        let bills = self.log.said.iter().filter_map(|(_, said)| match said {
            chf::Event::SessionCharged { used, charge, .. } => {
                Some((used.uplink + used.downlink, *charge))
            }
            _ => None,
        });
        bills.fold((0, Charge::default()), |(used, all), (more, charge)| {
            (used + more, all.plus(charge))
        })
    }

    /// When the CHF said something like this.
    fn seconds(&self, is_wanted: impl Fn(&chf::Event) -> bool) -> Vec<u64> {
        let said = self.log.said.iter().filter(|(_, said)| is_wanted(said));
        said.map(|(at, _)| *at).collect()
    }
}

const fn is_over(event: &chf::Event) -> bool {
    matches!(event, chf::Event::MoneyUsedUp { .. })
}

fn first() -> Supi {
    "imsi-999700000000001".parse().unwrap()
}

#[test]
fn a_phone_is_stopped_when_its_money_is_used_up() {
    let run = Run::new(&with(PREPAID, "bye: {at: 20s, who: g, do: deregister}", 22)).until(22);
    let over = run.seconds(is_over);
    assert!(matches!(over[..], [7..=9]), "{over:?}");
    assert_eq!(run.received("g-1", over[0] + 2..20), 0);
    // Nothing gets through that nobody has paid, but for a packet of 100 octets.
    let (used, charge) = run.charged();
    assert!((64_000..=65_200).contains(&used), "{used}");
    let expected = Charge {
        included: 45_000,
        paid: used - 45_000,
        unpaid: 0,
        cost: Money(2_000_000),
    };
    assert_eq!(charge, expected);
    // The other phone goes on.
    assert!(run.received("h-1", over[0] + 2..20) > 80_000);
    run.succeeds();
}

#[test]
fn a_phone_goes_on_once_somebody_pays() {
    let steps = "more: {at: 15s, who: g, do: add_money, amount: 100}
  bye: {at: 25s, who: g, do: deregister}";
    let run = Run::new(&with(PREPAID, steps, 27)).until(27);
    assert_eq!(run.received("g-1", 11..15), 0);
    assert!(run.received("g-1", 16..25) >= 72_000);
    let added = chf::Event::MoneyAdded {
        supi: first(),
        amount: Money(100_000_000),
        balance: Some(Money(100_000_000)),
    };
    assert_eq!(run.seconds(|said| *said == added), [15]);
    let (used, charge) = run.charged();
    assert_eq!(used, charge.included + charge.paid);
    assert_eq!(
        charge.cost,
        Money::ONE.times((used - 45_000).div_ceil(10_000))
    );
    run.succeeds();
}

/// With no balance, or if all may pass without money, nothing stops the phone.
#[test]
fn a_phone_that_pays_later_or_not_at_all_goes_on() {
    let bye = "bye: {at: 20s, who: g, do: deregister}";
    let nobody_pays = Run::new(&with("included: 1GB, then: stop", bye, 22)).until(22);
    let all = nobody_pays.received("g-1", 0..22);
    let later = PREPAID.replace(", balance: 2", "");
    let run = Run::new(&with(&later, bye, 22)).until(22);
    assert_eq!(run.received("g-1", 0..22), all);
    let (used, charge) = run.charged();
    assert!(used > 160_000, "{used}");
    assert_eq!((charge.unpaid, charge.paid), (0, used - 45_000));
    assert_eq!(
        charge.cost,
        Money::ONE.times((used - 45_000).div_ceil(10_000))
    );
    run.succeeds();

    let free = PREPAID.replace("balance: 2", "balance: 2, when_empty: let_pass");
    let run = Run::new(&with(&free, bye, 22)).until(22);
    assert_eq!(run.received("g-1", 0..22), all);
    let (used, charge) = run.charged();
    assert_eq!(charge.cost, Money(2_000_000));
    assert_eq!((charge.included, charge.paid), (45_000, 20_000));
    assert_eq!(charge.unpaid, used - 65_000);
    run.succeeds();

    // Another session of the phone changes nothing.
    let two = "second: {at: 3s, who: g, do: open_session, session: 2}
  pings: {at: 4s, who: g, do: ping, session: 2, every: 3s, times: 5}
  bye: {at: 20s, who: g, do: deregister}";
    let run = Run::new(&with(&free, two, 22)).until(22);
    assert_eq!(run.received("g-1", 0..22), all);
    run.succeeds();
}

#[test]
fn a_new_period_begins() {
    let data = "included: 45kB, used_before: 45kB, renews_every: 10s, first_renewal: 4s, \
                then: {pay: {price: 1, per: 1kB, balance: 0}}";
    let steps = "now: {at: 20s, who: g, do: renew_data}";
    let run = Run::new(&with(data, steps, 26)).until(26);
    let began = |said: &chf::Event| matches!(said, chf::Event::PeriodBegan { .. });
    assert_eq!(run.seconds(began), [4, 14, 20, 24]);
    assert_eq!(run.received("g-1", 0..4), 0);
    assert!(run.received("g-1", 4..14) >= 27_000);
    assert!(run.received("g-1", 14..20) >= 27_000);
    run.succeeds();
}

/// The steps go to the CHF if the phone pays, and to the PCF if not. They work for phones that are off.
#[test]
fn steps_reach_phones_that_are_off() {
    let steps = "a: {at: 100ms, who: [g, h], do: use_up_data, amount: 5kB}
  b: {at: 200ms, who: [g, h], do: add_data, amount: 1kB}
  c: {at: 300ms, who: [g, h], do: add_money, amount: 0.5}
  d: {at: 400ms, who: [g, h], do: renew_data}";
    let run = Run::new(&with(PREPAID, steps, 5)).until(1);
    let supi = first();
    let expected = [
        chf::Event::DataTaken {
            supi,
            amount: 5_000,
            left: 40_000,
        },
        chf::Event::DataAdded {
            supi,
            amount: 1_000,
            left: 41_000,
        },
        chf::Event::MoneyAdded {
            supi,
            amount: Money(500_000),
            balance: Some(Money(2_500_000)),
        },
        chf::Event::PeriodBegan {
            supi,
            included: 45_000,
        },
    ];
    let said: Vec<_> = run.log.said.iter().map(|(_, event)| *event).collect();
    assert_eq!(said, expected);
}

/// When the money is gone, it is gone for all of them, also for one that had something set aside. The second session counts
/// as used until 10 s after its ping, and gets an equal part until then.
#[test]
fn every_session_pays_from_the_same_balance() {
    let steps = "second: {at: 3s, who: g, do: open_session, session: 2}
  pings: {at: 4s, who: g, do: ping, session: 2}
  third: {at: 20s, who: g, do: open_session, session: 3}
  silent: {at: 21s, who: g, do: ping, session: 2}
  silent-too: {at: 21500ms, who: g, do: ping, session: 3}
  more: {at: 23s, who: g, do: add_money, amount: 100}
  heard: {at: 24s, who: g, do: ping, session: 2}
  heard-too: {at: 25s, who: g, do: ping, session: 3}
  bye: {at: 26s, who: g, do: deregister}";
    let run = Run::new(&with(PREPAID, steps, 28)).until(28);
    let (totals, wrong) = run.simulation.outcome();
    assert_eq!(wrong, [""; 0]);
    let totals = totals.to_string();
    assert!(totals.contains(" 3 pings answered"), "{totals}");
    let over = run.seconds(is_over);
    assert!(matches!(over[..], [9..20]), "{over:?}");
    let (used, charge) = run.charged();
    // The packet that uses up the last octet passes.
    assert!(charge.unpaid < 100, "{}", charge.unpaid);
    assert_eq!(charge.included, 45_000);
    assert_eq!(charge.paid, used - 45_000 - charge.unpaid);
    assert_eq!(charge.cost, Money::ONE.times(charge.paid.div_ceil(10_000)));
}

/// Everybody still knows what is left, and what was granted and lost is not paid twice.
#[test]
fn restarts_keep_the_money() {
    let bye = "bye: {at: 30s, who: g, do: deregister}";
    for node in ["chf", "pcf"] {
        let steps = format!(
            "crash: {{at: 4s, who: {node}, do: restart}}
  again: {{at: 7500ms, who: {node}, do: restart}}
  {bye}"
        );
        let run = Run::new(&with(PREPAID, &steps, 32)).until(32);
        let over = run.seconds(is_over);
        assert_eq!(over.len(), 1, "{node}: {over:?}");
        let received = run.received("g-1", 0..32);
        assert!((55_000..=58_700).contains(&received), "{node}: {received}");
    }
}

/// Without an answer for 5 s, the session ends, because nobody would pay for it. Others are not concerned.
#[test]
fn a_silent_chf_ends_the_sessions_that_it_charges() {
    let steps = "quiet: {at: 4s, for: 20s, who: {interface: sbi, to: chf}, do: drop}";
    let run = Run::new(&with(PREPAID, steps, 24)).until(24);
    let (at, reason) = run.log.not_charged[0];
    assert!((9..=11).contains(&at), "{at}");
    assert_eq!(reason, smf::ChargingFailure::Silence);
    assert_eq!(run.received("g-1", 11..24), 0);
    assert!(run.received("g-1", 0..11) <= 58_700);
    assert!(run.received("h-1", 11..24) > 90_000);
}

/// Whatever message gets lost, late or twice, nobody pays for more than the phone used, and nothing is free.
#[test]
fn lost_messages_do_not_change_the_bill() {
    for effect in ["drop", "delay, by: 2s", "duplicate, by: 100ms"] {
        for from in ["from: chf", "to: chf"] {
            for skip in 1..14 {
                let steps = format!(
                    "odd: {{at: 0s, for: 25s, who: {{interface: sbi, {from}}}, do: {effect}, skip: {skip}, count: 1}}
  bye: {{at: 25s, who: g, do: deregister}}"
                );
                let run = Run::new(&with(PREPAID, &steps, 45)).until(45);
                let what = format!("{effect} {from} {skip}");
                let (used, charge) = run.charged();
                assert!(used <= 65_200, "{what}: {used}");
                assert!(charge.cost <= Money(2_000_000), "{what}: {charge:?}");
                assert_eq!(charge.unpaid, 0, "{what}");
                let received = run.received("g-1", 0..45);
                assert!(received <= 58_700, "{what}: {received}");
                assert!(received + 1_000 <= used, "{what}: {received} of {used}");
            }
        }
    }
}

/// The UPF says what was used when the SMF hears it again, however long that takes.
#[test]
fn a_phone_goes_on_after_a_long_outage() {
    for contract in [
        PREPAID.replace("balance: 2", "balance: 100"),
        PREPAID.replace(", balance: 2", ""),
    ] {
        let steps = "outage: {at: 5s, for: 30s, who: {interface: n4}, do: drop}
  bye: {at: 60s, who: g, do: deregister}";
        let run = Run::new(&with(&contract, steps, 62)).until(62);
        // It has used up its portion, and nobody hears of that.
        assert_eq!(run.received("g-1", 20..34), 0);
        assert!(run.received("g-1", 40..60) > 150_000);
        let (used, charge) = run.charged();
        assert_eq!(used, charge.included + charge.paid);
        // The bill has everything that passed, up and down.
        assert!(used > run.received("g-1", 0..62), "{used}");
    }
}

/// Phones that come into a live run pay from then on.
#[test]
fn phones_can_be_added() {
    let yaml = with(PREPAID, "", 60);
    let mut run = Run::new(&yaml);
    let open = OpenScenario::parse(&yaml).unwrap();
    run = run.until(20);
    let piece = format!(
        "contracts: {{late: {{data: {{{PREPAID}}}}}}}
groups: {{k: {{first_supi: imsi-999700000000101, count: 1, gnbs: [a], contract: late, open_session_after: 1s,
  real_packets: \"0%\", {TRAFFIC}}}}}
timeline: {{come: {{at: 1s, who: k, do: register}}, more: {{at: 20s, who: k, do: add_money, amount: 100}},
  bye: {{at: 30s, who: k, do: deregister}}}}"
    );
    let added = open.add(&piece, Duration::from_secs(20)).unwrap();
    run.simulation.change(&added, &mut run.log).unwrap();
    let run = run.until(52);
    let over = run.seconds(is_over);
    assert!(matches!(over[..], [7..=9, 27..=34]), "{over:?}");
    assert_eq!(run.received("k-1", over[1] + 2..40), 0);
    assert!(run.received("k-1", 41..50) >= 63_000);
    let (used, charge) = run.charged();
    assert_eq!(used, charge.included + charge.paid);
}

/// The gNB releases a phone that is quiet for 2 s, and this one sends only every 10 s. The money comes while it sleeps.
#[test]
fn a_sleeping_phone_goes_on_when_it_wakes() {
    let data = "included: 15kB, then: {pay: {price: 1, per: 5kB, balance: 1}}";
    let steps = "more: {at: 37s, who: g, do: add_money, amount: 100}
  bye: {at: 65s, who: g, do: deregister}";
    let yaml = with(data, steps, 67);
    let yaml = yaml.replacen("every: 1s", "every: 10s", 1);
    let yaml = yaml.replace("\"000001\"}", "\"000001\", inactivity_timer: 2s}");
    let run = Run::new(&yaml).until(67);
    assert!(run.received("g-1", 0..37) <= 18_000);
    assert!(run.received("g-1", 37..65) >= 18_000);
    let (used, charge) = run.charged();
    assert_eq!(used, charge.included + charge.paid);
    run.succeeds();
}
