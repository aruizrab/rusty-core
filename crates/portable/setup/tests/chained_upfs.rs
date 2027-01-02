//! Sessions that pass several UPFs, through the whole core, against `scenarios/chained-upfs.yaml`.

use std::{net::Ipv4Addr, time::Duration};

use rusty_core_codec::pfcp::{self, Body};
use rusty_core_node::{EventId, EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Limit, LimitEvent, Message, Simulation, StepEvent, Timer};
use rusty_core_smf::{self as smf, NoUpf, UpfReason};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use rusty_core_ue as ue;
use rusty_core_upf as upf;

const EXAMPLE: &str = include_str!("../../../../scenarios/chained-upfs.yaml");

/// The example without the sensors and the cut, and with these changes.
fn edited(changes: &[(&str, &str)]) -> String {
    let mut yaml = String::new();
    let mut is_left_out = false;
    for line in EXAMPLE.lines() {
        let depth = line.len() - line.trim_start().len();
        is_left_out = is_left_out && depth > 2;
        let names = ["  sensors", "  cut-off:"];
        is_left_out |= names.iter().any(|name| line.starts_with(name)) || line == "profiles:";
        if !is_left_out {
            yaml += line;
            yaml += "\n";
        }
    }
    for (from, to) in changes {
        assert!(yaml.contains(from), "the example does not contain {from:?}");
        yaml = yaml.replace(from, to);
    }
    yaml
}

/// The UPF of a session, those before it, and why. Or why there is none.
type Choice = Result<Chosen, NoUpf>;
type Chosen = (String, Vec<String>, UpfReason);

/// What happened, with names instead of nodes.
#[derive(Default)]
struct Run {
    /// Between whom packets went, from the sender to the receiver.
    n3: BTreeSet<(String, String)>,
    n9: BTreeSet<(String, String)>,
    n6: BTreeSet<(String, String)>,
    choices: Vec<Choice>,
    /// The phones that got an answer to a ping, with the second, in order.
    answers: Vec<(String, u64)>,
    /// The addresses that phones got, with the time in milliseconds, in order.
    addresses: Vec<(Ipv4Addr, u64)>,
    /// The UPFs in which the SMF changed a session, with the second.
    changed: BTreeSet<(String, u64)>,
    /// The UPFs that told the SMF something about a session, with the second.
    reported: BTreeSet<(String, u64)>,
    /// The UPFs that dropped packets of a session in which nothing may pass.
    stopped: BTreeSet<String>,
    /// How long the way to another UPF and back took, in milliseconds.
    round_trips: Vec<u128>,
    /// How many sessions each UPF has in the end.
    left: BTreeMap<String, usize>,
    /// How many data sessions the phones have in the end.
    open: usize,
}

struct Watch<'a>(&'a BTreeMap<NodeId, String>, Run);

impl Observer<AnyNode> for Watch<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let Self(names, run) = self;
        let node = names[&event.node].clone();
        let name = |id: &NodeId| names[id].clone();
        match event.kind {
            EventKind::Sent { to, message, .. } => {
                let between = (node, name(&to));
                match message.without_keys() {
                    Message::N3(_) => run.n3.insert(between),
                    Message::N9(_) => run.n9.insert(between),
                    Message::N6(_) => run.n6.insert(between),
                    Message::N4(datagram) => {
                        let second = event.time.as_nanos() / 1_000_000_000;
                        match body(&datagram.0) {
                            Body::SessionModificationRequest(_) => {
                                run.changed.insert((between.1, second))
                            }
                            Body::SessionReportRequest(_) => {
                                run.reported.insert((between.0, second))
                            }
                            _ => false,
                        }
                    }
                    _ => false,
                };
            }
            EventKind::Reported(Event::Smf(smf::Event::UpfChosen {
                upf,
                through,
                reason,
                ..
            })) => {
                let through = through.iter().map(name).collect();
                run.choices.push(Ok((name(upf), through, *reason)));
            }
            EventKind::Reported(Event::Smf(smf::Event::NoUpf { reason, .. })) => {
                run.choices.push(Err(*reason));
            }
            EventKind::Reported(Event::Smf(smf::Event::DataSessionOpened { address, .. })) => {
                run.addresses
                    .push((*address, event.time.as_nanos() / 1_000_000));
            }
            EventKind::Reported(Event::Upf(upf::Event::Stopped { .. })) => {
                run.stopped.insert(node);
            }
            EventKind::Reported(Event::Upf(upf::Event::PathMeasured { round_trip, .. })) => {
                run.round_trips.push(round_trip.as_millis());
            }
            EventKind::Reported(Event::Phone(ue::Event::PingAnswered { .. })) => {
                run.answers
                    .push((node, event.time.as_nanos() / 1_000_000_000));
            }
            _ => {}
        }
    }
}

