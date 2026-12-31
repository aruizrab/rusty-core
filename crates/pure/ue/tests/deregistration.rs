//! Phones that leave the network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use common::{Bench, Did, GNB, KEY_SET, USER, accept, challenge, command, guti};
use rusty_core_codec::{
    nas::{
        AccessType, AuthenticationReject, AuthenticationResponse, DeregistrationAccept,
        DeregistrationRequest, DlNasTransport, GmmCause, InitialMessage, KeySet, Message as Nas,
        MobileIdentity, NasContainer, NetworkDeregistrationAccept, NetworkDeregistrationRequest,
        RegistrationReject, RegistrationRequest, SecurityModeComplete,
    },
    ngap::RrcEstablishmentCause,
    session::SessionType,
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_ue::{Command, Departure, Downlink, Event, Message, Phone, SessionFailure};

/// T3521.
const TIMER: Duration = Duration::from_secs(15);
/// T3502.
const LONG_PAUSE: Duration = Duration::from_mins(12);
/// Longer than any timer of the phone.
const FOREVER: Duration = Duration::from_hours(1);
/// T3540.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(10);
const MOMENT: Duration = Duration::from_nanos(1);

/// A [`MOMENT`] before this time.
fn almost(time: Duration) -> Duration {
    time.checked_sub(MOMENT).unwrap()
}

fn tell(bench: &mut Bench, command: Command) -> Vec<Did> {
    bench.send(USER, Message::Command(command))
}

fn gone(departure: Departure) -> Did {
    Did::Reported(Event::Deregistered(departure))
}

fn unexpected() -> Did {
    Did::Reported(Event::Unexpected { from: GNB })
}

/// What a registered phone says to leave.
fn request(switch_off: bool) -> DeregistrationRequest {
    DeregistrationRequest {
        switch_off,
        access: AccessType::ThreeGpp,
        key_set: KeySet::native(KEY_SET),
        identity: MobileIdentity::Guti(guti()),
    }
}

fn asks(switch_off: bool) -> Did {
    Did::Said(request(switch_off).into())
}

fn removal(register_again: bool, cause: Option<GmmCause>) -> NetworkDeregistrationRequest {
    NetworkDeregistrationRequest {
        register_again,
        access: AccessType::ThreeGpp,
        cause,
        wait: None,
    }
}

fn agrees() -> Did {
    Did::Said(NetworkDeregistrationAccept.into())
}

/// What the phone starts a connection with, if it does so with its keys.
fn start(bench: &mut Bench, did: &[Did]) -> InitialMessage {
    let [Did::Connected(cause, s_tmsi, octets), ..] = did else {
        panic!("no connection but {did:?}");
    };
    assert_eq!(*cause, RrcEstablishmentCause::MoSignalling);
    assert_eq!(*s_tmsi, Some(guti().s_tmsi()));
    bench
        .network
        .as_mut()
        .unwrap()
        .open_initial(octets)
        .unwrap()
}

/// Whether the phone comes back with its keys and its temporary identity when it is told to
/// register, or as one that was never there.
fn has_keys(bench: &mut Bench) -> bool {
    let did = bench.register();
    let [Did::Connected(_, s_tmsi, octets)] = &did[..] else {
        panic!("no connection but {did:?}");
    };
    if s_tmsi.is_some() {
        let first = start(bench, &did);
        assert!(matches!(first, InitialMessage::Registration(_)));
        return true;
    }
    let first = Nas::decode(octets);
    assert!(
        matches!(
            first,
            Ok(Nas::RegistrationRequest(RegistrationRequest {
                identity: MobileIdentity::Suci(_),
                key_set: None,
                ..
            }))
        ),
        "{first:?}"
    );
    false
}

fn open_session() -> Command {
    Command::OpenSession {
        session: "1".parse().unwrap(),
        session_type: SessionType::Ipv4,
        dnn: None,
    }
}

/// TS 24.501 §5.5.2.2.2 and TS 33.501 §6.8.1.1.1.
#[test]
fn leaves_when_the_network_agrees() {
    let mut bench = Bench::registered();
    assert_eq!(tell(&mut bench, Command::Deregister), [asks(false)]);
    assert!(!bench.phone().is_registered());
    assert_eq!(tell(&mut bench, Command::Deregister), [], "it does already");

    assert_eq!(
        bench.protected(DeregistrationAccept),
        [gone(Departure::Wanted)]
    );
    assert_eq!(bench.radio(Downlink::Release), []);
    assert_eq!(bench.wait(FOREVER), [], "no timer is left");
    assert!(has_keys(&mut bench));
}

#[test]
fn a_phone_that_is_switched_off_does_not_wait() {
    let mut bench = Bench::registered();
    assert_eq!(
        tell(&mut bench, Command::SwitchOff),
        [asks(true), gone(Departure::SwitchedOff)]
    );
    assert_eq!(bench.radio(Downlink::Release), []);
    assert_eq!(bench.wait(FOREVER), [], "no timer is left");
    assert!(has_keys(&mut bench));
}

/// TS 24.501 §5.5.2.2.1. The request may be lost, and then the network does not end the
/// connection.
#[test]
fn a_phone_that_is_switched_off_drops_its_connection() {
    for mut bench in [Bench::registered(), Bench::idle()] {
        tell(&mut bench, Command::SwitchOff);
        let nothing = [Did::Reported(Event::NothingToLeave)];
        assert_eq!(tell(&mut bench, Command::SwitchOff), nothing);
        assert_eq!(bench.wait(almost(Duration::from_secs(5))), []);
        assert_eq!(bench.wait(MOMENT), [Did::Left]);
        assert_eq!(bench.wait(FOREVER), []);
    }

    // It is switched on before that.
    let mut bench = Bench::registered();
    tell(&mut bench, Command::SwitchOff);
    let did = bench.register();
    let first = start(&mut bench, &did);
    assert!(matches!(first, InitialMessage::Registration(_)));
    assert!(!bench.wait(Duration::from_secs(5)).contains(&Did::Left));
}

/// It is the message that starts the connection, so it is not ciphered (TS 24.501 §4.4.6).
#[test]
fn a_phone_without_a_connection_makes_one_to_leave() {
    let mut bench = Bench::idle();
    let did = tell(&mut bench, Command::Deregister);
    assert_eq!(did.len(), 1);
    assert_eq!(start(&mut bench, &did), request(false).into());
    let secured = Did::Reported(Event::Secured {
        ciphering: NasAlgorithm::Aes,
    });
    let left = [secured, gone(Departure::Wanted)];
    assert_eq!(bench.protected(DeregistrationAccept), left);

    for answer in [Downlink::Release, Downlink::Reject { wait: None }] {
        let mut bench = Bench::idle();
        let did = tell(&mut bench, Command::SwitchOff);
        assert_eq!(did[1..], [gone(Departure::SwitchedOff)]);
        assert_eq!(start(&mut bench, &did), request(true).into());
        assert_eq!(bench.radio(answer), []);
        assert!(has_keys(&mut bench));
    }
}

/// TS 24.501 §5.5.2.2.6 a.
#[test]
fn a_phone_is_gone_when_its_connection_ends() {
    for idle in [false, true] {
        for end in [Downlink::Release, Downlink::Reject { wait: None }] {
            let mut bench = if idle {
                Bench::idle()
            } else {
                Bench::registered()
            };
            tell(&mut bench, Command::Deregister);
            assert_eq!(bench.radio(end), [gone(Departure::Wanted)]);
            assert_eq!(bench.wait(FOREVER), [], "no timer is left");
        }
    }
}

/// TS 24.501 §5.5.2.2.6 c.
#[test]
fn asks_a_silent_network_four_more_times() {
    let mut bench = Bench::registered();
    tell(&mut bench, Command::Deregister);
    for _ in 0..4 {
        assert_eq!(bench.wait(almost(TIMER)), []);
        assert_eq!(bench.wait(MOMENT), [asks(false)]);
    }
    assert_eq!(bench.wait(almost(TIMER)), []);
    let end = [Did::Left, gone(Departure::Wanted)];
    assert_eq!(bench.wait(MOMENT), end);
    assert_eq!(bench.wait(FOREVER), []);
}

/// The network has not shown that it has the keys, so each request can be read without them.
#[test]
fn asks_again_as_with_the_first_message() {
    let mut bench = Bench::idle();
    tell(&mut bench, Command::Deregister);
    // What the phone said first got lost.
    let again = Did::Repeated(request(false).into());
    assert_eq!(bench.wait(TIMER), [again]);

    // The first message can use up the last count.
    let mut bench = Bench::idle();
    bench.leave_counts(1);
    tell(&mut bench, Command::Deregister);
    let did = bench.wait(TIMER);
    assert!(matches!(did[0], Did::Reported(Event::NotSent(_))));
    assert_eq!(did[1..], [Did::Left, gone(Departure::Wanted)]);
}

#[test]
fn sessions_end_with_the_registration() {
    for (command, says) in [
        (Command::Deregister, vec![asks(false)]),
        (
            Command::SwitchOff,
            vec![asks(true), gone(Departure::SwitchedOff)],
        ),
    ] {
        let mut bench = Bench::registered();
        let did = tell(&mut bench, open_session());
        assert!(matches!(did[..], [Did::Said(Nas::UlNasTransport(_))]));

        let did = tell(&mut bench, command);

        let session = "1".parse().unwrap();
        let reason = SessionFailure::RegistrationEnded;
        let ended = Did::Reported(Event::SessionNotOpened { session, reason });
        assert_eq!(did[0], ended);
        assert_eq!(did[1..], says);
        assert_eq!(bench.phone().data_sessions().count(), 0);
        let reason = SessionFailure::NotConnected;
        let refused = Did::Reported(Event::SessionNotOpened { session, reason });
        assert_eq!(tell(&mut bench, open_session()), [refused]);
    }
}

#[test]
fn a_phone_that_is_not_registered_has_nothing_to_leave() {
    let nothing = [Did::Reported(Event::NothingToLeave)];
    for command in [Command::Deregister, Command::SwitchOff] {
        assert_eq!(tell(&mut Bench::new(), command.clone()), nothing);

        // It was about to try again.
        let mut bench = Bench::registering();
        bench.radio(Downlink::Reject { wait: None });
        assert_eq!(tell(&mut bench, command), nothing);
        assert_eq!(bench.wait(FOREVER), []);
    }
}

/// TS 24.501 §5.5.1.2.7 f.
#[test]
fn a_registration_ends_when_the_phone_leaves() {
    // Before the network can know who the phone is, there is nothing to say.
    for (command, departure) in [
        (Command::Deregister, Departure::Wanted),
        (Command::SwitchOff, Departure::SwitchedOff),
    ] {
        for mut bench in [Bench::registering(), Bench::challenged().0] {
            let did = tell(&mut bench, command.clone());
            assert_eq!(did, [Did::Left, gone(departure)]);
            assert_eq!(bench.wait(FOREVER), [], "no timer is left");
        }
    }

    // It has no temporary identity yet.
    let mut bench = Bench::secured();
    let anonymous = DeregistrationRequest {
        identity: MobileIdentity::Suci("suci-0-999-70-0-0-0-0000000001".parse().unwrap()),
        ..request(false)
    };
    let did = tell(&mut bench, Command::Deregister);
    assert_eq!(did, [Did::Said(anonymous.into())]);
    // This was on its way.
    assert_eq!(bench.protected(accept()), [unexpected()]);
    let left = [gone(Departure::Wanted)];
    assert_eq!(bench.protected(DeregistrationAccept), left);

    // A phone that was registered before still has to tell the network.
    let mut bench = Bench::idle();
    bench.register();
    let did = tell(&mut bench, Command::Deregister);
    assert_eq!(did[0], Did::Left);
    assert_eq!(start(&mut bench, &did[1..]), request(false).into());
}

#[test]
fn a_leaving_phone_can_change_its_mind() {
    let mut bench = Bench::registered();
    tell(&mut bench, Command::Deregister);
    let did = bench.register();
    assert_eq!(did[0], Did::Left);
    let first = start(&mut bench, &did[1..]);
    assert!(matches!(first, InitialMessage::Registration(_)));

    // Switched off after all, on the connection that it has or on a new one.
    let mut bench = Bench::registered();
    tell(&mut bench, Command::Deregister);
    let off = [asks(true), gone(Departure::SwitchedOff)];
    assert_eq!(tell(&mut bench, Command::SwitchOff), off);
    let mut bench = Bench::idle();
    tell(&mut bench, Command::Deregister);
    let did = tell(&mut bench, Command::SwitchOff);
    assert_eq!(did[0], Did::Left);
    assert_eq!(start(&mut bench, &did[1..]), request(true).into());
    assert_eq!(bench.wait(FOREVER), [Did::Left]);
}

/// TS 24.501 §5.5.2.2.6 e.
#[test]
fn answers_the_network_while_it_waits() {
    let (challenge, expected) = challenge(2);
    let mut bench = Bench::registered();
    tell(&mut bench, Command::Deregister);
    let challenge = rusty_core_codec::nas::AuthenticationRequest {
        key_set: KeySet::native(KEY_SET + 1).unwrap(),
        ..challenge
    };
    let res_star = expected.res_star;
    let answered = [
        Did::Said(AuthenticationResponse::ResStar(res_star).into()),
        Did::Reported(Event::NetworkAuthenticated),
    ];
    assert_eq!(bench.protected(challenge), answered);
    bench.network = Some(expected.security(NasAlgorithm::Aes));
    let new_keys = rusty_core_codec::nas::SecurityModeCommand {
        key_set: KeySet::native(KEY_SET + 1).unwrap(),
        ..command(NasAlgorithm::Aes)
    };
    let did = bench.protected(new_keys);
    let complete = SecurityModeComplete { container: None };
    assert_eq!(did[0], Did::Said(complete.into()));

    // The answer about a session comes too late.
    let late = DlNasTransport {
        session: "1".parse().unwrap(),
        payload: NasContainer(vec![0x2E, 1, 1, 0xD1]),
        cause: None,
        back_off: None,
    };
    assert_eq!(bench.protected(late), [unexpected()]);

    let did = bench.wait(TIMER);
    let asks = DeregistrationRequest {
        key_set: KeySet::native(KEY_SET + 1),
        ..request(false)
    };
    assert_eq!(did, [Did::Said(asks.into())]);
    let left = [gone(Departure::Wanted)];
    assert_eq!(bench.protected(DeregistrationAccept), left);
}

#[test]
fn a_leaving_phone_does_not_trust_every_network() {
    let mut bench = Bench::registered();
    tell(&mut bench, Command::Deregister);
    let untrusted = [Did::Reported(Event::Untrusted)];
    assert_eq!(bench.plain(DeregistrationAccept), untrusted);
    let rejected = [gone(Departure::AuthenticationRejected)];
    assert_eq!(bench.protected(AuthenticationReject::default()), rejected);
    assert!(!has_keys(&mut bench));

    // Challenges with a wrong key.
    let mut bench = Bench::registered();
    tell(&mut bench, Command::Deregister);
    let mut did = Vec::new();
    for _ in 0..3 {
        let (mut challenge, _) = common::challenge_with(9, 2, [0x80, 0]);
        challenge.key_set = KeySet::native(KEY_SET + 1).unwrap();
        did = bench.protected(challenge);
    }
    assert_eq!(did[2..], [Did::Left, gone(Departure::Wanted)]);
    assert_eq!(bench.wait(FOREVER), []);

    // One of them, and then nothing.
    let mut bench = Bench::registered();
    tell(&mut bench, Command::Deregister);
    let (mut challenge, _) = common::challenge_with(9, 2, [0x80, 0]);
    challenge.key_set = KeySet::native(KEY_SET + 1).unwrap();
    bench.protected(challenge);
    assert_eq!(bench.wait(TIMER), [Did::Left, gone(Departure::Wanted)]);
}

/// Before anything is protected, the phone believes this (TS 24.501 §4.4.4.2 f). It never
/// believes it if it did not ask.
#[test]
fn takes_an_accept_without_protection_only_if_it_asked() {
    let mut bench = Bench::idle();
    tell(&mut bench, Command::Deregister);
    let left = [gone(Departure::Wanted)];
    assert_eq!(bench.plain(DeregistrationAccept), left);

    let untrusted = [Did::Reported(Event::Untrusted)];
    assert_eq!(Bench::registering().plain(DeregistrationAccept), untrusted);
    let mut bench = Bench::registered();
    assert_eq!(bench.plain(removal(false, None)), untrusted);
    assert!(bench.phone().is_registered());
}

/// TS 24.501 §5.5.2.3.2.
#[test]
fn the_cause_decides_what_follows_a_removal() {
    for (cause, has_kept) in [
        (GmmCause::IllegalUe, false),
        (GmmCause::IllegalMe, false),
        (GmmCause::ServicesNotAllowed, false),
        (GmmCause::PlmnNotAllowed, false),
        (GmmCause::TrackingAreaNotAllowed, false),
        (GmmCause::RoamingNotAllowed, false),
        (GmmCause::NoSuitableCells, false),
        (GmmCause::N1ModeNotAllowed, false),
        (GmmCause::NoNetworkSlicesAvailable, true),
    ] {
        let mut bench = Bench::registered();
        let removed = [agrees(), gone(Departure::Removed(Some(cause)))];
        assert_eq!(bench.protected(removal(false, Some(cause))), removed);
        assert_eq!(bench.radio(Downlink::Release), []);
        assert_eq!(bench.wait(FOREVER), [], "{cause:?}");
        assert_eq!(has_keys(&mut bench), has_kept, "{cause:?}");
    }

    // The others are faults, after which the phone tries again later (TS 24.501 §5.5.2.3.4 b).
    for cause in [None, Some(GmmCause::Congestion)] {
        let mut bench = Bench::registered();
        let after = LONG_PAUSE;
        let removed = [
            agrees(),
            gone(Departure::Removed(cause)),
            Did::Reported(Event::WillRetry { after }),
        ];
        assert_eq!(bench.protected(removal(false, cause)), removed);
        assert_eq!(bench.radio(Downlink::Release), []);
        assert_eq!(bench.wait(almost(after)), []);
        let did = bench.wait(MOMENT);
        assert!(matches!(did[..], [Did::Connected(_, None, _)]), "{did:?}");
    }
}

#[test]
fn registers_again_if_the_network_wants_that() {
    // The cause does not count.
    let wish = removal(true, Some(GmmCause::IllegalUe));
    let mut bench = Bench::registered();
    let leaves = [agrees(), gone(Departure::ToRegisterAgain)];
    assert_eq!(bench.protected(wish), leaves);
    assert!(!bench.phone().is_registered());
    assert_eq!(
        bench.wait(almost(RELEASE_TIMEOUT)),
        [],
        "not before the connection ends"
    );
    let did = bench.radio(Downlink::Release);
    let first = start(&mut bench, &did);
    assert!(matches!(first, InitialMessage::Registration(_)));

    // Unless its user does not want that.
    let mut bench = Bench::registered();
    bench.protected(wish);
    let nothing = [Did::Reported(Event::NothingToLeave)];
    assert_eq!(tell(&mut bench, Command::Deregister), nothing);
    assert_eq!(bench.radio(Downlink::Release), []);
}

/// The message that ends the connection can be lost.
#[test]
fn registers_again_although_it_missed_the_end_of_the_connection() {
    let told = || {
        let mut bench = Bench::registered();
        bench.protected(removal(true, None));
        bench
    };
    let mut bench = told();
    assert_eq!(bench.wait(almost(RELEASE_TIMEOUT)), []);
    let did = bench.wait(MOMENT);
    assert!(
        matches!(did[..], [Did::Left, Did::Connected(..)]),
        "{did:?}"
    );

    // The gNB had none.
    let mut bench = told();
    let did = bench.radio(Downlink::Reject { wait: None });
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");

    // The timer stops when the connection ends, also because the user registers the phone.
    let mut bench = told();
    bench.radio(Downlink::Release);
    assert!(!bench.wait(RELEASE_TIMEOUT).contains(&Did::Left));
    let mut bench = told();
    bench.register();
    assert!(!bench.wait(RELEASE_TIMEOUT).contains(&Did::Left));

    // It ends the connection too if it should not register any more.
    let mut bench = told();
    tell(&mut bench, Command::Deregister);
    assert_eq!(bench.wait(RELEASE_TIMEOUT), [Did::Left]);
    assert_eq!(bench.wait(FOREVER), []);
}

/// TS 24.501 §5.3.1.3 a, g and k.
#[test]
fn ends_the_connection_if_the_network_does_not() {
    let leaves = |mut bench: Bench, message: Nas| {
        bench.protected(message);
        assert_eq!(bench.wait(almost(RELEASE_TIMEOUT)), []);
        assert_eq!(bench.wait(MOMENT), [Did::Left]);
    };
    let leaving = || {
        let mut bench = Bench::registered();
        tell(&mut bench, Command::Deregister);
        bench
    };
    let not_allowed = Some(GmmCause::ServicesNotAllowed);
    leaves(leaving(), DeregistrationAccept.into());
    leaves(leaving(), AuthenticationReject::default().into());
    leaves(leaving(), removal(true, None).into());
    leaves(leaving(), removal(false, not_allowed).into());
    leaves(Bench::registered(), removal(false, not_allowed).into());
    leaves(Bench::registered(), AuthenticationReject::default().into());
    leaves(Bench::secured(), AuthenticationReject::default().into());
    let reject = RegistrationReject::new(GmmCause::IllegalUe);
    leaves(Bench::secured(), reject.clone().into());

    // Not a connection that has ended, or that a new one has replaced.
    let mut bench = Bench::secured();
    bench.protected(reject);
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(FOREVER), []);
    let mut bench = Bench::secured();
    let did = bench.protected(RegistrationReject::new(GmmCause::Congestion));
    assert_eq!(did.len(), 2);
    let did = bench.wait(RELEASE_TIMEOUT);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
}

