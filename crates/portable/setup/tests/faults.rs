//! Faults of a scenario strike what they say, never crash the core, and leave nothing behind
//! that keeps phones from being served once they are over.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{fmt::Write, time::Duration};

use rusty_core_amf as amf;
use rusty_core_codec::traffic::TunnelDatagram;
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Between, Event, Message, Simulation, Timer};
use rusty_core_sim::{Hook, Interference, Sending, Sim, Tampering};
use rusty_core_types::collections::{BTreeMap, BTreeSet};

const NODES: [&str; 6] = ["amf", "ausf", "udm", "smf", "upf", "gnb-1"];
const INTERFACES: [&str; 6] = ["radio", "n2", "n3", "n4", "n6", "sbi"];
const EFFECTS: [&str; 5] = [
    "drop",
    "delay, by: 700ms",
    "change",
    "duplicate",
    "duplicate, by: 700ms",
];
const PHONES: u32 = 4;
/// When no fault strikes any more.
const CALM: u64 = 20;

/// Phones come, open sessions, ping and leave from 1 s to 9 s. Long after the last fault, they
/// come back, open a session and ping again.
fn scenario(seed: u64, faults: &str) -> Scenario {
    let mut phones = String::new();
    let mut steps = BTreeMap::new();
    for phone in 1..=PHONES {
        let gnb = phone % 2 + 1;
        writeln!(
            phones,
            "  phone-{phone}: {{supi: imsi-99970000000000{phone}, gnb: gnb-{gnb}}}"
        )
        .unwrap();
        for (at, action) in [
            (1000, "register"),
            (3000, "open_session"),
            (4000, "ping"),
            (6000, "close_session"),
            (7000, "open_session"),
            (8000, "deregister"),
            (9000, "register"),
            (200_000, "register"),
            // If the SMF does not know yet that the UPF gave it up, it learns that now, and
            // sets up a new association after five seconds.
            (202_000, "open_session"),
            (204_000, "close_session"),
            (215_000, "open_session"),
            (220_000, "ping"),
        ] {
            let at = at + phone * 10;
            let step =
                format!("  s-{phone}-{at}: {{at: {at}ms, who: phone-{phone}, do: {action}}}\n");
            steps.insert((at, phone), step);
        }
    }
    let steps: String = steps.into_values().collect();
    let yaml = format!(
        "format: 2
seed: {seed}
network: {{plmn: 999-70, slices: [\"1\"]}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\"}}
  gnb-2: {{id: 000002/24, tracking_area: \"000001\"}}
phones:
{phones}
timeline:
{steps}
{faults}
capture: {{interfaces: []}}
stop: {{at: 240s}}
"
    );
    Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?} in\n{yaml}"))
}

/// What a fault did, and to a message between which nodes.
#[derive(Clone, Debug, PartialEq)]
struct Struck {
    fault: u32,
    time: Time,
    effect: &'static str,
    ends: Option<[NodeId; 2]>,
}

#[derive(Default)]
struct Log {
    /// The ends of each message that was sent.
    sent: BTreeMap<EventId, [NodeId; 2]>,
    struck: Vec<Struck>,
    /// All that observers can store of N2 messages that a fault changed.
    changed: Vec<Vec<u8>>,
    /// The keys in N2 messages, which are what `without_keys` removes.
    keys: BTreeSet<Vec<u8>>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match &event.kind {
            EventKind::Sent { to, message } => {
                self.sent.insert(event.id, [event.node, *to]);
                if let (Message::N2(with), Message::N2(without)) =
                    (message.with_keys(), message.without_keys())
                    && *with != without
                {
                    let octets = with.iter().zip(without);
                    let key = octets.filter(|(with, without)| *with != without);
                    self.keys.insert(key.map(|(octet, _)| *octet).collect());
                }
            }
            EventKind::Fault { fault, effect } => {
                let ends = event.cause.and_then(|cause| self.sent.get(&cause)).copied();
                if let Some(ends) = ends {
                    // For a later fault in the same message.
                    self.sent.insert(event.id, ends);
                }
                let effect = match effect {
                    FaultEffect::Dropped => "drop",
                    FaultEffect::Delayed { .. } => "delay",
                    FaultEffect::Changed(message) => {
                        if let Message::N2(octets) = message.without_keys() {
                            self.changed.push(octets);
                        }
                        "change"
                    }
                    FaultEffect::Duplicated { .. } => "duplicate",
                    FaultEffect::Restarted => "restart",
                    FaultEffect::Failed => "fail",
                    FaultEffect::SwitchedOff => "switch off",
                    FaultEffect::Started => "start",
                    FaultEffect::Weakened { .. } => "weaken",
                    FaultEffect::Disconnected { .. } => "disconnect",
                    // Part of that.
                    FaultEffect::LostUnderWay { .. } => return,
                };
                let (fault, time) = (*fault, event.time);
                self.struck.push(Struck {
                    fault,
                    time,
                    effect,
                    ends,
                });
            }
            _ => {}
        }
    }
}

fn run(scenario: &Scenario) -> (Simulation, Log) {
    let mut simulation = Simulation::new(scenario).unwrap();
    let mut log = Log::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    (simulation, log)
}

/// What is not as it should be at the end.
fn wrong(simulation: &Simulation) -> Vec<String> {
    let mut wrong = Vec::new();
    for (id, node) in simulation.sim.nodes() {
        let name = &simulation.names[&id];
        match node {
            AnyNode::Gnb(gnb) if !gnb.is_ready() => wrong.push(format!("{name} is down")),
            AnyNode::Phone(phone) if !phone.is_registered() => wrong.push(format!("{name} is out")),
            AnyNode::Phone(phone) if phone.data_sessions().count() != 1 => {
                wrong.push(format!("{name} has no session"));
            }
            AnyNode::Phone(phone) if phone.answered_pings() == 0 => {
                wrong.push(format!("{name} got no answer"));
            }
            _ => {}
        }
    }
    wrong
}

/// Runs it and expects that nothing is left of the faults at the end.
fn recovers(seed: u64, faults: &str) -> Log {
    let (simulation, log) = run(&scenario(seed, faults));
    assert_eq!(wrong(&simulation), [""; 0], "seed {seed}:\n{faults}");
    log
}

/// Strikes messages of one interface with every effect, a few of them, many, and all.
fn strikes(interface: &str) {
    for seed in 0..3 {
        for effect in EFFECTS {
            if (interface, effect) == ("sbi", "change") {
                // There is nothing to change in these messages.
                continue;
            }
            for chance in ["10%", "40%", "100%"] {
                // Not during the setup of the gNBs, in which a changed message can give them
                // another identity for good.
                let fault = format!(
                    "  fault: {{at: 500ms, for: {CALM}s, do: {effect}, who: {{interface: {interface}}}, \
                     chance: \"{chance}\"}}\n"
                );
                let log = recovers(seed, &fault);
                if chance == "100%" {
                    assert_ne!(log.struck, [], "{fault}");
                }
            }
        }
    }
}

#[test]
fn faults_on_the_radio_pass() {
    strikes("radio");
}

#[test]
fn faults_on_n2_pass() {
    strikes("n2");
}

#[test]
fn faults_on_n3_pass() {
    strikes("n3");
}

#[test]
fn faults_on_n4_pass() {
    strikes("n4");
}

#[test]
fn faults_on_n6_pass() {
    strikes("n6");
}

#[test]
fn faults_on_the_sbi_pass() {
    strikes("sbi");
}

/// When one phone is registered from then on, despite faults, and whether one struck. There is
/// an NSSF, so that the AMF asks all that it can.
fn registered_despite(method: &str, faults: &str) -> (Option<Time>, bool) {
    let yaml = format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"], nssf: {{}}}}
gnbs:
  gnb-1: {{id: 000001/24, tracking_area: \"000001\"}}
phones:
  phone-1: {{supi: imsi-999700000000001, gnb: gnb-1, authentication: {method}}}
timeline:
  start: {{at: 1s, who: phone-1, do: register}}
{faults}
capture: {{interfaces: []}}
stop: {{at: 100s}}
"
    );
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).unwrap();
    let phone = id(&simulation, "phone-1");
    let mut log = Log::default();
    let mut registered = None;
    for second in 1..=100 {
        simulation.sim.run_until(millis(second * 1000), &mut log);
        let Some(AnyNode::Phone(phone)) = simulation.sim.node(phone) else {
            panic!("no phone");
        };
        if !phone.is_registered() {
            registered = None;
        } else if registered.is_none() {
            registered = Some(millis(second * 1000));
        }
    }
    (registered, !log.struck.is_empty())
}

/// The function asks again, long before the phone gives up. Without that, the phone waits for
/// 12 minutes. A message that comes late, after its copy, does not undo anything.
#[test]
fn one_fault_between_core_functions_does_not_keep_a_phone_away() {
    for method in ["5g_aka", "eap_aka_prime"] {
        for effect in [
            "do: drop",
            "do: delay, by: 3s",
            "do: delay, by: 17s",
            "do: duplicate",
        ] {
            let mut messages = 0;
            loop {
                let skip = if messages > 0 {
                    format!("skip: {messages}, ")
                } else {
                    String::new()
                };
                let fault = format!(
                    "  fault: {{at: 1s, who: {{interface: sbi}}, count: 1, {skip}{effect}}}"
                );
                let (registered, struck) = registered_despite(method, &fault);
                if !struck {
                    break;
                }
                messages += 1;
                let registered = registered.unwrap_or_else(|| panic!("{method}, {fault}"));
                assert!(
                    registered <= millis(4000),
                    "{method}, {fault}: {registered:?}"
                );
            }
            // Six questions with their answers. Those about slices and to the UDM about the
            // result come on top.
            assert!(messages >= 12, "{messages}");
        }
    }
}

/// The phone uses the same encrypted identity again after a restart of the AMF. No function may take
/// the new requests for copies of those from before, so the AMF must not use a number again.
#[test]
fn requests_after_a_restart_are_not_taken_for_copies() {
    for method in ["5g_aka", "eap_aka_prime"] {
        for restart in (1050..2000).step_by(50) {
            let faults = format!(
                "  slow: {{at: 1s, do: delay, by: 100ms, who: {{interface: sbi}}}}
  crash: {{at: {restart}ms, do: restart, who: amf}}"
            );
            let (registered, _) = registered_despite(method, &faults);
            assert!(registered.is_some(), "{method}, {restart} ms");
        }
    }
}

/// A phone is switched off and registers again, while a question about its first try is lost. The
/// repeated one arrives while the phone answers its new challenge, which has to stay valid.
#[test]
fn a_repeated_question_does_not_disturb_a_newer_registration() {
    for method in ["5g_aka", "eap_aka_prime"] {
        for (lost, again) in [
            ("from: ausf, to: udm", 1850..2000),
            ("from: amf, to: ausf", 2850..3000),
        ] {
            for again in again.step_by(25) {
                let faults = format!(
                    "  off: {{at: 1200ms, who: phone-1, do: switch_off}}
  again: {{at: {again}ms, who: phone-1, do: register}}
  slow: {{at: 0s, who: {{interface: radio}}, do: delay, by: 100ms}}
  lost: {{at: 1s, who: {{interface: sbi, {lost}}}, do: drop, count: 1}}"
                );
                let (registered, _) = registered_despite(method, &faults);
                let registered = registered.unwrap_or_else(|| panic!("{method}, {faults}"));
                assert!(
                    registered <= millis(5000),
                    "{method}, {faults}: {registered:?}"
                );
            }
        }
    }
}

/// The first try of every phone to register is lost, so they are told to open their data
/// sessions long before they can.
#[test]
fn phones_of_a_group_open_their_sessions_after_a_late_registration() {
    let yaml = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"]}
gnbs:
  gnb-1: {id: 000001/24, tracking_area: \"000001\"}
phones: {}
groups:
  meters:
    count: 10
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    open_session_after: 1s
timeline:
  start: {at: 1s, who: meters, do: register}
  lost: {at: 1s, for: 1s, do: drop, who: {interface: n2}}
capture: {interfaces: []}
stop: {at: 60s}
";
    let (simulation, log) = run(&Scenario::parse(yaml).unwrap());
    assert!(log.struck.len() >= 10, "{:?}", log.struck);
    let phones = simulation.sim.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => Some(phone.data_sessions().count()),
        _ => None,
    });
    assert_eq!(phones.collect::<Vec<_>>(), [1; 10]);
}

/// At rest, and in the middle of registrations, sessions, pings and phones that leave.
#[test]
fn restarts_pass() {
    for node in NODES {
        for at in [0, 500, 1010, 3020, 4030, 5000, 6010, 8040, 9500] {
            let fault = format!("  crash: {{at: {at}ms, do: restart, who: {node}}}\n");
            let log = recovers(1, &fault);
            // The associations of the AMF are lost before.
            let struck = log.struck.last().expect("the restart");
            assert_eq!(struck.effect, "restart");
            assert_eq!(struck.time, Time::ZERO.after(Duration::from_millis(at)));
        }
    }
}

/// What the AMF and the gNBs hear of lost associations: when, and which gNB it concerns.
#[derive(Default)]
struct Notices {
    amf: Vec<(Time, NodeId)>,
    gnbs: Vec<(Time, NodeId)>,
    /// How often the AMF got something that it does not handle.
    ignored: u32,
}

impl Observer<AnyNode> for Notices {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match &event.kind {
            EventKind::Input(Input::Message { from, message })
                if matches!(message.without_keys(), Message::N2Lost) =>
            {
                // The core functions have the lowest numbers.
                if event.node < *from {
                    self.amf.push((event.time, *from));
                } else {
                    self.gnbs.push((event.time, event.node));
                }
            }
            EventKind::Reported(Event::Amf(amf::Event::Ignored)) => self.ignored += 1,
            _ => {}
        }
    }
}

/// Its associations ended with its old life. The gNBs still learn that they are lost.
#[test]
fn a_restarted_amf_hears_nothing_of_its_old_associations() {
    let crash = "  crash: {at: 5s, do: restart, who: amf}\n";
    let cut = |name, at| format!("  {name}: {{at: {at}s, do: disconnect, who: gnb-2}}\n");
    // Also if another fault cuts one at the same time, before or after the restart. Cuts at
    // other times concern the AMF.
    for (faults, told) in [
        (String::new(), None),
        (cut("a", 5), None),
        (cut("z", 5), None),
        (cut("a", 4), Some(4)),
        (cut("z", 7), Some(7)),
    ] {
        let faults = format!("{crash}{faults}");
        let mut simulation = Simulation::new(&scenario(1, &faults)).unwrap();
        let mut notices = Notices::default();
        simulation.sim.run_until(millis(10_000), &mut notices);
        let gnbs = ["gnb-1", "gnb-2"].map(|name| id(&simulation, name));
        let expected: Vec<_> = told
            .map(|at| (millis(at * 1000), gnbs[1]))
            .into_iter()
            .collect();
        assert_eq!(notices.amf, expected, "{faults}");
        assert_eq!(notices.ignored, 0, "{faults}");
        for gnb in gnbs {
            assert!(notices.gnbs.contains(&(millis(5000), gnb)), "{faults}");
        }
    }
}

/// All at once, so that faults strike what other faults left behind.
#[test]
fn many_faults_pass() {
    let mut faults = String::new();
    for interface in INTERFACES {
        for (number, effect) in EFFECTS.into_iter().enumerate() {
            if (interface, effect) != ("sbi", "change") {
                // Before the first gNB has to set up its association again. If that request
                // changes, the AMF can refuse it for good.
                let lasts = if (interface, effect) == ("n2", "change") {
                    2
                } else {
                    CALM
                };
                writeln!(
                    faults,
                    "  {interface}-{number}: {{at: 500ms, for: {lasts}s, do: {effect}, \
                     who: {{interface: {interface}}}, chance: \"5%\"}}"
                )
                .unwrap();
            }
        }
    }
    for (number, node) in NODES.into_iter().enumerate() {
        writeln!(
            faults,
            "  crash-{node}: {{at: {}s, do: restart, who: {node}}}",
            2 * number + 3
        )
        .unwrap();
    }
    faults += "  cut: {at: 8s, do: disconnect, who: gnb-2}\n";
    for seed in 0..20 {
        recovers(seed, &faults);
    }
}

fn millis(number: u64) -> Time {
    Time::ZERO.after(Duration::from_millis(number))
}

fn id(simulation: &Simulation, name: &str) -> NodeId {
    let mut names = simulation.names.iter();
    let found = names.find(|(_, other)| *other == name);
    *found.expect("a node with this name").0
}

#[test]
fn a_fault_strikes_only_what_it_says() {
    let (simulation, log) = run(&scenario(
        1,
        "  a: {at: 1015ms, for: 2s, do: drop, who: {interface: n2, from: amf, to: gnb-1}}
  b: {at: 3s, do: delay, by: 5ms, who: {interface: n4, to: upf}, count: 2}
  c: {at: 4s, do: duplicate, who: {interface: radio, from: phone-2}}
  d: {at: 5s, do: disconnect, who: gnb-1}
",
    ));
    let steps = simulation.steps.iter().map(|step| step.name.as_str());
    assert_eq!(steps.take(4).collect::<Vec<_>>(), ["a", "b", "c", "d"]);
    let node = |name| id(&simulation, name);
    let of = |fault: u32| {
        let struck = log.struck.iter();
        struck.filter(move |struck| struck.fault == fault)
    };

    assert!(of(0).count() > 0);
    for struck in of(0) {
        assert_eq!(struck.effect, "drop");
        assert_eq!(struck.ends, Some([node("amf"), node("gnb-1")]));
        let window = millis(1015)..millis(3015);
        assert!(window.contains(&struck.time), "{struck:?}");
    }
    assert_eq!(of(1).count(), 2);
    for struck in of(1) {
        assert_eq!(struck.effect, "delay");
        assert_eq!(struck.ends, Some([node("smf"), node("upf")]));
        assert!(struck.time >= millis(3000), "{struck:?}");
    }
    assert!(of(2).count() > 0);
    for struck in of(2) {
        assert_eq!(struck.effect, "duplicate");
        assert_eq!(struck.ends.map(|[from, _]| from), Some(node("phone-2")));
    }
    let cut: Vec<_> = of(3).map(|struck| (struck.effect, struck.time)).collect();
    assert_eq!(cut, [("disconnect", millis(5000))]);
}

#[test]
fn a_fault_lets_as_many_messages_pass_as_it_says() {
    // Both duplicate, so neither changes what the other one meets.
    let (_, log) = run(&scenario(
        1,
        "  a: {at: 1s, do: duplicate, who: {interface: n4}}
  b: {at: 1s, do: duplicate, who: {interface: n4}, skip: 2, count: 3}
",
    ));
    let of = |fault: u32| -> Vec<_> {
        let struck = log.struck.iter().filter(|struck| struck.fault == fault);
        struck.map(|struck| (struck.time, struck.ends)).collect()
    };
    let all = of(0);
    assert!(all.len() > 5);
    assert_ne!(all[1..4], all[2..5], "the messages cannot be told apart");
    assert_eq!(of(1), all[2..5]);
}

#[test]
fn about_as_many_messages_are_struck_as_the_chance_says() {
    let yaml = include_str!("../../../../scenarios/traffic.yaml");
    let fault = "timeline:\n  a: {at: 1s, do: duplicate, who: {interface: n3}, chance: \"30%\"}";
    let (mut struck, mut sent) = (0, 0);
    for seed in 1..=10 {
        let yaml = yaml
            .replace("seed: 1\n", &format!("seed: {seed}\n"))
            .replace("timeline:", fault);
        let mut simulation = Simulation::new(&Scenario::parse(&yaml).unwrap()).unwrap();
        let mut log = (Log::default(), Counter::default());
        simulation.sim.run_until(millis(20_000), &mut log);
        struck += log.0.struck.len();
        sent += log.1.0;
    }
    assert!(sent > 4000, "{sent}");
    let expected = sent * 28 / 100..sent * 32 / 100;
    assert!(expected.contains(&struck), "{struck} of {sent}");
}

/// Counts messages on N3.
#[derive(Default)]
struct Counter(usize);

impl Observer<AnyNode> for Counter {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Sent { message, .. } = &event.kind
            && matches!(message.without_keys(), Message::N3(_))
        {
            self.0 += 1;
        }
    }
}