fn body(octets: &[u8]) -> Body {
    let decoded = pfcp::Message::decode(octets).expect("PFCP");
    decoded.message.body
}

fn run(yaml: &str) -> Run {
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let mut sim = simulation.sim.clone();
    let mut watch = Watch(&simulation.names, Run::default());
    sim.run_until(Time::ZERO.after(scenario.stop.at), &mut watch);
    let mut run = watch.1;
    for (id, node) in sim.nodes() {
        match node {
            AnyNode::Upf(upf) => {
                let name = simulation.names[&id].clone();
                run.left.insert(name, upf.sessions().count());
            }
            AnyNode::Phone(phone) => run.open += phone.data_sessions().count(),
            _ => {}
        }
    }
    run
}

fn both_ways(pairs: &[(&str, &str)]) -> BTreeSet<(String, String)> {
    let there = pairs.iter().map(|(a, b)| (a.to_string(), b.to_string()));
    let back = pairs.iter().map(|(a, b)| (b.to_string(), a.to_string()));
    there.chain(back).collect()
}

fn chosen(upf: &str, through: &[&str], reason: UpfReason) -> Chosen {
    let through = through.iter().map(ToString::to_string).collect();
    (upf.to_owned(), through, reason)
}

fn answers(answers: &[(&str, u64)]) -> Vec<(String, u64)> {
    let answers = answers.iter();
    answers
        .map(|(phone, at)| (phone.to_string(), *at))
        .collect()
}

fn left(left: &[(&str, usize)]) -> BTreeMap<String, usize> {
    let left = left.iter();
    left.map(|(upf, sessions)| (upf.to_string(), *sessions))
        .collect()
}

const PERSON_IN_THE_WEST: &str = "people-1";
const PERSON_IN_THE_EAST: &str = "people-2";

#[test]
fn packets_pass_all_upfs_on_the_way_and_back() {
    let run = run(&edited(&[]));
    let reason = UpfReason::OnlyOneInReach;
    let expected = [
        chosen("central", &["near-west", "regional"], reason),
        chosen("central", &["near-east"], reason),
    ];
    assert_eq!(run.choices, expected.map(Ok));
    assert_eq!(
        run.n3,
        both_ways(&[("west", "near-west"), ("east", "near-east")])
    );
    let n9 = [
        ("near-west", "regional"),
        ("regional", "central"),
        ("near-east", "central"),
    ];
    assert_eq!(run.n9, both_ways(&n9));
    assert_eq!(run.n6, both_ways(&[("central", "internet")]));
    let each = |at| [(PERSON_IN_THE_WEST, at), (PERSON_IN_THE_EAST, at)];
    let expected = [each(6), each(12), each(16)].concat();
    let mut found = run.answers.clone();
    found.sort_by_key(|(_, at)| *at);
    let mut expected = answers(&expected);
    for answers in [&mut found, &mut expected] {
        answers.sort();
    }
    assert_eq!(found, expected);
    let expected = [
        ("central", 2),
        ("near-east", 1),
        ("near-west", 1),
        ("regional", 1),
    ];
    assert_eq!(run.left, left(&expected));
}

