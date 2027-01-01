//! What apps do when their host does not answer, against a scripted network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::{num::NonZeroU16, sync::Arc, time::Duration};

use common::{Bench, Did, accept as registered, challenge, command, config};
use online::{HOST, accept, id};
use rusty_core_codec::{
    load::LoadPacket,
    nas::{
        AccessType, GmmCause, Message as Nas, NetworkDeregistrationRequest, RegistrationReject,
        ServiceReject,
        sm::{Body, EstablishmentReject, Message as SmMessage, ReleaseCommand, SmCause},
    },
    stream::{First, Size, Stream},
    traffic::IpPacket,
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_node::Time;
use rusty_core_types::Random;
use rusty_core_ue::{
    App, Behavior, Command, Config, Downlink, EachTry, Event, Habits, Part, Plan, Reaction, Traffic,
};

const SECOND: Duration = Duration::from_secs(1);
const STEP: Duration = Duration::from_millis(500);

/// Waits that are never random, so that tests can say them.
fn patient() -> Reaction {
    Reaction {
        answer_within: 4 * SECOND,
        first_wait: SECOND,
        grows_by_percent: 200,
        longest_wait: 5 * SECOND,
        random_percent: 0,
        tries: Some(4),
        rest_for: 60 * SECOND,
        each_try: EachTry::SendAgain,
        ignores_waits: false,
    }
}

/// Tries every minute, without an end.
fn each_minute(each_try: EachTry, ignores_waits: bool) -> Reaction {
    Reaction {
        answer_within: 10 * SECOND,
        first_wait: 50 * SECOND,
        grows_by_percent: 100,
        longest_wait: 50 * SECOND,
        tries: None,
        each_try,
        ignores_waits,
        ..patient()
    }
}

/// Sends a packet every `every` seconds from then on, and asks for one.
fn app(every: u64, reaction: Reaction) -> App {
    let size = Size::Packets(Random::Fixed(1), Random::Fixed(100));
    App {
        name: "state".into(),
        key: 1,
        session: id(1),
        stream: Stream {
            every: Random::Fixed(every * 1_000_000_000),
            first: First::Every,
            uplink: Some(size),
            downlink: Some(size),
        },
        on_failure: Some(Arc::new(reaction)),
    }
}

fn traffic(apps: &[App]) -> Traffic {
    Traffic {
        host: HOST,
        apps: apps.into(),
        key: 7,
        real: true,
        until: Time::ZERO.after(3600 * SECOND),
    }
}

/// What matters here, in short.
fn describe(did: Did) -> Option<String> {
    Some(match did {
        Did::Packet(..) => "sends".into(),
        Did::Left => "is silent".into(),
        Did::Connected(..) => "connects".into(),
        Did::Said(Nas::UlNasTransport(transport)) => {
            match SmMessage::decode(&transport.payload.0).unwrap().body {
                Body::ReleaseRequest(_) => "closes".into(),
                Body::EstablishmentRequest(_) => "opens".into(),
                _ => return None,
            }
        }
        Did::Reported(Event::NoAnswer {
            tries,
            after,
            gives_up,
            ..
        }) => {
            let what = if gives_up { "rests" } else { "waits" };
            format!("{what} {} after {tries}", after.as_secs())
        }
        Did::Reported(Event::AnswersAgain { .. }) => "is answered".into(),
        Did::Reported(Event::Misbehaves(how)) => format!("{how:?}"),
        _ => return None,
    })
}

/// What the phone does until then, and when.
fn watch(bench: &mut Bench, until: u64) -> Vec<(u64, String)> {
    let mut found = Vec::new();
    while bench.sim.now().since(Time::ZERO) < Duration::from_secs(until) {
        let did = bench.wait(STEP);
        let now = bench.sim.now().since(Time::ZERO).as_secs();
        found.extend(did.into_iter().filter_map(describe).map(|did| (now, did)));
    }
    found
}

fn all(did: Vec<Did>) -> Vec<String> {
    did.into_iter().filter_map(describe).collect()
}

/// The last packet that it sent.
fn last_packet(bench: &mut Bench, until: u64) -> LoadPacket {
    let mut last: Option<IpPacket> = None;
    while bench.sim.now().since(Time::ZERO) < Duration::from_secs(until) {
        for did in bench.wait(STEP) {
            if let Did::Packet(_, _, packet) = did {
                last = Some(packet);
            }
        }
    }
    LoadPacket::decode(&last.unwrap().octets).unwrap()
}

/// The host answers what this packet asked for.
fn answer(bench: &mut Bench, request: &LoadPacket) -> Vec<String> {
    let burst = request.wanted.unwrap();
    let answer = LoadPacket {
        source: request.destination,
        destination: request.source,
        wanted: None,
        number: request.number,
    };
    all(bench.load(1, burst, answer, true))
}

fn expect(found: &[(u64, String)], expected: &[(u64, &str)]) {
    let found: Vec<_> = found.iter().map(|(at, did)| (*at, &**did)).collect();
    assert_eq!(found, expected);
}

/// The phone registers after a restart, as if the core had never heard of it.
fn register_again(bench: &mut Bench, counter: u64) {
    bench.network = None;
    let (challenge, expected) = challenge(counter);
    bench.plain(challenge);
    bench.network = Some(expected.security(NasAlgorithm::Aes));
    bench.protected(command(NasAlgorithm::Aes));
}

/// Each wait is twice as long until the longest. Planned bursts stay away meanwhile. After the last try, the app
/// rests, and then goes on as if nothing had happened.
#[test]
fn a_patient_app_waits_longer_each_time_and_gives_up() {
    let mut bench = Bench::busy(traffic(&[app(3, patient())]));
    expect(
        &watch(&mut bench, 99),
        &[
            (3, "sends"),
            (6, "sends"),
            (7, "waits 1 after 0"),
            (8, "sends"),
            (12, "waits 2 after 1"),
            (14, "sends"),
            (18, "waits 4 after 2"),
            (22, "sends"),
            (26, "waits 5 after 3"),
            (31, "sends"),
            (35, "rests 60 after 4"),
            (96, "sends"),
            (99, "sends"),
        ],
    );
}

/// Without any wait, the only time between two tries is that for the answer.
#[test]
fn a_stubborn_app_asks_at_once() {
    let stubborn = Reaction {
        answer_within: 5 * SECOND,
        first_wait: Duration::ZERO,
        grows_by_percent: 100,
        longest_wait: Duration::ZERO,
        tries: None,
        ..patient()
    };
    let mut bench = Bench::busy(traffic(&[app(100, stubborn)]));
    let found = watch(&mut bench, 400);
    let sent: Vec<_> = found.iter().filter(|(_, did)| did == "sends").collect();
    let times: Vec<_> = sent.iter().map(|(at, _)| *at).collect();
    let expected: Vec<_> = (100..=400).step_by(5).collect();
    assert_eq!(times, expected);
    assert!(!found.iter().any(|(_, did)| did.starts_with("rests")));
}

/// What is random makes a wait only shorter, and never by more than the reaction says.
#[test]
fn a_part_of_each_wait_is_random() {
    let random = Reaction {
        random_percent: 50,
        first_wait: 100 * SECOND,
        longest_wait: 100 * SECOND,
        tries: None,
        ..patient()
    };
    let mut bench = Bench::busy(traffic(&[app(10, random)]));
    let mut waits = Vec::new();
    while bench.sim.now().since(Time::ZERO) < 3600 * SECOND {
        for did in bench.wait(SECOND) {
            if let Did::Reported(Event::NoAnswer { after, .. }) = did {
                waits.push(after);
            }
        }
    }
    assert!(waits.len() > 30);
    assert!(
        waits
            .iter()
            .all(|it| (50 * SECOND..=100 * SECOND).contains(it))
    );
    let (least, most) = (waits.iter().min().unwrap(), waits.iter().max().unwrap());
    assert!(*least < 60 * SECOND && *most > 90 * SECOND, "{waits:?}");
}

/// Bursts overlap, and the answer to a later one says nothing about the one before.
#[test]
fn each_burst_waits_for_its_own_answer() {
    let mut bench = Bench::busy(traffic(&[app(3, patient())]));
    let first = last_packet(&mut bench, 3);
    let second = last_packet(&mut bench, 6);
    assert_ne!(first.number, second.number);
    assert_eq!(answer(&mut bench, &second), [""; 0]);
    expect(&watch(&mut bench, 7), &[(7, "waits 1 after 0")]);
}

/// Any answer shows that the host is there again, also a late one. The stream goes on where it would be by then.
#[test]
fn a_late_answer_ends_the_failure() {
    let mut bench = Bench::busy(traffic(&[app(3, patient())]));
    let first = last_packet(&mut bench, 3);
    watch(&mut bench, 10);
    assert_eq!(answer(&mut bench, &first), ["is answered"]);
    expect(&watch(&mut bench, 13), &[(12, "sends")]);
}

/// What is always answered never looks like a failure.
#[test]
fn answers_in_time_change_nothing() {
    let mut bench = Bench::busy(traffic(&[app(3, patient())]));
    for at in (3..90).step_by(3) {
        let request = last_packet(&mut bench, at);
        assert_eq!(answer(&mut bench, &request), [""; 0], "{at}");
    }
}

/// An app that wants no answer does not notice anything.
#[test]
fn without_a_reaction_the_stream_goes_on() {
    let silent = App {
        on_failure: None,
        ..app(3, patient())
    };
    let mut bench = Bench::busy(traffic(&[silent]));
    let found = watch(&mut bench, 60);
    assert_eq!(found.len(), 20);
    assert!(found.iter().all(|(_, did)| did == "sends"));
}

fn confirm_release(bench: &mut Bench, transaction: u8) -> Vec<String> {
    let release = ReleaseCommand {
        cause: SmCause::RegularDeactivation,
        back_off: None,
    };
    all(bench.smf_says(1, transaction, release))
}

/// The data session closes, opens, and then carries the burst. The stream does not start over.
#[test]
fn an_app_can_reopen_its_session() {
    let reaction = each_minute(EachTry::ReopenSession, false);
    let mut bench = Bench::busy(traffic(&[app(9, reaction)]));
    expect(
        &watch(&mut bench, 69),
        &[
            (9, "sends"),
            (18, "sends"),
            (19, "waits 50 after 0"),
            (69, "closes"),
        ],
    );
    assert_eq!(confirm_release(&mut bench, 2), ["opens"]);
    assert_eq!(all(bench.smf_says(1, 3, accept())), ["sends"]);
    // The wait for the answer began with the try.
    expect(&watch(&mut bench, 79), &[(79, "waits 50 after 1")]);
    expect(&watch(&mut bench, 129), &[(129, "closes")]);
    assert_eq!(confirm_release(&mut bench, 4), ["opens"]);
    bench.tell(Command::StopWanting(None));
    assert_eq!(all(bench.smf_says(1, 5, accept())), [""; 0]);
}

/// The app closes the session over a new connection, but the core has forgotten the phone. So the session ends in
/// another way, and the phone gets it back all the same.
#[test]
fn a_session_that_ends_before_it_is_closed_comes_back() {
    let reaction = each_minute(EachTry::ReopenSession, false);
    let mut bench = Bench::busy(traffic(&[app(9, reaction)]));
    watch(&mut bench, 20);
    bench.radio(Downlink::Release);
    expect(&watch(&mut bench, 69), &[(69, "connects")]);
    bench.plain(ServiceReject {
        cause: GmmCause::UeIdentityCannotBeDerived,
        sessions: None,
        wait: None,
    });
    bench.radio(Downlink::Release);
    register_again(&mut bench, 2);
    let mut did = all(bench.protected(registered()));
    did.extend(watch(&mut bench, 90).into_iter().map(|(_, did)| did));
    assert!(did.contains(&"opens".to_owned()), "{did:?}");
}

/// The next try comes at its time, and asks for the session at once and not when the phone would by itself.
#[test]
fn a_session_that_does_not_open_does_not_stop_the_tries() {
    let reaction = each_minute(EachTry::ReopenSession, false);
    let mut bench = Bench::busy(traffic(&[app(9, reaction)]));
    watch(&mut bench, 69);
    assert_eq!(confirm_release(&mut bench, 2), ["opens"]);
    // For this cause, the phone asks no more by itself.
    let refusal = EstablishmentReject {
        cause: SmCause::OperatorDeterminedBarring,
        back_off: None,
        ..EstablishmentReject::new(SmCause::OperatorDeterminedBarring)
    };
    bench.smf(1, 3, refusal);
    // Without a time, the phone waits 12 minutes (TS 24.501 §6.4.1.4.2), and then the app tries again.
    let found = watch(&mut bench, 69 + 12 * 60 + 1);
    expect(&found, &[(79, "waits 50 after 1"), (789, "opens")]);
}

/// The modem is gone without a word, and the phone comes back with its session. The label begins before that.
#[test]
fn an_app_can_restart_the_modem() {
    let reaction = each_minute(EachTry::RestartModem, true);
    let mut bench = Bench::busy(traffic(&[app(9, reaction)]));
    let restart = [(69, "RestartModem"), (69, "is silent"), (69, "connects")];
    expect(&watch(&mut bench, 69)[3..], &restart);
    register_again(&mut bench, 2);
    assert_eq!(all(bench.protected(registered())), ["opens"]);
    assert_eq!(all(bench.smf_says(1, 2, accept())), ["sends"]);
    expect(
        &watch(&mut bench, 129),
        &[
            (79, "waits 50 after 1"),
            (129, "RestartModem"),
            (129, "is silent"),
            (129, "connects"),
        ],
    );
    // Nobody answers the phone this time, so it restarts in the middle of its registration.
    let found = watch(&mut bench, 189);
    let restarts = found.iter().filter(|(_, did)| did == "RestartModem");
    assert_eq!(restarts.count(), 1, "{found:?}");
    register_again(&mut bench, 3);
    assert_eq!(all(bench.protected(registered())), ["opens"]);
    let request = bench.smf_says(1, 3, accept());
    let packet = request.into_iter().find_map(|did| match did {
        Did::Packet(_, _, packet) => Some(packet),
        _ => None,
    });
    let packet = LoadPacket::decode(&packet.unwrap().octets).unwrap();
    // The next planned burst is due at this moment.
    assert_eq!(answer(&mut bench, &packet), ["is answered", "sends"]);
    let found = watch(&mut bench, 198);
    expect(&found, &[(198, "sends")]);
}

fn busy_core(seconds: u16) -> RegistrationReject {
    RegistrationReject {
        wait: NonZeroU16::new(seconds),
        ..RegistrationReject::new(GmmCause::Congestion)
    }
}

/// A core with too much to do tells the phone to wait for 300 seconds (T3346, TS 24.501 §5.3.9). Only an app that
/// ignores that tries before.
#[test]
fn the_network_can_have_a_restart_wait() {
    for ignores_waits in [false, true] {
        let reaction = each_minute(EachTry::RestartModem, ignores_waits);
        let mut bench = Bench::busy(traffic(&[app(9, reaction)]));
        watch(&mut bench, 69);
        register_again(&mut bench, 2);
        bench.protected(busy_core(300));
        bench.radio(Downlink::Release);
        let found = watch(&mut bench, 368);
        if ignores_waits {
            let tries = found.iter().filter(|(_, did)| did == "IgnoreWait");
            assert_eq!(tries.count(), 1);
            expect(
                &found[..4],
                &[
                    (79, "waits 50 after 1"),
                    (129, "IgnoreWait"),
                    (129, "RestartModem"),
                    (129, "connects"),
                ],
            );
        } else {
            expect(&found, &[(79, "waits 50 after 1")]);
            expect(
                &watch(&mut bench, 369),
                &[(369, "RestartModem"), (369, "connects")],
            );
        }
    }
}

/// The same for an app that only sends again, and a phone that needs a connection for that.
#[test]
fn the_network_can_have_a_burst_wait() {
    for ignores_waits in [false, true] {
        let reaction = each_minute(EachTry::SendAgain, ignores_waits);
        let mut bench = Bench::busy(traffic(&[app(9, reaction)]));
        watch(&mut bench, 20);
        bench.radio(Downlink::Release);
        bench.tell(Command::Ping {
            session: id(1),
            to: HOST,
        });
        bench.protected(ServiceReject {
            cause: GmmCause::Congestion,
            sessions: None,
            wait: NonZeroU16::new(300),
        });
        bench.radio(Downlink::Release);
        let found = watch(&mut bench, 70);
        if ignores_waits {
            expect(&found, &[(69, "IgnoreWait"), (69, "connects")]);
        } else {
            expect(&found, &[]);
            let found = watch(&mut bench, 320);
            assert!(found.contains(&(320, "connects".into())), "{found:?}");
        }
    }
}

/// What the timeline says about the phone or the session counts, and the app does nothing more.
#[test]
fn a_command_ends_the_reaction() {
    for command in [
        Command::Deregister,
        Command::SwitchOff,
        Command::Vanish { keeps_keys: false },
        Command::CloseSession(id(1)),
    ] {
        for each_try in [
            EachTry::SendAgain,
            EachTry::ReopenSession,
            EachTry::RestartModem,
        ] {
            let mut bench = Bench::busy(traffic(&[app(9, each_minute(each_try, true))]));
            // In the middle of the try.
            watch(&mut bench, 69);
            bench.tell(command.clone());
            let found = watch(&mut bench, 400);
            let is_reaction =
                |did: &str| did.starts_with("waits") || did == "RestartModem" || did == "sends";
            let more: Vec<_> = found.iter().filter(|(_, did)| is_reaction(did)).collect();
            assert!(more.is_empty(), "{command:?} {each_try:?}: {more:?}");
        }
    }
}

/// If the network ends the session, the app starts over when it is open again.
#[test]
fn another_end_of_the_session_ends_the_failure() {
    let reaction = each_minute(EachTry::RestartModem, true);
    let mut bench = Bench::busy(traffic(&[app(9, reaction)]));
    watch(&mut bench, 30);
    bench.smf(
        1,
        0,
        ReleaseCommand {
            cause: SmCause::RegularDeactivation,
            back_off: None,
        },
    );
    expect(&watch(&mut bench, 200), &[]);
    bench.open(1, 2, accept());
    expect(&watch(&mut bench, 209), &[(209, "sends")]);
}

/// The network removes the phone, which registers again by itself. That is not what the app did.
#[test]
fn a_new_registration_ends_the_failure() {
    let mut bench = Bench::busy(traffic(&[app(9, each_minute(EachTry::SendAgain, false))]));
    watch(&mut bench, 30);
    bench.protected(NetworkDeregistrationRequest {
        register_again: true,
        access: AccessType::ThreeGpp,
        cause: None,
        wait: None,
    });
    let found = watch(&mut bench, 80);
    assert!(!found.iter().any(|(_, did)| did == "sends"), "{found:?}");
}

/// A phone with two behaviors: 15 seconds after it starts, the app is gone.
fn for_a_while(reaction: Reaction) -> Bench {
    let behavior = |name: &str, lasts: u64, apps: &[App]| Behavior {
        name: name.into(),
        lasts: lasts * 1_000_000_000,
        apps: apps.into(),
        misbehaves: None,
    };
    let habits = Habits {
        plan: Arc::new(Plan {
            behaviors: [
                behavior("work", 200, &[app(9, reaction)]),
                behavior("rest", 200, &[]),
            ]
            .into(),
            parts: vec![Part {
                name: None,
                from: Duration::ZERO,
                spend: [(0, 50), (1, 50)].into(),
            }],
        }),
        key: 5,
        starts_at: Duration::ZERO,
    };
    let mut bench = Bench::registered_with(Config {
        traffic: Some(traffic(&[])),
        habits: Some(habits),
        ..config()
    });
    bench.open(1, 1, accept());
    bench
}

/// When the turn ends, the app stops trying. But the phone gets the session back that the app closed.
#[test]
fn the_end_of_a_turn_ends_the_failure() {
    let mut bench = for_a_while(each_minute(EachTry::ReopenSession, false));
    let mut transaction = 1;
    let mut left_closed = false;
    let mut is_working = false;
    for _ in 0..7000 {
        for did in bench.wait(STEP) {
            if let Did::Reported(Event::Behaves { behavior, .. }) = &did {
                is_working = &**behavior == "work";
            }
            match describe(did).as_deref() {
                Some("closes") => {
                    assert!(is_working);
                    transaction += 1;
                    // The SMF takes its time, so some turns end meanwhile.
                    for _ in 0..15 {
                        bench.wait(SECOND);
                    }
                    left_closed = true;
                    assert_eq!(confirm_release(&mut bench, transaction), ["opens"]);
                    transaction += 1;
                    bench.smf(1, transaction, accept());
                    assert_eq!(bench.phone().data_sessions().count(), 1);
                    break;
                }
                Some("sends") => assert!(is_working),
                _ => {}
            }
        }
    }
    assert!(left_closed);
}

/// A saved phone goes on in the middle of whatever its app does.
#[test]
fn a_saved_phone_goes_on_with_its_tries() {
    for each_try in [
        EachTry::SendAgain,
        EachTry::ReopenSession,
        EachTry::RestartModem,
    ] {
        for at in [5, 12, 25, 69, 75] {
            let run = |is_saved: bool| {
                let mut bench = Bench::busy(traffic(&[app(9, each_minute(each_try, true))]));
                watch(&mut bench, at);
                if is_saved {
                    let saved = serde_json::to_string(&bench.sim).unwrap();
                    bench.sim = serde_json::from_str(&saved).unwrap();
                }
                watch(&mut bench, 300)
            };
            assert_eq!(run(true), run(false), "{each_try:?} at {at}");
        }
    }
}