/// Everyone sees the same messages struck, whatever else goes wrong elsewhere.
#[test]
fn a_fault_does_not_change_with_others() {
    let fault = "  n6: {at: 4s, do: drop, who: {interface: n6}, chance: \"50%\"}\n";
    let others = "  a: {at: 100s, do: restart, who: ausf}
  z: {at: 1s, do: duplicate, who: {interface: n4}, chance: \"50%\"}
";
    let times = |faults: &str| {
        let (simulation, log) = run(&scenario(5, faults));
        let number = simulation.steps.iter().position(|step| step.name == "n6");
        let struck = log.struck.into_iter();
        let ours = struck.filter(|struck| usize::try_from(struck.fault).ok() == number);
        ours.map(|struck| (struck.time, struck.ends))
            .collect::<Vec<_>>()
    };
    let alone = times(fault);
    assert_ne!(alone, []);
    assert_eq!(times(&format!("{fault}{others}")), alone);
}

/// Which of many packets on N3 the fault `z` strikes, by their places. Packets that another fault
/// dropped before are in the second list.
fn struck_by_z(others: &str) -> [BTreeSet<u32>; 2] {
    let ours = "  z: {at: 0s, do: change, who: {interface: n3}, chance: \"40%\", count: 200}\n";
    let mut simulation = Simulation::new(&scenario(1, &format!("{ours}{others}"))).unwrap();
    let ends = ["upf", "gnb-1"].map(|name| id(&simulation, name));
    let z = simulation.steps.iter().position(|step| step.name == "z");
    // The steps begin at once.
    simulation.sim.run_until(Time::ZERO, &mut ());
    let mut faults = simulation.sim.hook().clone();
    let mut places = [BTreeSet::new(), BTreeSet::new()];
    for place in 0..1000 {
        let message = Message::N3(TunnelDatagram {
            octets: vec![1; 40],
            marking: None,
            stands_for: None,
            departure: None,
        });
        let interferences = faults.sending(&Sending {
            now: Time::ZERO,
            from: ends[0],
            to: ends[1],
            message: &message,
        });
        for Interference { fault, tampering } in interferences {
            if usize::try_from(fault).ok() == z {
                places[0].insert(place);
            } else if tampering == Tampering::Drop {
                places[1].insert(place);
            }
        }
    }
    places
}

/// Other faults on the same interface can change a message before, or drop it. Then it still
/// counts, so that everything after it is struck as before.
#[test]
fn a_fault_does_not_change_with_others_on_the_same_messages() {
    let [alone, _] = struck_by_z("");
    assert_eq!(alone.len(), 200);
    for others in [
        "  a: {at: 0s, do: change, who: {interface: n3}, chance: \"60%\"}\n",
        "  a: {at: 0s, do: drop, who: {interface: n3}, chance: \"30%\"}\n",
        "  a: {at: 0s, do: change, who: {interface: n3}, chance: \"60%\"}
  b: {at: 0s, do: drop, who: {interface: n3}, chance: \"30%\"}\n",
    ] {
        let [struck, dropped] = struck_by_z(others);
        assert!(struck.iter().eq(alone.difference(&dropped)), "{others}");
    }
}

#[test]
fn a_saved_run_goes_on_with_its_faults() {
    let scenario = scenario(
        3,
        "  a: {at: 1s, do: change, who: {interface: n2}, chance: \"20%\", for: 9s}
  b: {at: 1s, do: delay, by: 30ms, who: {interface: radio}, chance: \"50%\", count: 40}
  c: {at: 5s, do: restart, who: amf}
",
    );
    let mut simulation = Simulation::new(&scenario).unwrap();
    // While messages are late and before the restart.
    simulation.sim.run_until(millis(4040), &mut ());
    let saved = serde_json::to_string(&simulation.sim).unwrap();
    let mut restored: Sim<AnyNode, Between> = serde_json::from_str(&saved).unwrap();
    let mut logs = [Log::default(), Log::default()];
    simulation.sim.run_until(millis(30_000), &mut logs[0]);
    restored.run_until(millis(30_000), &mut logs[1]);
    let effects: BTreeSet<_> = logs[0].struck.iter().map(|struck| struck.effect).collect();
    assert_eq!(
        effects,
        BTreeSet::from(["change", "delay", "disconnect", "restart"])
    );
    assert_eq!(logs[0].struck, logs[1].struck);
    let save = |sim: &Sim<_, _>| serde_json::to_string(sim).unwrap();
    assert_eq!(save(&simulation.sim), save(&restored));
}

/// Also a change that hides from the decoder where the key is.
#[test]
fn changed_messages_show_no_keys() {
    let fault = "  a: {at: 500ms, for: 20s, do: change, who: {interface: n2}}\n";
    let mut seen = 0;
    for seed in 0..40 {
        let (_, log) = run(&scenario(seed, fault));
        seen += log.keys.len();
        for key in &log.keys {
            for part in key.windows(6) {
                for message in &log.changed {
                    let shows = message.windows(part.len()).any(|found| found == part);
                    assert!(!shows, "seed {seed}: {message:02x?} shows a key");
                }
            }
        }
    }
    assert!(seen > 40, "{seen}");
}