/// Whoever ends it, and whether the phone is connected or not.
#[test]
fn a_session_that_ends_leaves_nothing_in_any_upf() {
    for step in [
        "who: people, do: close_session",
        "who: people, do: network_close_session",
        "who: people, do: switch_off",
        "who: people, do: network_deregister",
    ] {
        let end = format!("  end: {{at: 14s, {step}}}\n  after:");
        let run = run(&edited(&[("  after:", &end)]));
        assert_eq!(run.left.len(), 4);
        assert!(
            run.left.values().all(|it| *it == 0),
            "{step}: {:?}",
            run.left
        );
        assert_eq!(run.open, 0);
    }
}

/// Each message about the way can be lost once. The way is complete before the phone hears of it.
#[test]
fn a_lost_message_only_makes_it_take_longer() {
    for skip in 0..14 {
        let skip = match skip {
            0 => String::new(),
            some => format!("skip: {some}, "),
        };
        let fault = format!(
            "  lost: {{at: 1400ms, who: {{interface: n4}}, do: drop, {skip}count: 1}}\n  ping:"
        );
        let run = run(&edited(&[("  ping:", &fault)]));
        assert_eq!(run.answers.len(), 6, "without message {skip}");
        assert_eq!(run.open, 2);
        assert_eq!(run.left["central"], 2);
    }
}

/// Otherwise the first packets could get lost. Whichever UPF is slow, it gets its session first, and
/// then the tunnel of the next one or of the gNB.
#[test]
fn the_phone_waits_until_the_way_is_complete() {
    for slow in ["central", "regional", "near-west"] {
        let fault = format!(
            "timeline:\n  slow: {{at: 1200ms, who: {{interface: n4, from: {slow}}}, do: delay, by: 50ms}}"
        );
        let yaml = edited(&[("timeline:", &fault), ("[west, east]", "[west]")]);
        let opened: Vec<_> = run(&yaml).addresses.iter().map(|(_, at)| *at).collect();
        assert_eq!(opened, [1600; 2], "{slow}");
    }
}

/// Only the anchor gets the limits of a session. That is our choice (TS 23.501 §5.7.1.8).
#[test]
fn only_the_anchor_hears_of_a_new_policy() {
    let step = "  slower: {at: 9s, who: pcf, do: change_policy, slice: \"1\", session_rate: {uplink: 1Mbps, downlink: 5Mbps}}
  during:";
    let run = run(&edited(&[
        ("  slices: [\"1\"]", "  slices: [\"1\"]\n  pcf: {}"),
        ("  during:", step),
    ]));
    let later = run.changed.iter().filter(|(_, second)| *second >= 9);
    let later: Vec<_> = later.collect();
    assert_eq!(later, [&("central".to_owned(), 9)]);
    assert_eq!(run.answers.len(), 6);
}

/// The one at the data network has all packets. It counts them, and lets none pass when the data is used up.
#[test]
fn only_the_anchor_counts() {
    let run = run(&edited(&[
        ("  slices: [\"1\"]", "  slices: [\"1\"]\n  pcf: {}"),
        (
            "phones: {}",
            "phones: {}\ncontracts: {small: {data: {included: 10kB, then: stop}}}",
        ),
        (
            "    open_session_after: 500ms",
            "    contract: small\n    open_session_after: 500ms
    traffic: {data: {every: 1s, uplink: {packets: 1, octets: 1000}, downlink: {packets: 1, octets: 1000}}}",
        ),
    ]));
    let reporters: BTreeSet<_> = run.reported.iter().map(|(upf, _)| upf.as_str()).collect();
    assert_eq!(reporters, ["central"].into());
    assert_eq!(run.stopped, ["central".to_owned()].into());
    // By then it is used up.
    assert_eq!(run.answers.iter().filter(|(_, at)| *at == 6).count(), 2);
    assert_eq!(run.answers.iter().filter(|(_, at)| *at >= 12).count(), 0);
}