/// TS 24.501 §5.5.2.2.6 d.
#[test]
fn both_sides_can_end_the_registration_at_once() {
    for (register_again, departure, has_kept) in [
        (true, Departure::Wanted, true),
        (
            false,
            Departure::Removed(Some(GmmCause::ServicesNotAllowed)),
            false,
        ),
    ] {
        let mut bench = Bench::registered();
        tell(&mut bench, Command::Deregister);
        let request = removal(register_again, Some(GmmCause::ServicesNotAllowed));
        assert_eq!(bench.protected(request), [agrees(), gone(departure)]);
        assert_eq!(bench.radio(Downlink::Release), []);
        assert_eq!(bench.wait(FOREVER), []);
        assert_eq!(has_keys(&mut bench), has_kept);
    }

    let mut bench = Bench::registered();
    tell(&mut bench, Command::SwitchOff);
    let late = bench.protected(removal(false, None));
    assert_eq!(late, [unexpected()]);
}

/// TS 24.501 §5.5.1.2.7 g.
#[test]
fn a_registration_goes_on_although_the_network_wants_the_phone_to_leave() {
    let mut bench = Bench::secured();
    assert_eq!(bench.protected(removal(false, None)), [unexpected()]);
    bench.protected(accept());
    assert!(bench.phone().is_registered());
}

