//! What is left after a function restarted: nothing that another one lost, and phones that
//! came before, come during and come long after the restart can all use the network. And what is
//! left after messages between functions came late or twice.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{net::Ipv4Addr, time::Duration};

use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::{Authentication, Scenario, Subscription};
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::{
    PduSessionId, Supi,
    collections::{BTreeMap, BTreeSet},
};

const FUNCTIONS: [&str; 7] = ["amf", "ausf", "udm", "nssf", "pcf", "smf", "upf"];

/// Two gNBs, and these phones at the first one, with numbers from 1.
fn scenario(phones: &[&str], timeline: &str, faults: &str, stop: u32) -> Scenario {
    let phones = phones.iter().zip(1..).map(|(name, number)| {
        format!("  {name}: {{supi: imsi-99970000000000{number}, gnb: gnb-1}}\n")
    });
    let phones: String = phones.collect();
    let yaml = format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], nssf: {{}}, pcf: {{}}}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\", inactivity_timer: 20s}}
  gnb-2: {{id: 000002/24, tracking_area: \"000001\", inactivity_timer: 20s}}
phones:
{phones}
timeline:
{timeline}
{faults}
capture: {{interfaces: []}}
stop: {{at: {stop}s}}
"
    );
    Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?} in\n{yaml}"))
}

/// Steps of a phone, at these milliseconds.
fn steps(phone: &str, steps: &[(u32, &str)]) -> Vec<(u32, String)> {
    let line = |(at, action): &(u32, &str)| {
        let step = format!("  {phone}-{at}: {{at: {at}ms, who: {phone}, do: {action}}}\n");
        (*at, step)
    };
    steps.iter().map(line).collect()
}

fn in_order(mut steps: Vec<(u32, String)>) -> String {
    steps.sort_by_key(|(at, _)| *at);
    steps.into_iter().map(|(_, step)| step).collect()
}

type Sessions = BTreeSet<(Supi, PduSessionId)>;

struct Run {
    simulation: Simulation,
    phones: Vec<String>,
}

impl Run {
    fn new(phones: &[&str], timeline: &str, faults: &str, stop: u32) -> Self {
        let scenario = scenario(phones, timeline, faults, stop);
        Self {
            simulation: Simulation::new(&scenario).unwrap(),
            phones: phones.iter().map(|&phone| phone.to_owned()).collect(),
        }
    }

    fn until(&mut self, milliseconds: u64) {
        let end = Time::ZERO.after(Duration::from_millis(milliseconds));
        self.simulation.sim.run_until(end, &mut ());
    }

    fn node(&self, name: &str) -> &AnyNode {
        let mut names = self.simulation.names.iter();
        let (id, _) = names.find(|(_, other)| *other == name).unwrap();
        self.simulation.sim.node(*id).unwrap()
    }

    fn phone(&self, name: &str) -> &rusty_core_ue::Phone {
        let AnyNode::Phone(phone) = self.node(name) else {
            panic!("{name} is not a phone");
        };
        phone
    }

    fn supi(&self, name: &str) -> Supi {
        let position = self.phones.iter().position(|phone| phone == name).unwrap();
        let number = position + 1;
        format!("imsi-99970000000000{number}").parse().unwrap()
    }

    fn pings(&self) -> BTreeMap<&str, u64> {
        let phones = self.phones.iter().map(String::as_str);
        phones
            .map(|name| (name, self.phone(name).answered_pings()))
            .collect()
    }

    fn at_amf(&self) -> Sessions {
        let AnyNode::Amf(amf) = self.node("amf") else {
            panic!("no AMF");
        };
        amf.data_sessions().collect()
    }

    fn at_smf(&self) -> Vec<(Supi, PduSessionId, Option<Ipv4Addr>)> {
        let AnyNode::Smf(smf) = self.node("smf") else {
            panic!("no SMF");
        };
        smf.data_sessions().collect()
    }

    /// The AMF, the UPF and the PCF have the same sessions as the SMF, and each session its own
    /// address. The PCF has as many phones as the AMF. Returns the sessions.
    #[track_caller]
    fn core_agrees(&self, context: &str) -> Sessions {
        let at_smf = self.at_smf();
        let sessions: Sessions = at_smf.iter().map(|(supi, id, _)| (*supi, *id)).collect();
        let addresses: BTreeSet<_> = at_smf
            .iter()
            .map(|(.., address)| address.unwrap())
            .collect();
        assert_eq!(addresses.len(), at_smf.len(), "{context}: {at_smf:?}");
        assert_eq!(self.at_amf(), sessions, "{context}");

        let AnyNode::Upf(upf) = self.node("upf") else {
            panic!("no UPF");
        };
        assert_eq!(upf.sessions().count(), sessions.len(), "{context}");
        let AnyNode::Pcf(pcf) = self.node("pcf") else {
            panic!("no PCF");
        };
        assert_eq!(pcf.sessions(), sessions.len(), "{context}");
        let AnyNode::Amf(amf) = self.node("amf") else {
            panic!("no AMF");
        };
        assert_eq!(pcf.phones(), amf.registered_phones(), "{context}");
        sessions
    }

    /// The same, and no other session is at the UDM or a phone. Returns whose sessions they are.
    #[track_caller]
    fn all_agree(&self, context: &str) -> Vec<Supi> {
        let sessions = self.core_agrees(context);
        let AnyNode::Udm(udm) = self.node("udm") else {
            panic!("no UDM");
        };
        for name in &self.phones {
            let supi = self.supi(name);
            for id in (1..=15).map(|id| PduSessionId::new(id).unwrap()) {
                // A UDM that restarted does not learn again who serves a session (issue #686).
                if udm.serving_smf(supi, id).is_some() {
                    assert!(sessions.contains(&(supi, id)), "{context}: {name}");
                }
            }
            let of_phone = self.phone(name).data_sessions();
            let of_phone: Sessions = of_phone.map(|(id, _)| (supi, id)).collect();
            let of_smf = sessions.iter().filter(|(other, _)| *other == supi);
            let of_smf: Sessions = of_smf.copied().collect();
            assert_eq!(of_phone, of_smf, "{context}: {name}");
        }
        sessions.into_iter().map(|(supi, _)| supi).collect()
    }
}