/// The one at the gNB says that nothing comes any more. If another one did too, it could be about the time before
/// the phone came back.
#[test]
fn only_the_upf_at_the_gnb_watches_for_silence() {
    let run = run(&edited(&[(
        "  slices: [\"1\"]",
        "  slices: [\"1\"]\n  session_inactivity_timer: 3s",
    )]));
    let reporters: BTreeSet<_> = run.reported.iter().map(|(upf, _)| upf.as_str()).collect();
    assert_eq!(reporters, ["near-east", "near-west"].into());
    assert_eq!(run.answers.len(), 6, "the session comes back for each ping");
}

#[test]
fn links_between_upfs_have_limits() {
    let steps = |yaml: &str| {
        let yaml = yaml.replace("  distance-there:", "  # distance-there:");
        yaml.replace("  distance-back:", "  # distance-back:")
    };
    let limits = |limits: &str| {
        let limits = format!("limits: {limits}\ntimeline:");
        run(&steps(&edited(&[("timeline:", &limits)]))).round_trips
    };
    let slow = limits("{links: {n9: {delay: 7ms}}}");
    assert!(
        !slow.is_empty() && slow.iter().all(|time| *time == 14),
        "{slow:?}"
    );
    // They are user packets, which do not count as messages of a UPF.
    let usual = limits("{functions: {central: {time: 100ms}}}");
    assert!(
        !usual.is_empty() && usual.iter().all(|time| *time == 0),
        "{usual:?}"
    );
}

/// The SMF asks the UPF at the data network first, which has it already when another one refuses to
/// answer.
#[test]
fn a_way_that_cannot_be_completed_leaves_nothing_behind() {
    let fault = "  silent: {at: 1400ms, who: {interface: n4, to: near-west}, do: drop}\n  ping:";
    let run = run(&edited(&[("  ping:", fault)]));
    assert_eq!(run.open, 1);
    let expected = [
        ("central", 1),
        ("near-east", 1),
        ("near-west", 0),
        ("regional", 0),
    ];
    assert_eq!(run.left, left(&expected));
    let in_the_east = [6, 12, 16].map(|at| (PERSON_IN_THE_EAST, at));
    assert_eq!(run.answers, answers(&in_the_east));
}

/// Its sessions end at the other UPFs too, once the SMF notices. Whoever asks anew gets a new one.
#[test]
fn a_restart_ends_the_sessions_that_pass_the_upf() {
    let steps = "  crash: {at: 8s, who: regional, do: restart}
  again: {at: 90s, who: people-1, do: open_session}
  later: {at: 95s, who: people, do: ping}
  after:";
    let run = run(&edited(&[("  after:", steps), ("at: 20s", "at: 100s")]));
    let at = |phone: &str| -> Vec<u64> {
        let of_phone = run.answers.iter().filter(|(name, _)| name == phone);
        of_phone.map(|(_, at)| *at).collect()
    };
    assert_eq!(at(PERSON_IN_THE_EAST), [6, 12, 16, 95]);
    assert_eq!(at(PERSON_IN_THE_WEST), [6, 95]);
    let expected = [
        ("central", 2),
        ("near-east", 1),
        ("near-west", 1),
        ("regional", 1),
    ];
    assert_eq!(run.left, left(&expected));
}

/// An answer to a question from before the restart says nothing about the one after it.
#[test]
fn a_restart_does_not_mix_up_the_measured_ways() {
    let steps = "timeline:
  crash: {at: 3s, who: near-west, do: restart}
  join: {at: 1s, who: [first, second], do: register}
  first-connects: {at: 2s, who: first, do: open_session}
  second-connects: {at: 4s, who: second, do: open_session}";
    let phones = "phones:
  first: {supi: imsi-999700000009998, gnb: west}
  second: {supi: imsi-999700000009999, gnb: west}";
    // So long that the first answer comes when the second question has been asked.
    let run = run(&edited(&[
        ("timeline:", steps),
        ("phones: {}", phones),
        ("by: 10ms", "by: 20s"),
        (
            "near-west: {gnbs: [west], servers: [], upfs: [regional]}",
            "near-west: {gnbs: [west], servers: [], upfs: [central]}",
        ),
        ("  people-arrive:", "  # people-arrive:"),
        ("  ping:", "  # ping:"),
        ("  during:", "  # during:"),
        ("  after:", "  # after:"),
        ("at: 20s", "at: 55s"),
    ]));
    assert!(run.round_trips.len() >= 2, "{:?}", run.round_trips);
    let is_right = |round_trip: &u128| *round_trip == 40_000;
    assert!(
        run.round_trips.iter().all(is_right),
        "{:?}",
        run.round_trips
    );
}