/// The phone is not registered on the other access.
#[test]
fn ignores_a_removal_from_another_access() {
    let mut bench = Bench::registered();
    let other = NetworkDeregistrationRequest {
        access: AccessType::NonThreeGpp,
        ..removal(false, None)
    };
    let did = bench.protected(other);
    assert_eq!(did.last(), Some(&unexpected()));
    assert!(bench.phone().is_registered());
}

/// A phone that uses up its last count cannot ask, or cannot ask again.
#[test]
fn leaves_without_a_word_when_no_count_is_left() {
    for (idle, left, says) in [
        (false, 0, vec![]),
        (true, 0, vec![]),
        (false, 1, vec![asks(false)]),
    ] {
        let mut bench = if idle {
            Bench::idle()
        } else {
            Bench::registered()
        };
        bench.leave_counts(left);
        let mut did = tell(&mut bench, Command::Deregister);
        if left > 0 {
            assert_eq!(did, says);
            did = bench.wait(TIMER);
        }
        assert_eq!(did.last(), Some(&gone(Departure::Wanted)));
        assert_eq!(did.contains(&Did::Left), !idle);
        assert_eq!(bench.wait(FOREVER), []);
    }
}

#[test]
fn a_saved_phone_leaves_as_if_nothing_happened() {
    let mut bench = Bench::registered();
    tell(&mut bench, Command::Deregister);
    let saved = serde_json::to_string(bench.phone()).unwrap();
    let restored: Phone = serde_json::from_str(&saved).unwrap();
    assert_eq!(format!("{restored:?}"), format!("{:?}", bench.phone()));
}