/// A phone that is there before the restart and uses its session some time after it, one that comes
/// right after it, and one that comes long after it. All of them can use the network in the end.
/// What does not come back leaves nothing behind.
#[test]
fn phones_from_before_during_and_long_after_a_restart_are_served() {
    let phones = ["old", "silent", "during", "late"];
    let mut timeline = steps(
        "old",
        &[
            (1000, "register"),
            (2000, "open_session"),
            (3000, "ping"),
            (60_000, "ping"),
            // It has none if its session ended with the function. Otherwise this changes nothing.
            (70_000, "open_session"),
            (71_000, "ping"),
        ],
    );
    timeline.extend(steps(
        "silent",
        &[(1100, "register"), (2100, "open_session")],
    ));
    timeline.extend(steps(
        "during",
        &[
            (10_000, "register"),
            // After a restart of the AMF, the phone waits for ten seconds before it tries again.
            (25_000, "open_session"),
            // The SMF needs five seconds after a restart of the UPF.
            (35_000, "ping"),
            (41_000, "ping"),
        ],
    ));
    timeline.extend(steps(
        "late",
        &[
            (200_000, "register"),
            (201_000, "open_session"),
            (202_000, "ping"),
        ],
    ));
    // The silent phone sends something at last, only to learn what became of its session. It opens
    // it again some seconds later.
    timeline.extend(steps("silent", &[(210_000, "ping")]));
    let timeline = in_order(timeline);
    for function in FUNCTIONS {
        for at in [5000, 10_000, 10_500] {
            let fault = format!("  crash: {{at: {at}ms, who: {function}, do: restart}}\n");
            let context = format!("{function} at {at} ms");
            let mut run = Run::new(&phones, &timeline, &fault, 230);
            run.until(230_000);
            let pings = run.pings();
            assert_eq!(pings["during"], 2, "{context}");
            assert_eq!(pings["late"], 1, "{context}");
            assert!(pings["old"] >= 2, "{context}: {pings:?}");
            let left = run.all_agree(&context);
            let loses_sessions = ["amf", "smf", "upf"].contains(&function);
            if loses_sessions {
                assert_eq!(pings["silent"], 0, "{context}");
            } else {
                assert_eq!((pings["old"], pings["silent"]), (3, 1), "{context}");
            }
            assert_eq!(left, phones.map(|name| run.supi(name)), "{context}");
        }
    }
}

/// Phones that move and send all the time, so that a restart strikes in the middle of handovers,
/// calls and requests for a service. One more comes when all is calm, so that every function hears
/// from every other one.
fn busy_scenario(seed: u64, xn: &str, faults: &str) -> Scenario {
    let yaml = format!(
        "format: 2
seed: {seed}
network: {{plmn: 999-70, slices: [\"1\"], nssf: {{}}, pcf: {{}}}}
radio: {{environment: urban_macro}}
gnbs:
  west: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}, inactivity_timer: 2s{xn}}}
  east: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 300, y: 0}}, inactivity_timer: 2s{xn}}}
phones:
  last: {{supi: imsi-999700000000999, gnb: west}}
groups:
  runners:
    count: 10
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 1s
    traffic: {{app: {{every: 3s, uplink: {{packets: 1, octets: 100}}, downlink: {{packets: 1, octets: 100}}}}}}
    points: [{{x: 0, y: 30}}, {{x: 300, y: 30}}]
    mobility:
      model: path
      speed: 200km/h
timeline:
  arrive: {{at: 1s, who: runners, do: register, over: 5s}}
  join: {{at: 100s, who: last, do: register}}
  connect: {{at: 102s, who: last, do: open_session}}
  ping-all: {{at: 110s, who: runners, do: ping}}
  connect-again: {{at: 120s, who: last, do: open_session}}
  ping: {{at: 121s, who: last, do: ping}}
{faults}
capture: {{interfaces: []}}
stop: {{at: 125s}}
"
    );
    Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?} in\n{yaml}"))
}

/// Runs it until the end. The core agrees, no gNB has a session that the core does not have, and
/// the last phone is served. Returns how many sessions there are.
#[track_caller]
fn stays_consistent(seed: u64, xn: &str, faults: &str) -> usize {
    let context = format!("seed {seed}{xn}\n{faults}");
    let mut run = Run {
        simulation: Simulation::new(&busy_scenario(seed, xn, faults)).unwrap(),
        phones: Vec::new(),
    };
    run.until(125_000);
    assert_eq!(run.phone("last").answered_pings(), 1, "{context}");
    let sessions = run.core_agrees(&context);
    for number in 1..=10 {
        let name = format!("runners-{number}");
        let supi: Supi = format!("imsi-{}", 999_700_000_000_000_u64 + number)
            .parse()
            .unwrap();
        let mut names = run.simulation.names.iter();
        let (id, _) = names.find(|(_, other)| **other == name).unwrap();
        for gnb in ["west", "east"] {
            let AnyNode::Gnb(gnb) = run.node(gnb) else {
                panic!("no gNB");
            };
            for (session, _) in gnb.data_sessions(*id) {
                assert!(sessions.contains(&(supi, session)), "{context}: {name}");
            }
        }
        let AnyNode::Udm(udm) = run.node("udm") else {
            panic!("no UDM");
        };
        for id in (1..=15).map(|id| PduSessionId::new(id).unwrap()) {
            if udm.serving_smf(supi, id).is_some() {
                assert!(
                    sessions.contains(&(supi, id)),
                    "{context}: {name} at the UDM"
                );
            }
        }
        // Its session works, if both sides have it.
        let has_session = sessions.iter().any(|(other, _)| *other == supi);
        if has_session && let Some((_, session)) = run.phone(&name).data_sessions().next() {
            assert_eq!(run.phone(&name).answered_pings(), 1, "{context}: {name}");
            // It has the same limits as one that is new.
            let (_, new) = run.phone("last").data_sessions().next().unwrap();
            assert_eq!(session.ambr, new.ambr, "{context}: {name}");
        }
    }
    sessions.len()
}

const STATEFUL: [&str; 3] = ["amf", "smf", "upf"];
/// With a connection between the gNBs, and through the AMF.
const XN: [&str; 2] = ["", ", xn: []"];