/// Whichever UPF on the way restarted, the SMF deletes what the others got already, and asks again.
/// The phone repeats its request only 16 seconds later.
#[test]
fn a_new_phone_is_served_although_a_upf_on_the_way_restarted() {
    for upf in ["central", "regional", "near-west"] {
        // Before the sessions open, and at each step of that. The SMF learns it from one of the
        // sessions, while the other one doesn't need the UPF yet.
        for crash in [9000, 11_520, 11_570, 11_620] {
            let steps = format!(
                "timeline:
  slow: {{at: 11s, for: 5s, who: {{interface: n4}}, do: delay, by: 25ms}}
  crash: {{at: {crash}ms, who: {upf}, do: restart}}
  join: {{at: 11s, who: [first, second], do: register}}
  first-connects: {{at: 11440ms, who: first, do: open_session}}
  second-connects: {{at: 11500ms, who: second, do: open_session}}
  second-pings: {{at: 27s, who: second, do: ping}}"
            );
            let phones = "phones:
  first: {supi: imsi-999700000009998, gnb: west}
  second: {supi: imsi-999700000009999, gnb: west}";
            let run = run(&edited(&[
                ("timeline:", &steps),
                ("phones: {}", phones),
                ("at: 20s", "at: 200s"),
            ]));
            // The first one may have been open already, and lose its session.
            let answer = ("second".to_owned(), 27);
            assert!(run.answers.contains(&answer), "{upf} at {crash}");
            // Nothing is left of the first try.
            let left = &run.left;
            assert_eq!(left["central"], run.open, "{upf} at {crash}");
            assert_eq!(left["regional"], left["near-west"], "{upf} at {crash}");
            let near = left["near-west"] + left["near-east"];
            assert_eq!(left["central"], near, "{upf} at {crash}");
        }
    }
}

/// The west has a second way, which is longer.
#[test]
fn a_session_goes_around_a_upf_that_does_not_work() {
    let more = "    regional: {gnbs: [], servers: [], upfs: [central]}
    detour-1: {gnbs: [], servers: [], upfs: [near-west]}
    detour-2: {gnbs: [], servers: [], upfs: [detour-1, central]}";
    let regional = "    regional: {gnbs: [], servers: [], upfs: [central]}";
    let usual = run(&edited(&[(regional, more)]));
    let reason = UpfReason::OnlyOneInReach;
    let of_west = chosen("central", &["near-west", "regional"], reason);
    assert!(usual.choices.contains(&Ok(of_west)));

    let broken = "timeline:\n  broken: {at: 0s, who: {interface: n4, to: regional}, do: drop}";
    let around = run(&edited(&[(regional, more), ("timeline:", broken)]));
    let of_west = chosen("central", &["near-west", "detour-1", "detour-2"], reason);
    assert!(around.choices.contains(&Ok(of_west)));
    assert_eq!(around.answers.len(), 6);

    let refused = run(&edited(&[("timeline:", broken)]));
    assert!(refused.choices.contains(&Err(NoUpf::NotWorking)));
    assert_eq!(refused.open, 1);
}

/// One that the phone reaches directly is nearer than one behind another UPF, and `weighted` does
/// not care.
#[test]
fn the_shortest_way_wins_unless_all_share() {
    let more = "    near-east: {gnbs: [east], servers: [internet], upfs: [central]}";
    let east = "    near-east: {gnbs: [east], servers: [], upfs: [central]}";
    let nearest = run(&edited(&[(east, more)]));
    let of_east = chosen("near-east", &[], UpfReason::Nearest);
    assert!(nearest.choices.contains(&Ok(of_east)));

    let weighted = "  upf_choice: weighted\n  upfs:";
    let shared = run(&edited(&[
        (east, more),
        ("  upfs:", weighted),
        ("count: 2", "count: 6"),
        ("[west, east]", "[east, west]"),
    ]));
    let of = |upf: &str| {
        let choices = shared.choices.iter().flatten();
        choices.filter(|(name, _, _)| name == upf).count()
    };
    // Also those in the west, over three others.
    assert_eq!((of("central"), of("near-east")), (3, 3));
    let far = ["near-west", "regional", "central"];
    let far = chosen("near-east", &far, UpfReason::FewestSessions);
    assert!(shared.choices.contains(&Ok(far)), "{:?}", shared.choices);
    assert_eq!(shared.answers.len(), 18);
}

/// The UPF in between does not take the slice of the phones in the west.
#[test]
fn every_upf_on_the_way_takes_the_slice() {
    let regional = "    regional: {gnbs: [], servers: [], upfs: [central]}";
    let run = run(&edited(&[
        (r#"slices: ["1"]"#, r#"slices: ["1", "2"]"#),
        (
            regional,
            "    regional: {gnbs: [], servers: [], upfs: [central], slices: [\"2\"]}",
        ),
        ("  during:", "  # during:"),
        ("  after:", "  # after:"),
        (
            "ping: {at: 6s, who: people,",
            "ping: {at: 6s, who: people-2,",
        ),
    ]));
    assert!(run.choices.contains(&Err(NoUpf::OutOfReach)));
    assert_eq!(run.open, 1);
}

/// The answer comes when the phone sleeps. The UPF at its gNB keeps it until the phone is back.
#[test]
fn the_first_upf_keeps_packets_for_a_phone_that_sleeps() {
    let slow = "timeline:\n  slow: {at: 0s, who: {interface: n6, to: central}, do: delay, by: 4s}";
    let area = "tracking_area: \"000001\"";
    let sleeps = "tracking_area: \"000001\"\n    inactivity_timer: 2s";
    let changes = [("timeline:", slow), (area, sleeps), ("at: 20s", "at: 30s")];
    let run = run(&edited(&changes));
    let each = |at| [(PERSON_IN_THE_WEST, at), (PERSON_IN_THE_EAST, at)];
    let mut expected = answers(&[each(10), each(16), each(20)].concat());
    let mut found = run.answers;
    found.sort();
    expected.sort();
    assert_eq!(found, expected);
}

/// Phones go from gNB to gNB. Behind them, nothing changes.
#[test]
fn phones_move_while_their_packets_pass_two_upfs() {
    let example = include_str!("../../../../scenarios/moving-phones.yaml");
    let upfs = "slices: [\"1\"]
  upfs:
    central: {gnbs: []}
    near: {servers: [], upfs: [central]}";
    let chained = run(&example.replacen("slices: [\"1\"]", upfs, 1));
    let direct = run(example);
    assert_eq!(chained.answers, direct.answers);
    assert_eq!(chained.open, direct.open);
    assert_eq!(chained.left["central"], direct.left["upf"]);
    let gnbs = chained.n3.iter().filter(|(_, to)| to == "near").count();
    assert_eq!(gnbs, 3);
}

/// The address belongs to the UPF at the data network, and is free only once that one gave it up.
#[test]
fn a_new_session_gets_another_address() {
    let steps = "  close: {at: 8s, who: people-1, do: close_session}
  again: {at: 9s, who: people-1, do: open_session}
  after:";
    let run = run(&edited(&[("  after:", steps)]));
    assert_eq!(run.addresses.len(), 3);
    let different: BTreeSet<_> = run.addresses.iter().map(|(address, _)| address).collect();
    assert_eq!(different.len(), 3);
    assert_eq!(run.answers.len(), 6);
}

const CALLS: &str = include_str!("../../../../scenarios/calls.yaml");

/// What happened to the flows of calls.
#[derive(Debug, Default, PartialEq)]
struct Calls {
    /// The packets that phones got, by stream.
    received: BTreeMap<String, u64>,
    /// How many data sessions changed.
    changes: usize,
    /// The packets that no rule of a UPF was about.
    unknown: u64,
}

impl Observer<AnyNode> for Calls {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Phone(ue::Event::TrafficReceived {
                stream,
                amount,
                ..
            })) => *self.received.entry(stream.to_string()).or_default() += amount.packets,
            EventKind::Reported(Event::Smf(smf::Event::DataSessionChanged { .. })) => {
                self.changes += 1;
            }
            EventKind::Reported(Event::Upf(upf::Event::Dropped {
                reason: upf::DropReason::NoMatch,
                amount,
                ..
            })) => self.unknown += amount.packets,
            _ => {}
        }
    }
}