#[test]
fn a_restart_while_phones_move_and_send_leaves_nothing_behind() {
    for xn in XN {
        for (seed, function) in (1..=2).flat_map(|seed| STATEFUL.map(|name| (seed, name))) {
            let at = 20_000 + seed * 137;
            let fault = format!("  crash: {{at: {at}ms, who: {function}, do: restart}}\n");
            let left = stays_consistent(seed, xn, &fault);
            // All phones open their sessions again.
            assert_eq!(left, 11, "{function}");
        }
    }
}

#[test]
fn several_restarts_leave_nothing_behind() {
    for first in STATEFUL {
        for second in STATEFUL {
            // At the same instant, a moment later, and long after.
            for gap in [0, 1, 700, 9000] {
                let (at, then) = (20_000, 20_000 + gap);
                let faults = format!(
                    "  first: {{at: {at}ms, who: {first}, do: restart}}
  second: {{at: {then}ms, who: {second}, do: restart}}\n"
                );
                stays_consistent(1, "", &faults);
            }
        }
    }
}

/// Everything that the functions say to each other for some seconds arrives long after the
/// restart, in between what the new life says.
#[test]
fn late_messages_of_a_former_life_bring_nothing_back() {
    for (seed, function) in (1..=2).flat_map(|seed| STATEFUL.map(|name| (seed, name))) {
        for by in ["900ms", "3s", "8s"] {
            let faults = format!(
                "  crash: {{at: 6s, who: {function}, do: restart}}
  slow: {{at: 3s, for: 4s, who: {{interface: sbi}}, do: delay, by: {by}, chance: \"50%\"}}\n"
            );
            stays_consistent(seed, "", &faults);
        }
    }
}

/// The new SMF knows nothing of the sessions that the UPF creates for the former one.
#[test]
fn late_messages_to_the_upf_bring_no_session_back() {
    for (seed, by) in (1..=2).flat_map(|seed| ["900ms", "3s", "8s"].map(|by| (seed, by))) {
        let faults = format!(
            "  crash: {{at: 6s, who: smf, do: restart}}
  slow: {{at: 3s, for: 3s, who: {{interface: n4, to: upf}}, do: delay, by: {by}}}\n"
        );
        stays_consistent(seed, "", &faults);
    }
}

/// A step ended the session, but the phone sleeps and learns only later that it is gone, or it knows
/// that already and waits before it asks again.
#[test]
fn a_session_that_a_step_closed_stays_closed() {
    let restart = |name, at| format!("  crash: {{at: {at}s, who: {name}, do: restart}}\n");
    let all = |second| STATEFUL.map(|name| (restart(name, 50), "close_session", second));
    let mut cases = [all(52), all(100)].concat();
    // The phone has just learned it from its ping.
    cases.extend(all(63));
    for step in ["network_close_session", "network_deregister"] {
        cases.push((String::new(), step, 60));
        cases.push((restart("upf", 50), step, 63));
    }
    for (fault, step, second) in cases {
        let mut timeline = vec![(1000, "register"), (2000, "open_session")];
        if second == 63 {
            timeline.push((62_000, "ping"));
        }
        timeline.push((second * 1000, step));
        // Now it learns the rest.
        timeline.push((150_000, "ping"));
        let mut run = Run::new(&["one"], &in_order(steps("one", &timeline)), &fault, 300);
        run.until(300_000);
        let context = format!("{fault}{step} at {second} s");
        let left = run.phone("one").data_sessions().count();
        assert_eq!(left, 0, "{context}");
    }
}

/// The network refused to update the registration of a phone that waits to ask for its session. To
/// ask nevertheless would cost it its registration.
#[test]
fn a_phone_that_waits_for_its_slice_does_not_ask_for_a_session() {
    let yaml = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\", \"2\"], nssf: {}}
gnbs: {a: {id: 000001/24, tracking_area: \"000001\", inactivity_timer: 10s}}
phones: {one: {supi: imsi-999700000000001, gnb: a, requested_slices: [\"1\"]}}
timeline:
  join: {at: 1s, who: one, do: register}
  open: {at: 2s, who: one, do: open_session}
  crash: {at: 4s, who: upf, do: restart}
  learn: {at: 5s, who: one, do: ping}
  away: {at: 6s, for: 60s, who: nssf, do: withdraw_slice, slice: \"1\"}
capture: {interfaces: []}
stop: {at: 20min}
";
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut run = Run {
        simulation: Simulation::new(&scenario).unwrap(),
        phones: Vec::new(),
    };
    run.until(700_000);
    assert_eq!(run.phone("one").data_sessions().count(), 0);
    run.until(1_200_000);
    assert!(run.phone("one").is_registered());
    assert_eq!(run.phone("one").data_sessions().count(), 1);
}

/// A core that is too slow for all phones serves them as soon as it is fast enough again, and not
/// all at the same moment.
#[test]
fn phones_get_their_sessions_after_a_slow_core_recovered() {
    let phones = ["one", "two", "three", "four", "five"];
    let start = [(1000, "register"), (3000, "open_session")];
    let timeline = in_order(phones.iter().flat_map(|name| steps(name, &start)).collect());
    // The phones give up after 80 seconds.
    let slow = "  slow: {at: 2s, for: 150s, who: {interface: n4}, do: delay, by: 1min}\n";
    let mut run = Run::new(&phones, &timeline, slow, 500);
    let has_session = |run: &Run, name| run.phone(name).data_sessions().next().is_some();
    run.until(152_000);
    assert!(!phones.iter().any(|name| has_session(&run, name)));
    let mut opened = BTreeSet::new();
    for second in 153..=500_u64 {
        run.until(second * 1000);
        let with = phones.iter().filter(|name| has_session(&run, name)).count();
        opened.insert(with);
    }
    assert_eq!(
        run.all_agree("in the end"),
        phones.map(|name| run.supi(name))
    );
    assert!(opened.len() > 3, "{opened:?}");
}

/// The gNB learns from the UPF that it lost a session, so nobody waits until the SMF asks the UPF
/// whether it still works, which can take a minute.
#[test]
fn a_packet_is_enough_to_find_out_that_the_upf_restarted() {
    let phones = ["sends", "silent"];
    let timeline = in_order(
        [
            steps(
                "sends",
                &[
                    (1000, "register"),
                    (2000, "open_session"),
                    (10_000, "ping"),
                    (20_000, "open_session"),
                    (26_000, "ping"),
                ],
            ),
            steps("silent", &[(1100, "register"), (2100, "open_session")]),
        ]
        .concat(),
    );
    let fault = "  crash: {at: 5s, who: upf, do: restart}\n";
    let mut run = Run::new(&phones, &timeline, fault, 30);
    run.until(9000);
    assert_eq!(run.at_amf().len(), 2);
    run.until(12_000);
    assert_eq!(run.all_agree("after the packet"), []);
    run.until(30_000);
    assert_eq!(run.pings()["sends"], 1);
    // It has opened its session again too.
    assert_eq!(
        run.all_agree("in the end"),
        phones.map(|name| run.supi(name))
    );
}

/// What a former SMF had for a phone comes when the phone has a new session with the same number.
#[test]
fn late_messages_for_a_phone_do_not_touch_its_new_session() {
    let slow = |at, rest| {
        let who = "{interface: sbi, from: smf, to: amf}";
        format!("  slow: {{at: {at}ms, for: 200ms, who: {who}, do: delay, by: 4s{rest}}}\n")
    };
    let again = |after: u32| {
        let actions = ["register", "open_session", "ping"];
        let (at, last) = ([after + 1000, after + 2000, after + 2500], (10_000, "ping"));
        at.into_iter().zip(actions).chain([last])
    };
    // A release, and the setup of the session. The answer that creates it is in time.
    for (faults, crash, closes) in [
        (slow(2900, ""), 4000, Some((3000, "network_close_session"))),
        (slow(1900, ", skip: 1, count: 1"), 3000, None),
    ] {
        let first = [(1000, "register"), (2000, "open_session")];
        let actions: Vec<_> = first
            .into_iter()
            .chain(closes)
            .chain(again(crash))
            .collect();
        let timeline = in_order(steps("phone", &actions));
        let faults = format!("{faults}  crash: {{at: {crash}ms, who: smf, do: restart}}\n");
        let mut run = Run::new(&["phone"], &timeline, &faults, 30);
        run.until(30_000);
        assert_eq!(run.pings()["phone"], 2, "{faults}");
        assert_eq!(run.all_agree(&faults), [run.supi("phone")]);
    }
}

/// An answer of the former UPF names a session that it lost. The SMF has that one deleted, which must
/// not be the new session of the phone, however soon the UPF restarted after its start.
#[test]
fn a_late_answer_of_a_upf_does_not_end_a_new_session() {
    let first = [(100, "register"), (200, "open_session")];
    let again = [(10_000, "open_session"), (13_000, "ping"), (20_000, "ping")];
    let timeline = in_order(steps("phone", &[&first[..], &again].concat()));
    let faults = "  slow: {at: 190ms, for: 20ms, who: {interface: n4, from: upf, to: smf}, do: delay, by: 15s}
  crash: {at: 500ms, who: upf, do: restart}\n";
    let mut run = Run::new(&["phone"], &timeline, faults, 30);
    run.until(30_000);
    assert_eq!(run.pings()["phone"], 2);
    assert_eq!(run.all_agree(faults), [run.supi("phone")]);
}

/// Faults between these functions, one after the other.
fn on_sbi(from: &str, to: &str, at: u32, what: &str) -> String {
    let who = format!("{{interface: sbi, from: {from}, to: {to}}}");
    format!("  late: {{at: {at}ms, for: 1ms, who: {who}, count: 1, {what}}}\n")
}

/// The phone asks again, and the request that it does not wait for any more comes after that.
#[test]
fn a_late_request_does_not_end_the_session_that_the_next_one_opened() {
    let phone = [(1000, "register"), (2000, "open_session"), (30_000, "ping")];
    let timeline = in_order(steps("p1", &phone));
    for by in [15, 17, 20, 40] {
        let fault = on_sbi("amf", "smf", 2000, &format!("do: delay, by: {by}s"));
        let mut run = Run::new(&["p1"], &timeline, &fault, 60);
        run.until(60_000);
        assert_eq!(run.pings()["p1"], 1, "{by}");
        assert_eq!(run.all_agree(&format!("{by}")).len(), 1);
    }
}

/// Each message about a session comes twice, at once or later, while a phone opens it, uses it, and
/// closes it. In between, the phone sleeps and is called.
#[test]
fn copies_do_no_harm() {
    let phone = [
        (1000, "register"),
        (2000, "open_session"),
        (3000, "ping"),
        (40_000, "ping"),
        (50_000, "close_session"),
        (51_000, "open_session"),
        (52_000, "ping"),
        (53_000, "deregister"),
        (54_000, "register"),
        (55_000, "open_session"),
        (56_000, "ping"),
    ];
    let timeline = in_order(steps("p1", &phone));
    for by in ["0ms", "1ms", "500ms", "1500ms", "4s", "17s", "70s"] {
        for interface in ["sbi", "sbi, from: smf", "sbi, to: smf"] {
            let fault = format!(
                "  copy: {{at: 0s, for: 160s, who: {{interface: {interface}}}, do: duplicate, by: {by}}}\n"
            );
            let mut run = Run::new(&["p1"], &timeline, &fault, 160);
            run.until(160_000);
            let context = format!("{interface}, {by}");
            assert_eq!(run.pings()["p1"], 4, "{context}");
            assert_eq!(run.all_agree(&context).len(), 1, "{context}");
        }
    }
}

/// Messages between functions are slow at random while phones open sessions, move, sleep and come
/// back, so that later ones overtake them everywhere.
#[test]
fn slow_messages_undo_nothing() {
    for (seed, xn, who, by) in [
        (2, XN[0], ", from: smf, to: amf", "17s"),
        (10, XN[0], ", from: smf, to: amf", "17s"),
        (4, XN[0], "", "17s"),
        (7, XN[0], "", "17s"),
        (5, XN[0], "", "4s"),
        (4, XN[1], "", "4s"),
        (12, XN[1], "", "4s"),
    ] {
        let who = format!("{{interface: sbi{who}}}");
        let fault = format!(
            "  slow: {{at: 5s, for: 60s, who: {who}, do: delay, by: {by}, chance: \"20%\"}}\n"
        );
        stays_consistent(seed, xn, &fault);
    }
}

/// The same while the limits of the sessions change.
#[test]
fn slow_messages_leave_no_old_limits() {
    let change =
        "who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 2Mbps, downlink: 7Mbps}";
    for (seed, xn, by) in [
        (2, XN[0], "4s"),
        (6, XN[1], "4s"),
        (8, XN[1], "17s"),
        (16, XN[1], "4s"),
    ] {
        let who = "{interface: sbi, from: amf, to: smf}";
        let steps = format!(
            "  slow: {{at: 5s, for: 60s, who: {who}, do: delay, by: {by}, chance: \"20%\"}}
  first: {{at: 9s, for: 11s, {change}}}
  second: {{at: 31s, for: 9s, {change}}}
"
        );
        stays_consistent(seed, xn, &steps);
    }
}

/// The first change of a policy arrives when the SMF has gone back to what was before.
#[test]
fn a_late_change_of_a_policy_does_not_bring_old_limits_back() {
    // The ping keeps it connected, or it would get the limits when it comes back.
    let phone = [(1000, "register"), (2000, "open_session"), (15_000, "ping")];
    let change = "do: change_policy, slice: \"1\", session_rate: {uplink: 1Mbps, downlink: 5Mbps}";
    let timeline = format!(
        "{}  slower: {{at: 6s, for: 6s, who: pcf, {change}}}\n",
        in_order(steps("p1", &phone))
    );
    let fault = on_sbi("smf", "amf", 6000, "do: delay, by: 17s");
    let mut run = Run::new(&["p1"], &timeline, &fault, 30);
    let limits = |run: &Run| run.phone("p1").data_sessions().next().unwrap().1.ambr;
    run.until(5000);
    let before = limits(&run);
    run.until(30_000);
    assert_eq!(limits(&run), before);
    run.all_agree("in the end");
}

/// The AMF gives up after a second, and the phone comes back over the new gNB. Then the request
/// arrives that would have packets go to the tunnel from before.
#[test]
fn a_late_path_switch_does_not_cut_a_phone_off() {
    let yaml = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"]}
radio: {environment: urban_macro, measure_every: 100ms}
gnbs:
  west: {id: 000001/24, tracking_area: \"000001\", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: \"000001\", position: {x: 600, y: 0}}
phones: {}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 500ms
    traffic: {data: {every: 200ms, uplink: {packets: 1, octets: 100}, downlink: {packets: 1, octets: 100}, \
                on_failure: {like: patient, answer_within: 1h}}}
    points: [{x: 0, y: 30}, {x: 600, y: 30}]
    mobility: {model: path, speed: 36km/h}
timeline:
  go: {at: 1s, who: bus, do: register}
";
    let end = "capture: {interfaces: []}\nstop: {at: 80s}\n";
    for by in ["900ms", "1100ms", "1500ms", "4s"] {
        let fault = on_sbi("amf", "smf", 31_700, &format!("do: delay, by: {by}"));
        let scenario = Scenario::parse(&format!("{yaml}{fault}{end}")).unwrap();
        let mut run = Run {
            simulation: Simulation::new(&scenario).unwrap(),
            phones: Vec::new(),
        };
        run.until(40_000);
        let received = |run: &Run| run.phone("bus-1").traffic().received.packets;
        let before = received(&run);
        run.until(60_000);
        assert_eq!(received(&run) - before, 100, "{by}");
    }
}

/// The AMF hears that packets wait for a phone when it is back already and has its tunnel. The phone
/// goes on to send, so nothing repairs its tunnel by itself.
#[test]
fn a_late_call_does_not_cut_a_phone_off() {
    let mut phone = vec![(1000, "register"), (2000, "open_session"), (3000, "ping")];
    phone.push((30_100, "ping"));
    phone.extend((32..62).step_by(2).map(|at| (at * 1000, "ping")));
    let timeline = in_order(steps("p1", &phone));
    for by in ["150ms", "200ms", "1s", "5s"] {
        // The answer to the first ping comes while the phone sleeps.
        let faults = format!(
            "  slow: {{at: 2500ms, for: 1s, who: {{interface: n6, to: upf}}, do: delay, by: 27s}}
  late: {{at: 29900ms, for: 200ms, who: {{interface: sbi, from: smf, to: amf}}, count: 1, do: delay, by: {by}}}
"
        );
        let mut run = Run::new(&["p1"], &timeline, &faults, 70);
        run.until(70_000);
        // The first one took too long, and the call can cost the next one.
        assert!(run.pings()["p1"] >= 15, "{by}: {:?}", run.pings());
        assert_eq!(run.all_agree(by).len(), 1, "{by}");
    }
}

/// Counts how often the SMF changed a session.
#[derive(Default)]
struct Changes(usize);

impl Observer<AnyNode> for Changes {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let changed = matches!(
            event.kind,
            EventKind::Reported(Event::Smf(rusty_core_smf::Event::DataSessionChanged { .. }))
        );
        self.0 += usize::from(changed);
    }
}

/// The old gNB refused a change because the phone was leaving, and the SMF hears of it when it has
/// begun the change again at the new one.
#[test]
fn a_late_refusal_does_not_stop_the_next_change() {
    let yaml = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"], pcf: {}}
radio: {environment: urban_macro, measure_every: 100ms}
gnbs:
  west: {id: 000001/24, tracking_area: \"000001\", position: {x: 0, y: 0}}
  east: {id: 000002/24, tracking_area: \"000001\", position: {x: 600, y: 0}}
phones: {}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 500ms
    traffic: {data: {every: 200ms, uplink: {packets: 1, octets: 100}, downlink: {packets: 1, octets: 100}}}
    points: [{x: 0, y: 30}, {x: 600, y: 30}]
    mobility: {model: path, speed: 36km/h}
timeline:
  go: {at: 1s, who: bus, do: register}
  slower: {at: 31700ms, who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 1Mbps, downlink: 5Mbps}}
  sbi: {at: 20s, for: 40s, who: {interface: sbi}, do: delay, by: 10ms}
  amf: {at: 20s, for: 40s, who: {interface: n2, from: amf}, do: delay, by: 10ms}
  west-n2: {at: 20s, for: 40s, who: {interface: n2, from: west}, do: delay, by: 10ms}
  east-n2: {at: 20s, for: 40s, who: {interface: n2, from: east}, do: delay, by: 50ms}
  xn: {at: 20s, for: 40s, who: {interface: xn}, do: delay, by: 10ms}
";
    let end = "capture: {interfaces: []}\nstop: {at: 80s}\n";
    for by in ["50ms", "70ms", "90ms"] {
        let late = format!(
            "  late: {{at: 31735ms, for: 10ms, who: {{interface: sbi, from: amf, to: smf}}, count: 1, do: delay, by: {by}}}\n"
        );
        let scenario = Scenario::parse(&format!("{yaml}{late}{end}")).unwrap();
        let mut simulation = Simulation::new(&scenario).unwrap();
        let mut changes = Changes::default();
        let end = Time::ZERO.after(Duration::from_secs(80));
        simulation.sim.run_until(end, &mut changes);
        assert_eq!(changes.0, 1, "{by}");
    }
}

/// A phone that sleeps after this many seconds without traffic.
fn sleepy(seconds: u32, timeline: &str) -> Run {
    let yaml = format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], pcf: {{}}}}
gnbs:
  gnb: {{id: 000001/24, tracking_area: \"000001\", inactivity_timer: {seconds}s}}
phones:
  p1: {{supi: imsi-999700000000001, gnb: gnb}}
timeline:
  register: {{at: 1s, who: p1, do: register}}
  open: {{at: 2s, who: p1, do: open_session}}
{timeline}
capture: {{interfaces: []}}
stop: {{at: 60s}}
"
    );
    Run {
        simulation: Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap(),
        phones: vec!["p1".to_owned()],
    }
}

/// The first change reaches the phone when the SMF has given it up and wants the old limits back. That
/// one is late too, and finds the phone asleep.
#[test]
fn a_late_change_is_not_taken_for_the_next_one() {
    let timeline = "
  slower: {at: 4s, for: 2s, who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 1Mbps, downlink: 5Mbps}}
  first: {at: 4s, for: 1ms, who: {interface: sbi, from: smf, to: amf}, count: 1, do: delay, by: 6s}
  back: {at: 9s, who: p1, do: ping}
  second: {at: 9s, for: 1ms, who: {interface: sbi, from: smf, to: amf}, skip: 2, count: 1, do: delay, by: 6s}
  again: {at: 30s, who: p1, do: ping}";
    let mut run = sleepy(3, timeline);
    let limits = |run: &Run| run.phone("p1").data_sessions().next().unwrap().1.ambr;
    run.until(3000);
    let before = limits(&run);
    // The phone follows the late one, and then nobody has told it anything else yet.
    run.until(14_000);
    assert_ne!(limits(&run), before);
    run.until(60_000);
    assert_eq!(limits(&run), before);
}

/// The phone asks for its session again in the moment in which the late answer about the first one
/// arrives, so the SMF asks the PCF twice at the same time. The first question is late.
#[test]
fn a_late_question_does_not_take_the_policy_away() {
    let timeline = "
  first: {at: 2s, for: 1ms, who: {interface: sbi, from: udm, to: smf}, count: 1, do: delay, by: 2s}
  second: {at: 4s, for: 1ms, who: {interface: sbi, from: smf, to: pcf}, count: 1, do: delay, by: 3s}
  ping: {at: 10s, who: p1, do: ping}";
    let mut run = sleepy(2, timeline);
    run.until(60_000);
    assert_eq!(run.all_agree("in the end").len(), 1);
}

/// The UPF has forgotten its answer when the first request arrives, and makes a second session with the
/// address of the phone.
#[test]
fn a_very_late_request_to_the_upf_does_not_cut_a_phone_off() {
    let mut phone = vec![(1000, "register"), (2000, "open_session")];
    phone.extend((1..=10).map(|round| (round * 10_000 - 5000, "ping")));
    let timeline = in_order(steps("p1", &phone));
    for what in ["do: delay, by: 30s", "do: duplicate, by: 26s"] {
        let who = "{interface: n4, from: smf}";
        let fault = format!("  late: {{at: 2s, for: 1ms, who: {who}, count: 1, {what}}}\n");
        let mut run = Run::new(&["p1"], &timeline, &fault, 120);
        run.until(120_000);
        assert_eq!(run.pings()["p1"], 10, "{what}");
        assert_eq!(run.all_agree(what).len(), 1);
    }
}

/// Whenever the AUSF restarts, also while the phone answers a challenge that it then does not know.
#[test]
fn a_phone_registers_although_the_ausf_restarts() {
    let timeline = in_order(steps("p1", &[(1000, "register")]));
    let slow = "  slow: {at: 0s, who: {interface: sbi}, do: delay, by: 10ms, fault: false}\n";
    for at in (1000..1200).step_by(10) {
        let crash = format!("{slow}  crash: {{at: {at}ms, who: ausf, do: restart}}\n");
        for method in [Authentication::FiveGAka, Authentication::EapAkaPrime] {
            for subscription in [Subscription::Valid, Subscription::WrongKey] {
                let mut scenario = scenario(&["p1"], &timeline, &crash, 20);
                for phone in scenario.phones.values_mut() {
                    phone.authentication = method;
                    phone.subscription = subscription;
                }
                let mut run = Run {
                    simulation: Simulation::new(&scenario).unwrap(),
                    phones: vec!["p1".to_owned()],
                };
                run.until(5000);
                let is_genuine = subscription == Subscription::Valid;
                let context = format!("{at} ms, {method:?}, {subscription:?}");
                assert_eq!(run.phone("p1").is_registered(), is_genuine, "{context}");
            }
        }
    }
}

/// The AMF repeats a challenge after 6 seconds, so a slow phone answers it twice. The second answer comes when
/// there is another challenge already, because the AUSF or the UDM forgot what it knew.
#[test]
fn a_late_answer_to_an_old_challenge_does_not_keep_a_phone_away() {
    let first = [(1000, "register")];
    let again = [
        (1000, "register"),
        (3000, "deregister"),
        (10_000, "register"),
    ];
    // The requests that pass first are the ones to register and, for a phone that the AMF does not know, for
    // its identity.
    for (phone, crash, slow_from, skip) in [
        (
            &first[..],
            "  crash: {at: 5s, who: ausf, do: restart}\n",
            1000,
            1,
        ),
        (
            &again[..],
            "  udm: {at: 5s, who: udm, do: restart}\n  amf: {at: 5s, who: amf, do: restart}\n",
            10_000,
            2,
        ),
    ] {
        for by in [6000, 6500, 8000] {
            let who = "{interface: radio, from: p1}";
            let slow = format!(
                "  slow: {{at: {slow_from}ms, for: 10s, who: {who}, do: delay, by: {by}ms, skip: {skip}}}\n"
            );
            let mut run = Run::new(
                &["p1"],
                &in_order(steps("p1", phone)),
                &format!("{crash}{slow}"),
                60,
            );
            run.until(50_000);
            assert!(run.phone("p1").is_registered(), "{crash}{by}");
        }
    }
}

/// The answer to a ping is on its way to a phone whose session ended with the SMF.
#[test]
fn a_phone_does_not_get_the_address_from_before_a_restart_of_the_smf() {
    let mut phones = steps(
        "p1",
        &[(1000, "register"), (2000, "open_session"), (5000, "ping")],
    );
    phones.extend(steps("p2", &[(1000, "register"), (5100, "open_session")]));
    let slow = "  slow: {at: 0s, who: {interface: n6, from: internet}, do: delay, by: 500ms}\n";
    let crash = "  crash: {at: 5010ms, who: smf, do: restart}\n";
    let mut run = Run::new(
        &["p1", "p2"],
        &in_order(phones),
        &format!("{slow}{crash}"),
        10,
    );
    run.until(5000);
    let old: Vec<_> = run
        .at_smf()
        .into_iter()
        .map(|(.., address)| address)
        .collect();
    assert_eq!(old.len(), 1);
    run.until(10_000);
    let new = run.at_smf();
    let [(supi, _, address)] = new[..] else {
        panic!("{new:?}");
    };
    assert_eq!(supi, run.supi("p2"));
    assert_ne!(address, old[0]);
}

/// The registration at the UDM arrives when what it was for is over.
#[test]
fn a_late_registration_at_the_udm_leaves_nothing_there() {
    let closes = [
        (1000, "register"),
        (2000, "open_session"),
        (4000, "close_session"),
    ];
    let leaves = [(1000, "register"), (1200, "switch_off")];
    let late = |from: &str, at: u32, skip: &str| {
        on_sbi(from, "udm", at, &format!("{skip}do: delay, by: 8s"))
    };
    for (phone, fault) in [
        (&closes[..], late("smf", 2000, "skip: 1, ")),
        (&leaves[..], late("amf", 1000, "")),
    ] {
        let mut run = Run::new(&["p1"], &in_order(steps("p1", phone)), &fault, 30);
        run.until(30_000);
        assert_eq!(run.all_agree(&fault), []);
        let AnyNode::Udm(udm) = run.node("udm") else {
            panic!("no UDM");
        };
        let is_registered = run.phone("p1").is_registered();
        let is_served = udm.serving_amf(run.supi("p1")).is_some();
        assert_eq!(is_served, is_registered, "{fault}");
    }
}

const LOST_SBI: [(&str, &str); 2] = [("amf", "smf"), ("smf", "amf")];

/// Any single message between the AMF and the SMF is lost while a phone opens a session, sleeps, is
/// called, closes the session, leaves without a word and comes back.
#[test]
fn a_lost_message_between_amf_and_smf_leaves_nothing_behind() {
    let phone = [
        (1000, "register"),
        (2000, "open_session"),
        (30_000, "ping"),
        (70_000, "ping"),
        (80_000, "close_session"),
        (120_000, "open_session"),
        (130_000, "switch_off"),
        (170_000, "register"),
        (171_000, "open_session, session: 2"),
        (200_000, "ping, session: 2"),
    ];
    let timeline = in_order(steps("p1", &phone));
    for (from, to) in LOST_SBI {
        for number in 0..16 {
            let skip = match number {
                0 => String::new(),
                _ => format!("skip: {number}, "),
            };
            let who = format!("{{interface: sbi, from: {from}, to: {to}}}");
            let fault =
                format!("  lost: {{at: 0s, for: 240s, who: {who}, {skip}count: 1, do: drop}}\n");
            let mut run = Run::new(&["p1"], &timeline, &fault, 240);
            run.until(240_000);
            assert_eq!(run.pings()["p1"], 3, "{fault}");
            assert_eq!(run.all_agree(&fault).len(), 1, "{fault}");
        }
    }
}

/// Messages between the AMF and the SMF are lost at random, or all of them for a while, when phones
/// open sessions, move, sleep and come back.
#[test]
fn lost_messages_between_amf_and_smf_leave_nothing_behind() {
    for seed in 1..=2 {
        for xn in XN {
            for (from, to) in LOST_SBI {
                for what in [
                    "for: 60s, chance: \"20%\"",
                    "for: 15s, chance: \"100%\"",
                    "for: 45s, chance: \"100%\"",
                ] {
                    let who = format!("{{interface: sbi, from: {from}, to: {to}}}");
                    let fault = format!("  lost: {{at: 9s, {what}, who: {who}, do: drop}}\n");
                    stays_consistent(seed, xn, &fault);
                }
            }
        }
    }
}

/// One message is lost while a phone with two data sessions moves back and forth, over Xn or through
/// the AMF. If a session does not move with it, the phone can still use it.
#[test]
fn a_lost_message_during_a_handover_does_not_cut_a_session_off() {
    for (xn, moments) in [
        (
            XN[1],
            [
                "HandoverRequired",
                "HandoverRequestAcknowledge",
                "HandoverNotify",
            ]
            .as_slice(),
        ),
        (XN[0], ["PathSwitchRequest"].as_slice()),
    ] {
        for moment in moments {
            for (from, to) in LOST_SBI {
                for skip in ["", "skip: 1, "] {
                    let fault = format!(
                        "when: {{kind: sent, interface: n2, name: {moment}}}, for: 500ms, who: {{interface: sbi, from: {from}, to: {to}}}, {skip}count: 1, do: drop"
                    );
                    let yaml = format!(
                        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
radio: {{environment: urban_macro, measure_every: 100ms}}
gnbs:
  west: {{id: 000001/24, tracking_area: \"000001\", position: {{x: 0, y: 0}}{xn}}}
  east: {{id: 000002/24, tracking_area: \"000001\", position: {{x: 600, y: 0}}{xn}}}
phones: {{}}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 500ms
    mobility: {{model: path, speed: 36km/h}}
    points: [{{x: 0, y: 30}}, {{x: 600, y: 30}}]
timeline:
  arrive: {{at: 1s, who: bus, do: register}}
  second: {{at: 5s, who: bus, do: open_session, session: 2}}
  lost: {{{fault}}}
  ping-1: {{at: 40s, who: bus, do: ping, session: 1}}
  ping-2: {{at: 40s, who: bus, do: ping, session: 2}}
capture: {{interfaces: []}}
stop: {{at: 50s}}
"
                    );
                    let scenario = Scenario::parse(&yaml).unwrap();
                    let mut run = Run {
                        simulation: Simulation::new(&scenario).unwrap(),
                        phones: vec!["bus-1".to_owned()],
                    };
                    run.until(50_000);
                    assert_eq!(run.pings()["bus-1"], 2, "{fault}");
                }
            }
        }
    }
}

/// The SMF says that a session ended, and the message is lost. Other messages are late or come twice.
#[test]
fn a_lost_end_of_a_session_is_repeated() {
    let lost = "do: drop, chance: \"30%\"";
    for (seed, xn, other) in [
        (19, XN[0], "do: delay, by: 3s, chance: \"20%\""),
        (23, XN[0], "do: delay, by: 3s, chance: \"20%\""),
        (28, XN[0], "do: duplicate, by: 5s, chance: \"50%\""),
    ] {
        let faults = format!(
            "  a: {{at: 5s, for: 60s, who: {{interface: sbi, from: smf}}, {lost}}}
  b: {{at: 5s, for: 60s, who: {{interface: sbi, from: amf, to: smf}}, {other}}}
"
        );
        stays_consistent(seed, xn, &faults);
    }
}

/// The PCF knows a session, but the SMF gives it up before it hears of that.
#[test]
fn a_policy_does_not_outlast_its_session() {
    let lost = |name: &str, from: &str| {
        let who = format!("{{interface: sbi, from: {from}, to: smf}}");
        format!("  {name}: {{at: 5s, for: 60s, who: {who}, do: drop, chance: \"30%\"}}\n")
    };
    for (seed, xn, others) in [(1, XN[0], ["pcf", "udm"]), (2, XN[1], ["amf", "pcf"])] {
        let faults = [lost("a", others[0]), lost("b", others[1])].concat();
        stays_consistent(seed, xn, &faults);
    }
}

/// The new gNB has the phone, and the SMF does not get to know at first. Until then, packets go to
/// the old gNB, which does not know the phone any more.
#[test]
fn a_lost_end_of_a_handover_is_repeated() {
    let yaml = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"]}
radio: {environment: urban_macro, measure_every: 100ms}
gnbs:
  west: {id: 000001/24, tracking_area: \"000001\", position: {x: 0, y: 0}, xn: []}
  east: {id: 000002/24, tracking_area: \"000001\", position: {x: 600, y: 0}, xn: []}
phones: {}
groups:
  bus:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [west, east]
    open_session_after: 500ms
    mobility: {model: path, speed: 36km/h}
    points: [{x: 0, y: 30}, {x: 600, y: 30}]
timeline:
  arrive: {at: 1s, who: bus, do: register}
  ping: {at: 45s, who: bus, do: ping}
  lost: {at: 20s, for: 30s, who: {interface: sbi, from: amf, to: smf}, skip: 2, count: 1, do: drop}
capture: {interfaces: []}
stop: {at: 60s}
";
    let scenario = Scenario::parse(yaml).unwrap();
    let mut run = Run {
        simulation: Simulation::new(&scenario).unwrap(),
        phones: Vec::new(),
    };
    run.until(60_000);
    let mut names = run.simulation.names.iter();
    let (id, _) = names.find(|(_, name)| *name == "bus-1").unwrap();
    let AnyNode::Gnb(east) = run.node("east") else {
        panic!("no gNB");
    };
    assert_eq!(east.data_sessions(*id).count(), 1);
    assert_eq!(run.phone("bus-1").answered_pings(), 1);
}

/// Whom the gNBs let go, and which phones got a packet that is not for them.
#[derive(Default)]
struct Mistakes(Vec<Event>);

impl Observer<AnyNode> for Mistakes {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(
            reported @ (Event::Gnb(gnb::Event::PhoneReleased { .. })
            | Event::Phone(rusty_core_ue::Event::PacketDropped { .. })),
        ) = event.kind
        {
            self.0.push(reported.clone());
        }
    }
}

/// The gNB gives its numbers in a new order, and what was under way when it crashed fits nobody
/// (issue #966).
#[test]
fn late_messages_for_a_phone_do_not_reach_another_one() {
    let slow = |interface, at, length| {
        let who = format!("{{interface: {interface}, to: gnb-1}}");
        let at = format!("at: {at}ms, for: {length}ms");
        format!("  slow: {{{at}, who: {who}, do: delay, by: 500ms}}\n")
    };
    let register = (1000, "register");
    let other = [(2000, "register"), (5100, "open_session"), (7000, "ping")];
    for (fault, mine) in [
        // The answer to a ping, over N3.
        (
            slow("n3", 5000, 9),
            [register, (3000, "open_session"), (5000, "ping")],
        ),
        // The end of a session, over N2.
        (
            slow("n2", 5000, 1),
            [
                register,
                (3000, "open_session"),
                (5000, "network_close_session"),
            ],
        ),
    ] {
        let timeline = in_order([steps("mine", &mine), steps("other", &other)].concat());
        let crash = "  crash: {at: 5010ms, who: gnb-1, do: restart}\n";
        let mut run = Run::new(&["mine", "other"], &timeline, &(fault + crash), 10);
        let mut mistakes = Mistakes::default();
        let end = Time::ZERO.after(Duration::from_secs(10));
        run.simulation.sim.run_until(end, &mut mistakes);
        assert_eq!(mistakes.0, []);
        assert_eq!(run.pings()["other"], 1);
    }
}