/// The example with calls through UPFs that stand one behind the other. Only the last one has the
/// server.
fn calls_yaml(upfs: usize, limits: &str) -> String {
    let chain = (1..=upfs).map(|upf| match (upf, upf == upfs) {
        (1, true) => String::new(),
        (1, false) => "    u1: {servers: [], upfs: [u2]}\n".to_owned(),
        (_, false) => format!(
            "    u{upf}: {{gnbs: [], servers: [], upfs: [u{}]}}\n",
            upf + 1
        ),
        (_, true) => format!("    u{upf}: {{gnbs: []}}\n"),
    });
    let chain: String = chain.collect();
    let upfs = if chain.is_empty() {
        chain
    } else {
        format!("  upfs:\n{chain}")
    };
    CALLS.replace("\ngnbs:", &format!("{upfs}{limits}\ngnbs:"))
}

fn calls_through(upfs: usize, limits: &str) -> Calls {
    let yaml = calls_yaml(upfs, limits);
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let mut calls = Calls::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut calls);
    assert_eq!(simulation.outcome().1, [""; 0]);
    calls
}

/// Each packet stays in its flow on N9, and the rates are kept only at the server.
#[test]
fn flows_go_through_several_upfs() {
    let direct = calls_through(1, "");
    assert!(direct.changes > 0 && direct.received["call"] > 0);
    assert_eq!(direct.unknown, 0);
    for upfs in [2, 3] {
        assert_eq!(calls_through(upfs, ""), direct, "{upfs} UPFs");
    }
}

/// The phone hears of other flows only once the UPF at the server knows them.
#[test]
fn flows_change_without_losses_while_n4_is_slow() {
    for upfs in [1, 2, 3] {
        let calls = calls_through(upfs, "limits: {links: {n4: {delay: 300ms}}}\n");
        assert!(calls.changes > 0);
        assert_eq!(calls.unknown, 0, "{upfs} UPFs");
    }
}

/// When data sessions changed.
#[derive(Default)]
struct Changes(Vec<Time>);

impl Observer<AnyNode> for Changes {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Smf(smf::Event::DataSessionChanged { .. })) = event.kind {
            self.0.push(event.time);
        }
    }
}

/// The UPF at the gNB says in the meantime that the session is quiet, and answers at once when the SMF
/// asks it to watch again.
#[test]
fn a_change_of_flows_waits_for_the_upf_at_the_server_only() {
    let yaml = r#"
format: 2
seed: 1
network:
  plmn: 999-70
  slices: ["1"]
  security: {}
  pcf: {}
  session_inactivity_timer: 10s
  upfs: {near: {servers: [], upfs: [far]}, far: {gnbs: []}}
gnbs: {gnb-1: {id: 000001/24, tracking_area: "000001"}}
phones: {}
groups:
  people:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    open_session_after: 500ms
    traffic: {call: {first: 50s, every: 1s, uplink: {packets: 1, octets: 100}}}
timeline:
  start: {at: 1s, who: people, do: register}
  slow: {at: 5s, who: {interface: n4, to: far}, do: delay, by: 4s, fault: false}
  change: {at: 9s, who: pcf, do: change_policy, flows: {call: {streams: [call], five_qi: 7}}}
capture: {interfaces: []}
stop: {at: 20s}
"#;
    let scenario = Scenario::parse(yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let mut changes = Changes::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut changes);
    let [time] = changes.0[..] else {
        panic!("{:?}", changes.0);
    };
    assert!(
        time >= Time::ZERO.after(Duration::from_secs(13)),
        "{time:?}"
    );
}

/// A step can wait for a full link between UPFs.
#[test]
fn a_step_waits_until_n9_is_full() {
    let step = "\ntimeline:\n  full: {when: {kind: limit, limit: n9, node: near, peer: far, name: \
                Full}, who: udm, do: restart}\n";
    let network = "  upfs: {near: {servers: [], upfs: [far]}, far: {gnbs: []}}\n\
                   limits: {links: {n9: {rate: 500kbps, queue: 2kB}}}\n\ngnbs:";
    let yaml = CALLS.replacen("\ntimeline:\n", step, 1);
    let yaml = yaml.replacen("\ngnbs:", network, 1);
    let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
    let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
    let ids = ["near", "far"].map(|name| {
        let mut names = simulation.names.iter();
        *names
            .find(|(_, known)| *known == name)
            .expect("it exists")
            .0
    });
    let mut log = FullN9 {
        ends: ids,
        full: Vec::new(),
        began: Vec::new(),
    };
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    assert_eq!(log.began, [log.full[0]]);
}

struct FullN9 {
    ends: [NodeId; 2],
    full: Vec<(Time, EventId)>,
    began: Vec<(Time, EventId)>,
}

impl Observer<AnyNode> for FullN9 {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(Event::Limit(LimitEvent::Full {
                limit: Limit::N9,
                peer: Some(peer),
                ..
            })) if [event.node, *peer] == self.ends => self.full.push((event.time, event.id)),
            EventKind::Reported(Event::Step(StepEvent::Began {
                event: Some(cause), ..
            })) => self.began.push((event.time, *cause)),
            _ => {}
        }
    }
}

/// The delays between UPFs and phones, by UPF and direction, in tenths of a millisecond.
#[derive(Default)]
struct DelaysToUpfs(BTreeMap<(NodeId, &'static str), BTreeSet<u64>>);

impl Observer<AnyNode> for DelaysToUpfs {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Measured(measured)) = event.kind
            && measured.what.name().contains("PsaUpfUe")
        {
            let at = (event.node, measured.what.name());
            self.0.entry(at).or_default().insert(measured.value);
        }
    }
}

/// It counts from the UPF at the server to the phone, with everything between them (TS 28.552 §5.4.9).
#[test]
fn the_delay_between_phones_and_the_last_upf_has_all_links() {
    for upfs in 1..=3 {
        let slow = "limits: {links: {n9: {delay: 10ms}, n3: {delay: 2ms}}}\n";
        let n3 = "limits: {links: {n3: {delay: 2ms}}}\n";
        let yaml = calls_yaml(upfs, if upfs == 1 { n3 } else { slow });
        let scenario = Scenario::parse(&yaml).unwrap_or_else(|problems| panic!("{problems:?}"));
        let mut simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let mut delays = DelaysToUpfs::default();
        let end = Time::ZERO.after(scenario.stop.at);
        simulation.sim.run_until(end, &mut delays);
        let found = delays.0.iter().map(|((upf, name), values)| {
            let upf = simulation.names[upf].as_str();
            (upf, *name, values.iter().copied().collect::<Vec<_>>())
        });
        let last = if upfs == 1 {
            "upf".to_owned()
        } else {
            format!("u{upfs}")
        };
        let way = vec![20 + 100 * (upfs as u64 - 1)];
        let expected = ["GTP.DelayDlPsaUpfUeMean", "GTP.DelayUlPsaUpfUeMean"];
        let expected = expected.map(|name| (last.as_str(), name, way.clone()));
        assert_eq!(found.collect::<Vec<_>>(), expected);
    }
}
