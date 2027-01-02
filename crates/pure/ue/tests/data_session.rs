//! The data sessions of a phone against a scripted network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use common::{
    Bench, Did, GNB, KEY_SET, UPDATED, USER, accept as registration_accept, accept_update, guti,
    updates,
};
use rusty_core_codec::{
    nas::{
        self, AccessType, AuthenticationReject, DlNasTransport, GmmCause, InitialMessage, KeySet,
        Message as Nas, NasContainer, NetworkDeregistrationRequest, Pdu, RegistrationReject,
        RequestType, ServiceAccept, ServiceReject, ServiceRequest, ServiceType, Timer as BackOff,
        UlNasTransport,
        sm::{
            self, Body, Direction, EstablishmentAccept, EstablishmentReject, EstablishmentRequest,
            Fault, FlowChange, FlowDescription, FlowParameters, Matches, ModificationCommand,
            ModificationCommandReject, ModificationComplete, PacketFilter, PduAddress, QosRule,
            ReleaseCommand, ReleaseComplete, ReleaseReject, ReleaseRequest, RuleChange, SmCause,
            Status, Transaction,
        },
    },
    ngap::RrcEstablishmentCause,
    session::{Ambr, BitRate, FiveQi, FlowRates, SessionType, SscMode},
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_sim::Sim;
use rusty_core_types::{Dnn, PduSessionId, Qfi, collections::BTreeSet};
use rusty_core_ue::{
    Command, DataSession, Departure, Downlink, Event, Failure, Message, Phone, SessionEnd,
    SessionFailure,
};

/// T3580 and T3582.
const TIMER: Duration = Duration::from_secs(16);
const MOMENT: Duration = Duration::from_nanos(1);
/// How long a phone waits after some refusals if the network says no time.
const LONG: Duration = Duration::from_mins(12);
const T3540: Duration = Duration::from_secs(10);
/// Not long enough for T3512, after which the phone says that it is still there.
const NEARLY_T3512: Duration = Duration::from_mins(53);
/// Longer than any time in these tests.
const FOREVER: Duration = Duration::from_hours(100);
const NOTHING: [Did; 0] = [];
const NONE: [u8; 0] = [];

fn id(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}

fn dnn(name: &str) -> Dnn {
    name.parse().unwrap()
}

fn unexpected() -> Did {
    Did::Reported(Event::Unexpected { from: GNB })
}

fn not_opened(session: u8, reason: SessionFailure) -> Did {
    let session = id(session);
    Did::Reported(Event::SessionNotOpened { session, reason })
}

fn not_closed(session: u8, reason: SessionFailure) -> Did {
    let session = id(session);
    Did::Reported(Event::SessionNotClosed { session, reason })
}

fn released(session: u8, cause: SmCause) -> Did {
    Did::Reported(Event::SessionClosed {
        session: id(session),
        reason: SessionEnd::Released(cause),
    })
}

fn dropped(session: u8, reason: SessionFailure) -> Did {
    Did::Reported(Event::SessionClosed {
        session: id(session),
        reason: SessionEnd::Dropped(reason),
    })
}

/// What the phone did before it said that it will ask for this session again.
fn before_planning(did: &[Did], session: u8) -> &[Did] {
    let [did @ .., last] = did else {
        panic!("did nothing");
    };
    asks_again_after(last, session);
    did
}

/// How long the phone will wait before it asks for this session again.
fn asks_again_after(did: &Did, expected: u8) -> Duration {
    let Did::Reported(Event::WillOpenAgain { session, after }) = did else {
        panic!("does not plan to ask again: {did:?}");
    };
    assert_eq!(*session, id(expected));
    *after
}

fn withdrawn(session: u8) -> [Did; 1] {
    [not_opened(session, SessionFailure::Withdrawn)]
}

fn reported(session: u8, cause: SmCause) -> Did {
    let session = id(session);
    Did::Reported(Event::ReportedBySmf { session, cause })
}

/// A session message. The transaction 0 is that of the network.
fn message(session: u8, number: u8, body: impl Into<Body>) -> sm::Message {
    sm::Message {
        session: Some(id(session)),
        transaction: Transaction::new(number),
        body: body.into(),
    }
}

/// The phone sent this about a session, without asking for a new one.
fn said(session: u8, number: u8, body: impl Into<Body>) -> Did {
    let payload = message(session, number, body).encode().unwrap();
    let transport = UlNasTransport {
        session: id(session),
        payload: NasContainer(payload),
        request: None,
        slice: None,
        dnn: None,
    };
    Did::Said(transport.into())
}

/// The phone asked for a session of IPv4 packets.
fn asked(session: u8, number: u8, dnn: Option<Dnn>) -> Did {
    asked_for(SessionType::Ipv4, session, number, dnn)
}

fn asked_for(session_type: SessionType, session: u8, number: u8, dnn: Option<Dnn>) -> Did {
    let request = EstablishmentRequest {
        session_type: Some(session_type),
        ..EstablishmentRequest::default()
    };
    let transport = UlNasTransport {
        session: id(session),
        payload: NasContainer(message(session, number, request).encode().unwrap()),
        request: Some(RequestType::Initial),
        slice: None,
        dnn,
    };
    Did::Said(transport.into())
}

/// The phone asked to release a session.
fn asked_to_close(session: u8, number: u8) -> Did {
    asked_to_release(session, number, SmCause::RegularDeactivation)
}

fn asked_to_release(session: u8, number: u8, cause: SmCause) -> Did {
    let cause = Some(cause);
    said(session, number, ReleaseRequest { cause })
}

fn told(session: u8, number: u8, cause: SmCause) -> Did {
    said(session, number, Status { cause })
}

fn completed(session: u8, number: u8) -> Did {
    said(session, number, ReleaseComplete::default())
}

/// The network offers a session of IPv4 packets.
fn accept() -> EstablishmentAccept {
    let rate = |bits| BitRate::new(bits).unwrap();
    EstablishmentAccept {
        session_type: SessionType::Ipv4,
        ssc_mode: SscMode::Mode1,
        qos_rules: vec![QosRule {
            id: 1,
            default: true,
            filters: vec![PacketFilter {
                id: 0,
                direction: Direction::Both,
                matches: Matches::All,
            }],
            precedence: 255,
            flow: Qfi::new(1).unwrap(),
        }],
        ambr: Ambr {
            downlink: rate(2_000_000),
            uplink: rate(1_000_000),
        },
        cause: None,
        address: Some(PduAddress::V4([10, 0, 0, 1].into())),
        slice: Some("1".parse().unwrap()),
        flows: vec![FlowDescription {
            flow: Qfi::new(1).unwrap(),
            five_qi: FiveQi::new(9).unwrap(),
            rates: None,
        }],
        dnn: Some(dnn("internet")),
    }
}

fn opened(session: u8, accept: &EstablishmentAccept) -> Did {
    Did::Reported(Event::SessionOpened {
        session: id(session),
        session_type: accept.session_type,
        address: accept.address,
        dnn: accept.dnn.clone(),
    })
}

const fn reject(cause: SmCause) -> EstablishmentReject {
    EstablishmentReject::new(cause)
}

const fn release(cause: SmCause) -> ReleaseCommand {
    ReleaseCommand {
        cause,
        back_off: None,
    }
}

impl Bench {
    fn tell(&mut self, command: Command) -> Vec<Did> {
        self.send(USER, Message::Command(command))
    }

    fn ask_for(&mut self, session: u8, dnn: Option<Dnn>) -> Vec<Did> {
        self.tell(Command::OpenSession {
            session: id(session),
            session_type: SessionType::Ipv4,
            dnn,
        })
    }

    fn ask(&mut self, session: u8) -> Vec<Did> {
        self.ask_for(session, None)
    }

    fn close(&mut self, session: u8) -> Vec<Did> {
        self.tell(Command::CloseSession(id(session)))
    }

    /// The network sends octets about a session.
    fn session_octets(&mut self, session: u8, octets: Vec<u8>) -> Vec<Did> {
        self.protected(DlNasTransport {
            session: id(session),
            payload: NasContainer(octets),
            cause: None,
            back_off: None,
        })
    }

    /// The SMF sends a message about a session.
    fn smf(&mut self, session: u8, number: u8, body: impl Into<Body>) -> Vec<Did> {
        self.session_octets(session, message(session, number, body).encode().unwrap())
    }

    /// The AMF sends a message of the phone back.
    fn returns(&mut self, did: &[Did], cause: GmmCause, back_off: Option<BackOff>) -> Vec<Did> {
        let [Did::Said(Nas::UlNasTransport(transport))] = did else {
            panic!("the phone did not ask for anything: {did:?}")
        };
        self.protected(DlNasTransport {
            session: transport.session,
            payload: transport.payload.clone(),
            cause: Some(cause),
            back_off,
        })
    }

    /// A phone with session 1 open, which took transaction 1.
    fn open() -> Self {
        let mut bench = Self::registered();
        assert_eq!(bench.ask(1), [asked(1, 1, None)]);
        assert_eq!(bench.smf(1, 1, accept()), [opened(1, &accept())]);
        bench
    }

    /// A phone that is closing session 1 in transaction 2.
    fn closing() -> Self {
        let mut bench = Self::open();
        assert_eq!(bench.close(1), [asked_to_close(1, 2)]);
        bench
    }

    /// The numbers of the open sessions.
    fn sessions(&self) -> Vec<u8> {
        let sessions = self.phone().data_sessions();
        sessions.map(|(id, _)| id.get()).collect()
    }

    fn session(&self) -> &DataSession {
        self.phone().data_sessions().next().unwrap().1
    }
}

#[test]
fn opens_a_session_and_uses_what_the_network_gives() {
    let mut bench = Bench::registered();
    let internet = || Some(dnn("internet"));
    assert_eq!(bench.ask_for(5, internet()), [asked(5, 1, internet())]);
    assert_eq!(bench.sessions(), NONE);

    let accept = accept();
    assert_eq!(bench.smf(5, 1, accept.clone()), [opened(5, &accept)]);
    assert_eq!(bench.sessions(), [5]);
    let expected = DataSession {
        session_type: accept.session_type,
        ssc_mode: accept.ssc_mode,
        address: accept.address,
        dnn: accept.dnn,
        slice: accept.slice,
        qos_rules: accept.qos_rules,
        flows: accept.flows,
        ambr: accept.ambr,
    };
    assert_eq!(bench.session(), &expected);
    assert_eq!(bench.wait(FOREVER), NOTHING);
}

#[test]
fn every_type_needs_its_address() {
    let v4 = PduAddress::V4([10, 0, 0, 1].into());
    let v6 = PduAddress::V6([1; 8]);
    let both = PduAddress::V4v6([10, 0, 0, 1].into(), [1; 8]);
    let addresses = [None, Some(v4), Some(v6), Some(both)];
    let cases = [
        (SessionType::Ipv4, &addresses[1..2]),
        (SessionType::Ipv6, &addresses[2..3]),
        (SessionType::Ipv4v6, &addresses[3..]),
        (SessionType::Ethernet, &addresses[..]),
        (SessionType::Unstructured, &addresses[..]),
    ];
    for (session_type, fitting) in cases {
        for address in addresses {
            let mut bench = Bench::registered();
            let did = bench.tell(Command::OpenSession {
                session: id(1),
                session_type,
                dnn: None,
            });
            assert_eq!(did, [asked_for(session_type, 1, 1, None)]);
            let mut accept = EstablishmentAccept {
                session_type,
                address,
                ..accept()
            };
            if session_type == SessionType::Unstructured {
                accept.qos_rules[0].filters.clear();
            }
            let did = bench.smf(1, 1, accept.clone());
            if fitting.contains(&address) {
                assert_eq!(did, [opened(1, &accept)]);
            } else {
                let cause = SmCause::SemanticallyIncorrectMessage;
                assert_eq!(did, [told(1, 1, cause), unexpected()]);
                // It still waits for a good answer.
                assert_eq!(bench.wait(TIMER).len(), 1);
            }
        }
    }
}

#[test]
fn takes_another_type_than_it_asked_for() {
    let mut bench = Bench::registered();
    bench.tell(Command::OpenSession {
        session: id(1),
        session_type: SessionType::Ipv4v6,
        dnn: None,
    });
    let accept = EstablishmentAccept {
        cause: Some(SmCause::OnlyIpv4Allowed),
        ..accept()
    };
    assert_eq!(bench.smf(1, 1, accept.clone()), [opened(1, &accept)]);
    assert_eq!(bench.session().session_type, SessionType::Ipv4);
}

#[test]
fn reports_why_the_network_refused() {
    for cause in [SmCause::ReactivationRequested, SmCause::NetworkFailure] {
        let mut bench = Bench::registered();
        bench.ask(1);
        let refused = not_opened(1, SessionFailure::Rejected(cause));
        let did = bench.smf(1, 1, reject(cause));
        assert_eq!(before_planning(&did, 1), [refused]);
        assert_eq!(bench.sessions(), NONE);
        assert_eq!(bench.close(1), withdrawn(1));
        assert_eq!(bench.wait(FOREVER), NOTHING);
        // The number is free again.
        assert_eq!(bench.ask(1), [asked(1, 2, None)]);
    }
}

/// Lets a phone ask for a session in `internet` that `cause` refuses with `back_off`, and
/// says for how long it may then not ask for `other`.
fn wait_after(cause: SmCause, back_off: Option<BackOff>, other: Option<&Dnn>) -> Option<Duration> {
    let mut bench = Bench::registered();
    bench.ask_for(1, Some(dnn("internet")));
    let refusal = EstablishmentReject {
        back_off,
        ..reject(cause)
    };
    bench.smf(1, 1, refusal);
    measure(&mut bench, other)
}

/// How long the phone may not ask for a data network, or `None` if that does not end.
fn measure(bench: &mut Bench, other: Option<&Dnn>) -> Option<Duration> {
    let must_wait = not_opened(9, SessionFailure::MustWait);
    let waits = |bench: &mut Bench| {
        let did = bench.ask_for(9, other.cloned());
        if did[0] != must_wait {
            assert!(matches!(did[..], [Did::Said(_)]), "{did:?}");
            return false;
        }
        // Once the time is over, it would ask by itself.
        if did.len() > 1 {
            assert_eq!(before_planning(&did, 9).len(), 1);
            bench.close(9);
        }
        true
    };
    if !waits(bench) {
        return Some(Duration::ZERO);
    }
    for wait in [Duration::from_secs(60), LONG] {
        let so_far = Duration::from_nanos(bench.sim.now().as_nanos());
        if so_far < wait {
            bench.wait(wait.checked_sub(MOMENT + so_far).unwrap());
            assert!(waits(bench), "the wait ended before {wait:?}");
            bench.wait(MOMENT);
            if !waits(bench) {
                return Some(wait);
            }
        }
    }
    bench.wait(FOREVER);
    assert!(waits(bench), "the wait has an unknown length");
    None
}

#[test]
fn waits_after_a_refusal() {
    use SmCause as Cause;
    let internet = || Some(dnn("internet"));
    let none = Some(Duration::ZERO);
    let minute = Some(Duration::from_mins(1));
    let sixty = Some(BackOff::Seconds(60));
    let long = Some(LONG);

    for (cause, without_a_time, with_a_time, for_others) in [
        (Cause::InsufficientResources, none, minute, none),
        (Cause::InsufficientSliceAndDnnResources, none, minute, none),
        (Cause::InsufficientSliceResources, none, minute, minute),
        (Cause::NetworkFailure, none, minute, none),
        (
            Cause::UserAuthenticationOrAuthorizationFailed,
            none,
            minute,
            none,
        ),
        (Cause::OperatorDeterminedBarring, long, minute, none),
        (Cause::MissingOrUnknownDnn, long, minute, none),
        (Cause::ServiceOptionNotSupported, long, minute, none),
        (
            Cause::RequestedServiceOptionNotSubscribed,
            long,
            minute,
            none,
        ),
        (Cause::MissingOrUnknownDnnInSlice, long, minute, none),
        // The time does not count for these.
        (Cause::UnknownPduSessionType, none, none, none),
        (Cause::ReactivationRequested, none, none, none),
        (Cause::OnlyIpv4Allowed, none, none, none),
        (Cause::OnlyIpv6Allowed, none, none, none),
        (Cause::OnlyIpv4v6Allowed, none, none, none),
        (Cause::OnlyUnstructuredAllowed, none, none, none),
        (Cause::OnlyEthernetAllowed, none, none, none),
        (Cause::NotSupportedSscMode, none, none, none),
        (Cause::UasServicesNotAllowed, none, none, none),
    ] {
        let wait = |back_off, other: Option<Dnn>| wait_after(cause, back_off, other.as_ref());
        assert_eq!(wait(None, internet()), without_a_time, "{cause:?}");
        assert_eq!(wait(sixty, internet()), with_a_time, "{cause:?}");
        for other in [None, Some(dnn("ims"))] {
            assert_eq!(wait(sixty, other), for_others, "{cause:?}");
        }
        assert_eq!(wait(Some(BackOff::Seconds(0)), internet()), none);
        let forever = if with_a_time == none { none } else { None };
        assert_eq!(wait(Some(BackOff::Deactivated), internet()), forever);
    }
}

#[test]
fn a_newer_wait_replaces_an_older_one() {
    let refused = |back_off| EstablishmentReject {
        back_off: Some(back_off),
        ..reject(SmCause::InsufficientResources)
    };
    let two = || {
        let mut bench = Bench::registered();
        bench.ask(1);
        bench.ask(2);
        bench.smf(1, 1, refused(BackOff::Deactivated));
        bench
    };
    let mut bench = two();
    bench.smf(2, 2, refused(BackOff::Seconds(60)));
    assert_eq!(measure(&mut bench, None), Some(Duration::from_mins(1)));
    let mut bench = two();
    bench.smf(2, 2, refused(BackOff::Seconds(0)));
    assert_eq!(measure(&mut bench, None), Some(Duration::ZERO));
}

#[test]
fn a_wait_outlasts_the_registration() {
    let mut bench = Bench::registered();
    bench.ask(1);
    let refusal = EstablishmentReject {
        back_off: Some(BackOff::Deactivated),
        ..reject(SmCause::InsufficientResources)
    };
    bench.smf(1, 1, refusal);
    bench.register();
    bench.protected(registration_accept());
    assert!(bench.phone().is_registered());
    assert_eq!(bench.ask(1), [not_opened(1, SessionFailure::MustWait)]);
}

/// The waits are our choice (TS 24.501 §6.2.7).
#[test]
fn asks_again_after_longer_and_longer_waits() {
    let mut bench = Bench::registered();
    let name = || Some(dnn("internet"));
    let refusal = || reject(SmCause::InsufficientResources);
    let refused = not_opened(1, SessionFailure::Rejected(SmCause::InsufficientResources));
    bench.ask_for(1, name());
    for (number, longest) in (1..).zip([10, 20, 40, 80, 160, 320, 600, 600, 600]) {
        let did = bench.smf(1, number, refusal());
        assert_eq!(did[0], refused);
        let after = asks_again_after(&did[1], 1);
        let longest = Duration::from_secs(longest);
        assert!((longest / 2..=longest).contains(&after), "{after:?}");
        assert_eq!(bench.wait(after.saturating_sub(MOMENT)), NOTHING);
        // It wants the same as before.
        assert_eq!(bench.wait(MOMENT), [asked(1, number + 1, name())]);
    }
    // A success ends that, and the next failure starts with a short wait.
    assert_eq!(bench.smf(1, 10, accept()), [opened(1, &accept())]);
    assert_eq!(bench.wait(FOREVER), NOTHING);
    let did = bench.smf(1, 0, release(SmCause::NetworkFailure));
    let after = asks_again_after(did.last().unwrap(), 1);
    assert!(after <= Duration::from_secs(10), "{after:?}");
    assert_eq!(bench.wait(after), [asked(1, 11, name())]);
}

/// So that a core that comes back does not hear from all phones at the same moment.
#[test]
fn phones_do_not_ask_again_all_at_once() {
    let mut bench = Bench::registered();
    let mut waits = BTreeSet::new();
    for number in 1..=10 {
        // A step that opens the session does so at once, and starts the waits anew.
        assert_eq!(bench.ask(1), [asked(1, number, None)]);
        let did = bench.smf(1, number, reject(SmCause::NetworkFailure));
        waits.insert(asks_again_after(&did[1], 1));
    }
    assert_eq!(waits.len(), 10, "{waits:?}");
    let ten = Duration::from_secs(10);
    assert!(waits.iter().all(|wait| *wait <= ten), "{waits:?}");
}

/// A session of another type than the phone asked for does not change what it asks for.
#[test]
fn asks_again_for_the_type_that_it_wanted() {
    let mut bench = Bench::registered();
    bench.tell(Command::OpenSession {
        session: id(1),
        session_type: SessionType::Ipv4v6,
        dnn: None,
    });
    bench.smf(1, 1, accept());
    assert_eq!(bench.session().session_type, SessionType::Ipv4);
    let did = bench.smf(1, 0, release(SmCause::NetworkFailure));
    let after = asks_again_after(did.last().unwrap(), 1);
    let again = asked_for(SessionType::Ipv4v6, 1, 2, None);
    assert_eq!(bench.wait(after), [again]);
}

/// The time that the network says counts first (TS 24.501 §6.2.7).
#[test]
fn does_not_ask_again_before_the_network_allows_it() {
    let minute = Duration::from_mins(1);
    let refusal = |back_off| EstablishmentReject {
        back_off: Some(back_off),
        ..reject(SmCause::InsufficientResources)
    };
    let mut bench = Bench::registered();
    bench.ask(1);
    let did = bench.smf(1, 1, refusal(BackOff::Seconds(60)));
    let after = asks_again_after(&did[1], 1);
    let own = Duration::from_secs(5)..=Duration::from_secs(10);
    assert!(own.contains(&after.saturating_sub(minute)), "{after:?}");
    assert_eq!(bench.wait(after.saturating_sub(MOMENT)), NOTHING);
    assert_eq!(bench.wait(MOMENT), [asked(1, 2, None)]);

    // A step cannot ask earlier, and does not end the plan.
    let did = bench.smf(1, 2, refusal(BackOff::Seconds(60)));
    asks_again_after(&did[1], 1);
    bench.wait(minute / 2);
    let did = bench.ask(1);
    assert_eq!(did[0], not_opened(1, SessionFailure::MustWait));
    let after = asks_again_after(&did[1], 1);
    assert!(own.contains(&after.saturating_sub(minute / 2)), "{after:?}");
    assert_eq!(bench.wait(after), [asked(1, 3, None)]);

    // A phone that comes back before its time is over remembers that it may not ask, and what it wants.
    bench.smf(1, 3, refusal(BackOff::Seconds(60)));
    bench.register();
    bench.protected(registration_accept());
    let did = bench.ask(1);
    assert_eq!(did[0], not_opened(1, SessionFailure::MustWait));
    let after = asks_again_after(&did[1], 1);
    assert!(own.contains(&after.saturating_sub(minute)), "{after:?}");
    assert_eq!(bench.wait(after), [asked(1, 4, None)]);

    // It may not ask until the network says so.
    let did = bench.smf(1, 4, refusal(BackOff::Deactivated));
    assert_eq!(did.len(), 1, "{did:?}");
    assert_eq!(bench.wait(FOREVER), NOTHING);

    // Another session of the same data network makes this one wait longer.
    let mut bench = Bench::registered();
    bench.ask(1);
    bench.ask(2);
    let did = bench.smf(1, 1, reject(SmCause::NetworkFailure));
    let first = asks_again_after(&did[1], 1);
    bench.smf(2, 2, refusal(BackOff::Seconds(60)));
    let did = bench.wait(first);
    assert_eq!(did[0], not_opened(1, SessionFailure::MustWait));
    let second = asks_again_after(&did[1], 1);
    assert!(first + second > minute, "{second:?}");
}

/// The network says that the phone may not have the session, or closed it on purpose.
#[test]
fn does_not_ask_again_for_what_it_may_not_have() {
    for cause in [
        SmCause::MissingOrUnknownDnn,
        SmCause::UserAuthenticationOrAuthorizationFailed,
        SmCause::RequestedServiceOptionNotSubscribed,
        SmCause::OnlyIpv6Allowed,
    ] {
        let mut bench = Bench::registered();
        bench.ask(1);
        let refused = not_opened(1, SessionFailure::Rejected(cause));
        assert_eq!(bench.smf(1, 1, reject(cause)), [refused]);
        assert_eq!(bench.wait(FOREVER), NOTHING);
    }
    let mut bench = Bench::open();
    let cause = SmCause::RegularDeactivation;
    let closed = [completed(1, 0), released(1, cause)];
    assert_eq!(bench.smf(1, 0, release(cause)), closed);
    assert_eq!(bench.wait(FOREVER), NOTHING);
}

/// Whoever uses the phone does not want the session any more.
#[test]
fn does_not_ask_again_once_it_is_told_to_do_something_else() {
    for command in [
        Command::CloseSession(id(1)),
        Command::Deregister,
        Command::SwitchOff,
        Command::Vanish { keeps_keys: false },
        Command::Register,
    ] {
        for lasts in [false, true] {
            let mut bench = Bench::open();
            if !lasts {
                bench.smf(1, 0, release(SmCause::NetworkFailure));
            } else if matches!(command, Command::CloseSession(_)) {
                continue;
            }
            let did = bench.tell(command.clone());
            let plans = |did: &[Did]| {
                did.iter()
                    .any(|did| matches!(did, Did::Reported(Event::WillOpenAgain { .. })))
            };
            assert!(!plans(&did), "{command:?}: {did:?}");
            if matches!(command, Command::Register) {
                bench.protected(registration_accept());
                assert!(bench.phone().is_registered());
            }
            let did = bench.wait(LONG);
            let asks = |did: &Did| matches!(did, Did::Said(Nas::UlNasTransport(_)));
            assert!(
                !plans(&did) && !did.iter().any(asks),
                "{command:?}: {did:?}"
            );
        }
    }
}

/// The time passes also while the phone has no connection, or is not registered.
#[test]
fn asks_again_wherever_it_is_then() {
    let mut bench = Bench::open();
    let did = bench.smf(1, 0, release(SmCause::NetworkFailure));
    let after = asks_again_after(did.last().unwrap(), 1);
    bench.radio(Downlink::Release);
    let did = bench.wait(after);
    service_request(&mut bench, &did);
    let did = bench.protected(service_accept(&[]));
    assert!(did.ends_with(&[asked(1, 2, None)]), "{did:?}");

    let mut bench = Bench::open();
    let did = bench.smf(1, 0, release(SmCause::NetworkFailure));
    let after = asks_again_after(did.last().unwrap(), 1);
    bench.protected(NetworkDeregistrationRequest {
        register_again: true,
        access: AccessType::ThreeGpp,
        wait: None,
        cause: None,
    });
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(after), NOTHING);
    let did = bench.protected(registration_accept());
    assert!(did.ends_with(&[asked(1, 2, None)]), "{did:?}");
}

/// The phone has to register anew, and should have its sessions again then (TS 24.501
/// §5.5.2.3.2).
#[test]
fn asks_again_for_the_sessions_of_an_earlier_registration() {
    let mut bench = Bench::open();
    let did = bench.protected(NetworkDeregistrationRequest {
        register_again: true,
        access: AccessType::ThreeGpp,
        wait: None,
        cause: None,
    });
    let after = asks_again_after(did.last().unwrap(), 1);
    bench.radio(Downlink::Release);
    bench.protected(registration_accept());
    assert_eq!(bench.wait(after), [asked(1, 2, None)]);

    // It is removed for good.
    let mut bench = Bench::open();
    bench.protected(NetworkDeregistrationRequest {
        register_again: false,
        access: AccessType::ThreeGpp,
        wait: None,
        cause: Some(GmmCause::IllegalUe),
    });
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(FOREVER), NOTHING);
}

/// While the network serves the phone nowhere, it could only fail.
#[test]
fn does_not_ask_again_where_the_network_does_not_serve_it() {
    let mut bench = asking();
    bench.protected(refusal(GmmCause::NoSuitableCells));
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(Duration::from_mins(50)), NOTHING);

    // It is refused when it waits already, and T3247 ends that.
    let mut bench = Bench::open();
    let did = bench.smf(1, 0, release(SmCause::NetworkFailure));
    asks_again_after(did.last().unwrap(), 1);
    bench.radio(Downlink::Release);
    let did = bench.ask(2);
    service_request(&mut bench, &did);
    bench.plain(refusal(GmmCause::NoSuitableCells));
    bench.radio(Downlink::Release);
    let did = bench.wait(Duration::from_hours(1));
    let first = did.iter().position(|did| matches!(did, Did::Connected(..)));
    let plans = did[..first.unwrap()].iter();
    let plans = plans.filter(|did| matches!(did, Did::Reported(Event::WillOpenAgain { .. })));
    // One for each session, with a short wait.
    let ten = Duration::from_secs(10);
    let plans: Vec<_> = plans.collect();
    assert_eq!(plans.len(), 2, "{plans:?}");
    assert!(asks_again_after(plans[0], 2) <= ten);
    assert!(asks_again_after(plans[1], 1) <= ten);
}

/// The step that closes the session comes before the phone knows that the session is lost.
#[test]
fn does_not_ask_again_for_a_session_that_it_was_closing() {
    let mut bench = Bench::open();
    bench.radio(Downlink::Release);
    let did = bench.close(1);
    service_request(&mut bench, &did);
    let did = bench.protected(service_accept(&[]));
    let gone = dropped(1, SessionFailure::UnknownToNetwork);
    assert_eq!(did[1..], [SERVED, gone]);
    assert_eq!(bench.wait(NEARLY_T3512), NOTHING);

    // While the phone is asking for it. It does not start another attempt.
    let mut bench = Bench::registered();
    bench.ask(1);
    assert_eq!(bench.close(1), [not_closed(1, SessionFailure::NotOpen)]);
    let did = bench.wait(TIMER * 5);
    assert_eq!(
        *did.last().unwrap(),
        not_opened(1, SessionFailure::NoAnswer)
    );
    assert_eq!(bench.wait(FOREVER), NOTHING);

    // Unless it is told to open it after that.
    let mut bench = Bench::registered();
    bench.ask(1);
    bench.close(1);
    assert_eq!(bench.ask(1), [not_opened(1, SessionFailure::InUse)]);
    let did = bench.wait(TIMER * 5);
    asks_again_after(did.last().unwrap(), 1);
}

/// The network ends the session on purpose, which a phone without a connection does not learn.
#[test]
fn does_not_ask_again_for_what_nobody_wants() {
    for session in [None, Some(id(1)), Some(id(2))] {
        let is_wanted = session == Some(id(2));
        let mut bench = Bench::open();
        bench.radio(Downlink::Release);
        assert_eq!(bench.tell(Command::StopWanting(session)), NOTHING);
        assert_eq!(bench.sessions(), [1]);
        let did = bench.ask(3);
        service_request(&mut bench, &did);
        let did = bench.protected(service_accept(&[]));
        let plans = matches!(did.last(), Some(Did::Reported(Event::WillOpenAgain { .. })));
        assert_eq!(plans, is_wanted, "{session:?}");

        // While it waits.
        let mut bench = Bench::open();
        bench.smf(1, 0, release(SmCause::NetworkFailure));
        let did = bench.tell(Command::StopWanting(session));
        if is_wanted {
            assert_eq!(did, NOTHING);
        } else {
            assert_eq!(did, withdrawn(1));
            assert_eq!(bench.wait(FOREVER), NOTHING);
        }

        // While it registers, after the time has passed.
        let mut bench = Bench::open();
        let did = bench.smf(1, 0, release(SmCause::NetworkFailure));
        let after = asks_again_after(did.last().unwrap(), 1);
        bench.protected(NetworkDeregistrationRequest {
            register_again: true,
            access: AccessType::ThreeGpp,
            wait: None,
            cause: None,
        });
        bench.radio(Downlink::Release);
        bench.wait(after);
        let did = bench.tell(Command::StopWanting(session));
        if !is_wanted {
            assert_eq!(did, withdrawn(1));
        }
        let mut did = bench.protected(registration_accept());
        did.extend(bench.wait(Duration::from_secs(10)));
        assert_eq!(did.contains(&asked(1, 2, None)), is_wanted, "{did:?}");
    }

    // While it asks for a connection. The first request for a session still gets through.
    for session in [None, Some(id(1))] {
        for is_first in [false, true] {
            let mut bench = Bench::registered();
            if is_first {
                bench.radio(Downlink::Release);
                let did = bench.ask(1);
                service_request(&mut bench, &did);
                assert_eq!(bench.tell(Command::StopWanting(session)), NOTHING);
                let did = bench.protected(service_accept(&[]));
                assert!(did.ends_with(&[asked(1, 1, None)]), "{did:?}");
                // It makes no second attempt.
                let refused = SessionFailure::Rejected(SmCause::NetworkFailure);
                let did = bench.smf(1, 1, reject(SmCause::NetworkFailure));
                assert_eq!(did, [not_opened(1, refused)]);
            } else {
                bench.ask(1);
                let did = bench.smf(1, 1, reject(SmCause::NetworkFailure));
                let after = asks_again_after(&did[1], 1);
                bench.radio(Downlink::Release);
                let did = bench.wait(after);
                service_request(&mut bench, &did);
                assert_eq!(bench.tell(Command::StopWanting(session)), withdrawn(1));
                let did = bench.protected(service_accept(&[]));
                assert_eq!(did[1..], [SERVED]);
            }
            assert_eq!(bench.wait(NEARLY_T3512), NOTHING);
        }
    }

    // While the network opens it. It stays unwanted, unless a step opens it once more.
    for (command, is_told_again) in [
        (Command::StopWanting(None), false),
        (Command::StopWanting(Some(id(1))), false),
        (Command::CloseSession(id(1)), false),
        (Command::StopWanting(None), true),
    ] {
        let mut bench = Bench::registered();
        bench.ask(1);
        bench.tell(command);
        assert_eq!(bench.smf(1, 1, accept()), [opened(1, &accept())]);
        if is_told_again {
            assert_eq!(bench.ask(1), [not_opened(1, SessionFailure::InUse)]);
        }
        let did = bench.smf(1, 0, release(SmCause::NetworkFailure));
        assert_eq!(did.len(), if is_told_again { 3 } else { 2 }, "{did:?}");
        if is_told_again {
            asks_again_after(&did[2], 1);
        }
    }
}

/// Before the phone could ask for it even once.
#[test]
fn asks_again_for_what_somebody_wants_once_more() {
    let in_use = [not_opened(1, SessionFailure::InUse)];
    for session in [None, Some(id(1))] {
        for is_told_again in [false, true] {
            let change_mind = |bench: &mut Bench| {
                assert_eq!(bench.tell(Command::StopWanting(session)), NOTHING);
                if is_told_again {
                    assert_eq!(bench.ask(1), in_use);
                }
            };
            let check = |mut bench: Bench, did: &[Did]| {
                assert!(did.ends_with(&[asked(1, 1, None)]), "{did:?}");
                let did = bench.smf(1, 1, reject(SmCause::NetworkFailure));
                assert_eq!(did.len(), if is_told_again { 2 } else { 1 }, "{did:?}");
                if is_told_again {
                    asks_again_after(&did[1], 1);
                }
            };

            // While it asks for a connection.
            let mut bench = Bench::registered();
            bench.radio(Downlink::Release);
            let did = bench.ask(1);
            service_request(&mut bench, &did);
            change_mind(&mut bench);
            let did = bench.protected(service_accept(&[]));
            check(bench, &did);

            // While it registers.
            let mut bench = Bench::registered();
            bench.protected(NetworkDeregistrationRequest {
                register_again: true,
                access: AccessType::ThreeGpp,
                wait: None,
                cause: None,
            });
            bench.radio(Downlink::Release);
            assert_eq!(bench.ask(1), NOTHING);
            change_mind(&mut bench);
            let mut did = bench.protected(registration_accept());
            did.extend(bench.wait(Duration::from_secs(10)));
            check(bench, &did);
        }
    }
}

#[test]
fn asks_five_times_for_a_session() {
    let mut bench = Bench::registered();
    let name = || Some(dnn("internet"));
    bench.ask_for(1, name());
    for _ in 0..4 {
        assert_eq!(bench.wait(TIMER.checked_sub(MOMENT).unwrap()), NOTHING);
        assert_eq!(bench.wait(MOMENT), [asked(1, 1, name())]);
    }
    assert_eq!(bench.wait(TIMER.checked_sub(MOMENT).unwrap()), NOTHING);
    let given_up = [not_opened(1, SessionFailure::NoAnswer)];
    let did = bench.wait(MOMENT);
    assert_eq!(before_planning(&did, 1), given_up);
    assert_eq!(bench.close(1), withdrawn(1));
    assert_eq!(bench.wait(FOREVER), NOTHING);

    // An answer that comes now is about nothing.
    let mismatch = [told(1, 1, SmCause::PtiMismatch), unexpected()];
    assert_eq!(bench.smf(1, 1, accept()), mismatch);
    assert_eq!(bench.ask(1), [asked(1, 2, None)]);
}

#[test]
fn an_answer_to_a_repeated_request_counts() {
    let mut bench = Bench::registered();
    bench.ask(1);
    bench.wait(TIMER);
    assert_eq!(bench.smf(1, 1, accept()), [opened(1, &accept())]);
    assert_eq!(bench.wait(FOREVER), NOTHING);
    // The network answered both requests.
    let mismatch = [told(1, 1, SmCause::PtiMismatch), unexpected()];
    assert_eq!(bench.smf(1, 1, accept()), mismatch);
    assert_eq!(bench.sessions(), [1]);
}

#[test]
fn closes_a_session() {
    let mut bench = Bench::closing();
    assert_eq!(bench.sessions(), NONE);
    let regular = SmCause::RegularDeactivation;
    let closed = [completed(1, 2), released(1, regular)];
    assert_eq!(bench.smf(1, 2, release(regular)), closed);
    assert_eq!(bench.wait(FOREVER), NOTHING);

    // The network did not get the confirmation.
    assert_eq!(bench.smf(1, 2, release(regular)), [completed(1, 2)]);
    assert_eq!(bench.ask(1), [asked(1, 3, None)]);
    // Also while the number is used again.
    assert_eq!(bench.smf(1, 2, release(regular)), [completed(1, 2)]);
    assert_eq!(bench.smf(1, 3, accept()), [opened(1, &accept())]);
    assert_eq!(bench.smf(1, 2, release(regular)), [completed(1, 2)]);
    assert_eq!(bench.sessions(), [1]);
}

#[test]
fn closes_a_session_without_the_network() {
    let mut bench = Bench::closing();
    for _ in 0..4 {
        assert_eq!(bench.wait(TIMER), [asked_to_close(1, 2)]);
    }
    // The network may still have it (TS 24.501 §6.4.3.5 a).
    let gone = [dropped(1, SessionFailure::NoAnswer), updates(&[])];
    assert_eq!(bench.wait(TIMER), gone);
    assert_eq!(bench.protected(accept_update()), [UPDATED]);
    assert_eq!(bench.wait(FOREVER), NOTHING);
    let not_there = [not_closed(1, SessionFailure::NotOpen)];
    assert_eq!(bench.close(1), not_there);

    let mut bench = Bench::closing();
    let cause = SmCause::RequestRejectedUnspecified;
    let gone = [dropped(1, SessionFailure::Rejected(cause))];
    assert_eq!(bench.smf(1, 2, ReleaseReject { cause }), gone);
    assert_eq!(bench.wait(FOREVER), NOTHING);
}

#[test]
fn the_network_closes_a_session() {
    let cause = SmCause::NetworkFailure;
    // Also if the phone is about to do so.
    for (mut bench, is_wanted) in [(Bench::open(), true), (Bench::closing(), false)] {
        let closed = [completed(1, 0), released(1, cause)];
        let did = bench.smf(1, 0, release(cause));
        if is_wanted {
            assert_eq!(before_planning(&did, 1), closed);
            assert_eq!(bench.close(1), withdrawn(1));
        } else {
            assert_eq!(did, closed);
        }
        assert_eq!(bench.wait(FOREVER), NOTHING);
        // Once more, about a session that is not there any more.
        let unknown = [told(1, 0, SmCause::InvalidSessionIdentity), unexpected()];
        assert_eq!(bench.smf(1, 0, release(cause)), unknown);
    }
}

#[test]
fn a_release_says_when_to_ask_again() {
    use SmCause as Cause;
    let wait = |cause, back_off| {
        let mut bench = Bench::open();
        bench.smf(1, 0, ReleaseCommand { cause, back_off });
        measure(&mut bench, None)
    };
    let sixty = Some(BackOff::Seconds(60));
    for cause in [
        Cause::InsufficientResources,
        Cause::InsufficientSliceAndDnnResources,
        Cause::InsufficientSliceResources,
        Cause::UserAuthenticationOrAuthorizationFailed,
    ] {
        assert_eq!(wait(cause, sixty), Some(Duration::from_mins(1)));
        assert_eq!(wait(cause, None), Some(Duration::ZERO));
        assert_eq!(wait(cause, Some(BackOff::Deactivated)), None);
    }
    for cause in [Cause::ReactivationRequested, Cause::NetworkFailure] {
        assert_eq!(wait(cause, sixty), Some(Duration::ZERO));
    }
}

/// A time goes on although the phone is switched off (TS 24.501 §6.4.1.4.2), but not if the
/// network wants it to register again (§5.5.2.3.2). For a wait without an end it is the
/// other way around.
#[test]
fn a_wait_can_end_with_the_registration() {
    let must_wait = |back_off, switch_off| {
        let mut bench = Bench::registered();
        bench.ask(1);
        let refusal = EstablishmentReject {
            back_off: Some(back_off),
            ..reject(SmCause::InsufficientResources)
        };
        bench.smf(1, 1, refusal);
        if switch_off {
            bench.send(USER, Message::Command(Command::SwitchOff));
            bench.register();
        } else {
            bench.protected(NetworkDeregistrationRequest {
                register_again: true,
                access: AccessType::ThreeGpp,
                cause: None,
                wait: None,
            });
            bench.radio(Downlink::Release);
        }
        bench.protected(registration_accept());
        assert!(bench.phone().is_registered());
        let did = bench.ask(1);
        did[0] == not_opened(1, SessionFailure::MustWait)
    };
    for (back_off, switch_off, expected) in [
        (BackOff::Seconds(60), true, true),
        (BackOff::Seconds(60), false, false),
        (BackOff::Deactivated, true, false),
        (BackOff::Deactivated, false, true),
    ] {
        assert_eq!(must_wait(back_off, switch_off), expected, "{back_off:?}");
    }
}

#[test]
fn a_release_can_end_a_wait() {
    let waiting = || {
        let mut bench = Bench::open();
        bench.ask(2);
        let refusal = EstablishmentReject {
            back_off: Some(BackOff::Deactivated),
            ..reject(SmCause::InsufficientResources)
        };
        bench.smf(2, 2, refusal);
        assert_eq!(bench.ask(2), [not_opened(2, SessionFailure::MustWait)]);
        bench
    };
    let mut bench = waiting();
    bench.smf(1, 0, release(SmCause::NetworkFailure));
    assert_eq!(bench.ask(2), [asked(2, 3, None)]);

    // With this cause, a time does not count.
    let mut bench = waiting();
    let command = ReleaseCommand {
        back_off: Some(BackOff::Seconds(60)),
        ..release(SmCause::ReactivationRequested)
    };
    bench.smf(1, 0, command);
    assert_eq!(bench.ask(2), [asked(2, 3, None)]);

    // What the network said about the wait is not known.
    let mut bench = waiting();
    bench.session_octets(1, without_cause(0, 211).into());
    assert_eq!(bench.sessions(), NONE);
    assert_eq!(bench.ask(2), [not_opened(2, SessionFailure::MustWait)]);
}

#[test]
fn ignores_a_release_while_it_opens_a_session() {
    let mut bench = Bench::registered();
    bench.ask(1);
    for number in [0, 1] {
        let command = release(SmCause::RegularDeactivation);
        assert_eq!(bench.smf(1, number, command), [unexpected()]);
    }
    assert_eq!(bench.smf(1, 1, accept()), [opened(1, &accept())]);
}

#[test]
fn refuses_what_fits_no_request() {
    let cause = SmCause::NetworkFailure;
    let answers = || -> [Body; 3] {
        [
            accept().into(),
            reject(cause).into(),
            ReleaseReject { cause }.into(),
        ]
    };
    let mismatch = [told(1, 9, SmCause::PtiMismatch), unexpected()];
    let mut bench = Bench::open();
    for body in answers() {
        assert_eq!(bench.smf(1, 9, body.clone()), mismatch);
        // Only an answer has these types, and an answer has a transaction.
        assert_eq!(bench.smf(1, 0, body), [unexpected()]);
    }
    assert_eq!(bench.smf(1, 9, release(cause)), mismatch);
    assert_eq!(bench.sessions(), [1]);

    // The answer to another request.
    let incompatible = SmCause::MessageTypeNotCompatible;
    let mut bench = Bench::registered();
    bench.ask(1);
    let did = bench.smf(1, 1, ReleaseReject { cause });
    assert_eq!(did, [told(1, 1, incompatible), unexpected()]);
    let mut bench = Bench::closing();
    for body in &answers()[..2] {
        let did = bench.smf(1, 2, body.clone());
        assert_eq!(did, [told(1, 2, incompatible), unexpected()]);
    }
    // The transaction belongs to another session.
    bench.ask(2);
    let mismatch = [told(1, 3, SmCause::PtiMismatch), unexpected()];
    assert_eq!(bench.smf(1, 3, accept()), mismatch);
}

#[test]
fn refuses_what_only_a_phone_sends() {
    let bodies: [Body; 3] = [
        EstablishmentRequest::default().into(),
        ReleaseRequest::default().into(),
        ReleaseComplete::default().into(),
    ];
    let mut bench = Bench::open();
    for body in bodies {
        let cause = SmCause::MessageTypeNotImplemented;
        let refused = [told(1, 7, cause), unexpected()];
        assert_eq!(bench.smf(1, 7, body), refused);
    }
    assert_eq!(bench.sessions(), [1]);
}

#[test]
fn ignores_a_message_for_another_session() {
    let mut bench = Bench::registered();
    bench.ask(1);
    bench.ask(2);
    let octets = message(2, 1, accept()).encode().unwrap();
    assert_eq!(bench.session_octets(1, octets), [unexpected()]);
    let none = sm::Message {
        session: None,
        ..message(1, 1, accept())
    };
    let did = bench.session_octets(1, none.encode().unwrap());
    assert_eq!(did, [unexpected()]);
    assert_eq!(bench.sessions(), NONE);
}

/// The event about a message that cannot be read, and what the phone did after it.
fn after_fault(did: &[Did], fault: Fault) -> &[Did] {
    let [Did::Reported(Event::UndecodableSession(error)), rest @ ..] = did else {
        panic!("{did:?}")
    };
    assert_eq!(error.fault(), fault);
    rest
}

/// An accept whose only rule is not the default one.
fn faulty_accept(session: u8, number: u8) -> Vec<u8> {
    let mut octets = message(session, number, accept()).encode().unwrap();
    // The header, the type of the session, the length of the rules, and the number and
    // length of the rule come before the bit.
    let flags = 4 + 1 + 2 + 1 + 2;
    assert_eq!(octets[flags], 0x31);
    octets[flags] = 0x21;
    octets
}

#[test]
fn releases_a_session_that_was_offered_with_a_fault() {
    let cause = SmCause::SemanticQosError;
    let offered = || {
        let mut bench = Bench::registered();
        bench.ask(1);
        let did = bench.session_octets(1, faulty_accept(1, 1));
        let expected = [
            not_opened(1, SessionFailure::Unusable(cause)),
            asked_to_release(1, 2, cause),
        ];
        assert_eq!(after_fault(&did, Fault::QosSemantics), expected);
        bench
    };
    // The phone has already said that it did not open, so nothing more is reported.
    let command = release(SmCause::RegularDeactivation);
    assert_eq!(offered().smf(1, 2, command), [completed(1, 2)]);
    assert_eq!(offered().smf(1, 0, command), [completed(1, 0)]);
    let mut bench = offered();
    assert_eq!(bench.wait(TIMER), [asked_to_release(1, 2, cause)]);
    assert_eq!(bench.ask(1), [not_opened(1, SessionFailure::InUse)]);
    assert_eq!(bench.close(1), [not_closed(1, SessionFailure::NotOpen)]);
    assert_eq!(bench.wait(TIMER * 3).len(), 3);
    assert_eq!(bench.wait(TIMER), [updates(&[])]);
    assert_eq!(bench.protected(accept_update()), [UPDATED]);
    assert_eq!(bench.wait(FOREVER), NOTHING);
    assert_eq!(bench.ask(1), [asked(1, 3, None)]);

    // Not if the phone did not ask for one.
    let mut bench = Bench::open();
    let did = bench.session_octets(1, faulty_accept(1, 9));
    let expected = [told(1, 9, SmCause::PtiMismatch), unexpected()];
    assert_eq!(after_fault(&did, Fault::QosSemantics), expected);
    assert_eq!(bench.sessions(), [1]);

    // Nor if the accept names no transaction or no session (TS 24.501 §7.3).
    for (session, number) in [(1, 0), (0, 1)] {
        let mut bench = Bench::registered();
        bench.ask(1);
        let mut octets = faulty_accept(1, 1);
        octets[1..3].copy_from_slice(&[session, number]);
        let did = bench.session_octets(1, octets);
        assert_eq!(after_fault(&did, Fault::QosSemantics), NOTHING);
        assert_eq!(bench.wait(TIMER), [asked(1, 1, None)]);
    }
}

/// The network changes the rates of a session and the 5QI of its flow.
fn change() -> ModificationCommand {
    let rate = |bits| BitRate::new(bits).unwrap();
    ModificationCommand {
        cause: None,
        ambr: Some(Ambr {
            downlink: rate(4_000_000),
            uplink: rate(3_000_000),
        }),
        rules: vec![],
        flows: vec![FlowChange::Modify(described(1, 7))],
    }
}

fn described(flow: u8, five_qi: u8) -> FlowDescription {
    FlowDescription {
        flow: Qfi::new(flow).unwrap(),
        five_qi: FiveQi::new(five_qi).unwrap(),
        rates: None,
    }
}

fn changed(ambr: Ambr, flows: &[FlowDescription]) -> Did {
    Did::Reported(Event::SessionChanged {
        session: id(1),
        ambr,
        flows: flows.to_vec(),
    })
}

fn not_changed(cause: SmCause) -> [Did; 2] {
    let session = id(1);
    [
        said(1, 0, ModificationCommandReject { cause }),
        Did::Reported(Event::SessionNotChanged { session, cause }),
    ]
}

/// TS 24.501 §6.3.2.3.
#[test]
fn follows_a_change_of_a_session() {
    let mut bench = Bench::open();
    let before = bench.session().clone();
    let (first, second) = (before.ambr, change().ambr.unwrap());
    let done = || said(1, 0, ModificationComplete);

    let did = bench.smf(1, 0, change());
    assert_eq!(did, [changed(second, &[described(1, 7)]), done()]);
    let expected = DataSession {
        ambr: second,
        flows: vec![described(1, 7)],
        ..before
    };
    assert_eq!(bench.session(), &expected);
    // The network did not get the answer. Nothing is new.
    assert_eq!(bench.smf(1, 0, change()), [done()]);

    // What a command does not name stays.
    let only_rates = ModificationCommand {
        ambr: Some(first),
        flows: vec![],
        ..change()
    };
    let did = bench.smf(1, 0, only_rates);
    assert_eq!(did, [changed(first, &[described(1, 7)]), done()]);
    let only_flow = ModificationCommand {
        ambr: None,
        flows: vec![FlowChange::Modify(described(1, 8))],
        ..change()
    };
    let did = bench.smf(1, 0, only_flow);
    assert_eq!(did, [changed(first, &[described(1, 8)]), done()]);
    for flows in [
        vec![],
        vec![FlowChange::Extend(
            described(1, 8).flow,
            FlowParameters::default(),
        )],
    ] {
        let nothing = ModificationCommand {
            flows,
            ..ModificationCommand::default()
        };
        assert_eq!(bench.smf(1, 0, nothing), [done()]);
    }

    // A flow comes and goes with its rule.
    let usual = bench.session().qos_rules.clone();
    let rule = QosRule {
        id: 2,
        default: false,
        filters: vec![PacketFilter {
            id: 0,
            direction: Direction::Both,
            matches: Matches::Components(vec![0x30, 17]),
        }],
        precedence: 10,
        flow: described(2, 7).flow,
    };
    let with_flow = |rule, flow| ModificationCommand {
        ambr: None,
        rules: vec![rule],
        flows: vec![flow],
        ..change()
    };
    let comes = with_flow(
        RuleChange::Create(rule.clone()),
        FlowChange::Create(described(2, 7)),
    );
    let did = bench.smf(1, 0, comes);
    let both = [described(1, 8), described(2, 7)];
    assert_eq!(did, [changed(first, &both), done()]);
    assert_eq!(bench.session().qos_rules, [&usual[..], &[rule]].concat());
    let goes = with_flow(
        RuleChange::Delete(2),
        FlowChange::Delete(described(2, 7).flow),
    );
    let did = bench.smf(1, 0, goes);
    assert_eq!(did, [changed(first, &[described(1, 8)]), done()]);
    assert_eq!(bench.session().qos_rules, usual);
    assert_eq!(bench.wait(FOREVER), NOTHING);
}

/// TS 24.501 §6.3.2.4.
#[test]
fn refuses_a_change_that_makes_no_sense() {
    let mut bench = Bench::open();
    let before = bench.session().clone();
    let unknown_flow = ModificationCommand {
        flows: vec![FlowChange::Modify(described(2, 7))],
        ..change()
    };
    let did = bench.smf(1, 0, unknown_flow);
    assert_eq!(did, not_changed(SmCause::SemanticQosError));

    // A command that cannot be read: a new order for a rule for packets (IEI 0x7A), which this phone
    // cannot change, and an operation for a description (IEI 0x79) that does not exist.
    let with = |rest: &[u8]| [&[0x2E, 1, 0, 203], rest].concat();
    let did = bench.session_octets(1, with(&[0x7A, 0, 6, 1, 0, 3, 0b1100_0000, 9, 1]));
    let refused = not_changed(SmCause::InsufficientResources);
    assert_eq!(after_fault(&did, Fault::RuleChange), refused);
    let did = bench.session_octets(1, with(&[0x79, 0, 3, 1, 0, 0]));
    let refused = not_changed(SmCause::SyntacticalQosError);
    assert_eq!(after_fault(&did, Fault::Qos), refused);
    // Flow 2 gets 5QI 1, which needs a guaranteed rate.
    let did = bench.session_octets(1, with(&[0x79, 0, 6, 2, 0b0010_0000, 0x41, 1, 1, 1]));
    assert_eq!(did, refused);
    assert_eq!(bench.session(), &before);
}

/// TS 24.501 §6.3.2.4 b, case 8.
#[test]
fn closes_a_session_whose_default_flow_lacks_its_rate() {
    let mut bench = Bench::open();
    let command = vec![0x2E, 1, 0, 203, 0x79, 0, 6, 1, 0b0110_0000, 0x41, 1, 1, 1];
    let cause = SmCause::SyntacticalQosError;
    let request = ReleaseRequest { cause: Some(cause) };
    let session = id(1);
    let did = bench.session_octets(1, command);
    let not_changed = Did::Reported(Event::SessionNotChanged { session, cause });
    assert_eq!(did, [not_changed, said(1, 2, request)]);
}

/// TS 24.501 §9.11.4.12.
#[test]
fn a_flow_can_get_a_guaranteed_rate() {
    let mut bench = Bench::open();
    let rate = |bits| BitRate::new(bits).unwrap();
    let voice = FlowDescription {
        rates: Some(FlowRates {
            guaranteed_downlink: rate(64_000),
            guaranteed_uplink: rate(64_000),
            maximum_downlink: rate(128_000),
            maximum_uplink: rate(128_000),
        }),
        ..described(2, 1)
    };
    let command = ModificationCommand {
        flows: vec![FlowChange::Create(voice)],
        ..change()
    };
    let did = bench.smf(1, 0, command);
    let flows = [described(1, 9), voice];
    let ambr = change().ambr.unwrap();
    assert_eq!(
        did,
        [changed(ambr, &flows), said(1, 0, ModificationComplete)]
    );
    assert_eq!(bench.session().flows, flows);
}

#[test]
fn ignores_a_change_of_a_session_that_is_not_open() {
    let unreadable = || vec![0x2E, 1, 0, 203, 0x79, 0, 3, 1, 0, 0];
    // TS 24.501 §6.3.2.6 a.
    let unknown = [told(1, 0, SmCause::InvalidSessionIdentity), unexpected()];
    let mut bench = Bench::registered();
    assert_eq!(bench.smf(1, 0, change()), unknown);
    let did = bench.session_octets(1, unreadable());
    assert_eq!(after_fault(&did, Fault::Qos), unknown);

    // The phone waits for an answer, and goes on.
    bench.ask(1);
    assert_eq!(bench.smf(1, 0, change()), [unexpected()]);
    assert_eq!(bench.smf(1, 1, accept()), [opened(1, &accept())]);
    // TS 24.501 §6.4.3.5 b: the phone wants to close the session.
    let mut bench = Bench::closing();
    assert_eq!(bench.smf(1, 0, change()), [unexpected()]);
    let did = bench.session_octets(1, unreadable());
    assert_eq!(after_fault(&did, Fault::Qos), [unexpected()]);
    assert_eq!(bench.wait(TIMER), [asked_to_close(1, 2)]);

    // It asked for no change, so it knows no transaction for one (TS 24.501 §7.3.1).
    let mut bench = Bench::open();
    let mismatch = [told(1, 9, SmCause::PtiMismatch), unexpected()];
    assert_eq!(bench.smf(1, 9, change()), mismatch);
    assert_eq!(bench.session().ambr, accept().ambr);
}

/// TS 24.501 §6.3.2.3: the network that changes a session has time for the phone again.
#[test]
fn a_change_ends_the_wait_for_the_data_network() {
    let waits = |changes: bool| {
        let mut bench = Bench::open();
        bench.ask(2);
        let refusal = EstablishmentReject {
            back_off: Some(BackOff::Seconds(60)),
            ..reject(SmCause::InsufficientResources)
        };
        bench.smf(2, 2, refusal);
        if changes {
            bench.smf(1, 0, change());
        }
        measure(&mut bench, None)
    };
    assert_eq!(waits(false), Some(Duration::from_mins(1)));
    assert_eq!(waits(true), Some(Duration::ZERO));
}

/// Session 1, transaction 0 or 2, and a message without its mandatory cause.
const fn without_cause(transaction: u8, code: u8) -> [u8; 4] {
    [0x2E, 1, transaction, code]
}

#[test]
fn answers_messages_with_a_fault() {
    let cause = SmCause::InvalidMandatoryInformation;
    let complete = |number| said(1, number, ReleaseComplete { cause: Some(cause) });

    // A command to release the session happens nevertheless.
    for (mut bench, number) in [(Bench::open(), 0), (Bench::closing(), 2)] {
        let did = bench.session_octets(1, without_cause(number, 211).into());
        let closed = Did::Reported(Event::SessionClosed {
            session: id(1),
            reason: SessionEnd::ReleasedWithFault(cause),
        });
        let expected = [complete(number), closed];
        let mut did = after_fault(&did, Fault::InvalidMandatory);
        if number == 0 {
            did = before_planning(did, 1);
            assert_eq!(bench.close(1), withdrawn(1));
        }
        assert_eq!(did, expected);
        assert_eq!(bench.wait(FOREVER), NOTHING);
    }
    // Others are only reported.
    let mut bench = Bench::closing();
    let did = bench.session_octets(1, without_cause(2, 210).into());
    let rest = after_fault(&did, Fault::InvalidMandatory);
    assert_eq!(rest, [told(1, 2, cause)]);
    let did = bench.session_octets(1, without_cause(2, 0xFF).into());
    let rest = after_fault(&did, Fault::UnknownType(0xFF));
    assert_eq!(rest, [told(1, 2, SmCause::MessageTypeNotImplemented)]);
    // The transaction comes before the content (TS 24.501 §7.1 and §7.3.1), and so does what
    // the phone waits for (§7.4).
    for (number, code, fault, cause) in [
        (9, 194, Fault::InvalidMandatory, SmCause::PtiMismatch),
        (9, 195, Fault::InvalidMandatory, SmCause::PtiMismatch),
        (9, 210, Fault::InvalidMandatory, SmCause::PtiMismatch),
        (9, 211, Fault::InvalidMandatory, SmCause::PtiMismatch),
        (9, 202, Fault::UnknownType(202), SmCause::PtiMismatch),
        (
            2,
            195,
            Fault::InvalidMandatory,
            SmCause::MessageTypeNotCompatible,
        ),
    ] {
        let did = bench.session_octets(1, without_cause(number, code).into());
        let expected = [told(1, number, cause), unexpected()];
        assert_eq!(after_fault(&did, fault), expected, "{number}, {code}");
    }
    let did = Bench::open().session_octets(1, vec![0x2E, 1, 9, 203]);
    assert_eq!(did, [told(1, 9, SmCause::PtiMismatch), unexpected()]);
    let did = bench.session_octets(1, vec![0x2E, 1]);
    assert_eq!(after_fault(&did, Fault::TooShort), NOTHING);
    assert_eq!(bench.wait(TIMER), [asked_to_close(1, 2)]);
}

#[test]
fn a_message_that_comes_back_was_not_forwarded() {
    for cause in [
        GmmCause::PayloadWasNotForwarded,
        GmmCause::DnnNotSupportedInSlice,
        GmmCause::TooManyPduSessions,
    ] {
        let mut bench = Bench::registered();
        let request = bench.ask(1);
        let expected = [not_opened(1, SessionFailure::NotForwarded(cause))];
        let mut did = &bench.returns(&request, cause, None)[..];
        if cause == GmmCause::PayloadWasNotForwarded {
            did = before_planning(did, 1);
            assert_eq!(bench.close(1), withdrawn(1));
        }
        assert_eq!(did, expected);
        // It is not about any request now.
        assert_eq!(bench.returns(&request, cause, None), [unexpected()]);
        assert_eq!(bench.wait(FOREVER), NOTHING);

        let mut bench = Bench::open();
        let request = bench.close(1);
        let gone = dropped(1, SessionFailure::NotForwarded(cause));
        // The network still has it (TS 24.501 §6.4.3.5 d).
        let expected = [gone, updates(&[])];
        assert_eq!(bench.returns(&request, cause, None), expected);
        assert_eq!(bench.protected(accept_update()), [UPDATED]);
        assert_eq!(bench.wait(FOREVER), NOTHING);
    }
}

/// TS 24.501 §5.5.1.3.2 t.
#[test]
fn updates_its_registration_if_a_message_came_from_a_restricted_area() {
    let mut bench = Bench::registered();
    let request = bench.ask(1);
    let cause = GmmCause::RestrictedServiceArea;
    let failed = not_opened(1, SessionFailure::NotForwarded(cause));
    let expected = [failed, updates(&[])];
    assert_eq!(bench.returns(&request, cause, None), expected);
}

#[test]
fn waits_after_a_message_came_back() {
    let internet = || Some(dnn("internet"));
    let none = Some(Duration::ZERO);
    let minute = Some(Duration::from_mins(1));
    let sixty = Some(BackOff::Seconds(60));
    for (cause, without_a_time, with_a_time, for_others) in [
        (GmmCause::Congestion, none, minute, none),
        (
            GmmCause::InsufficientSliceAndDnnResources,
            none,
            minute,
            none,
        ),
        (GmmCause::InsufficientSliceResources, none, minute, minute),
        (GmmCause::DnnNotSupportedInSlice, None, minute, none),
        (GmmCause::PayloadWasNotForwarded, none, none, none),
    ] {
        let wait = |back_off, other: Option<Dnn>| {
            let mut bench = Bench::registered();
            let request = bench.ask_for(1, internet());
            bench.returns(&request, cause, back_off);
            measure(&mut bench, other.as_ref())
        };
        assert_eq!(wait(None, internet()), without_a_time, "{cause:?}");
        assert_eq!(wait(sixty, internet()), with_a_time, "{cause:?}");
        assert_eq!(wait(sixty, None), for_others, "{cause:?}");
    }
}

#[test]
fn ignores_a_returned_message_that_it_did_not_send() {
    let mut bench = Bench::registered();
    bench.ask(1);
    let returned = |payload: Vec<u8>| DlNasTransport {
        session: id(1),
        payload: NasContainer(payload),
        cause: Some(GmmCause::PayloadWasNotForwarded),
        back_off: None,
    };
    let request = EstablishmentRequest::default;
    for payload in [
        message(1, 9, request()).encode().unwrap(),
        message(2, 1, request()).encode().unwrap(),
        message(1, 1, ReleaseRequest::default()).encode().unwrap(),
        vec![0x2E],
    ] {
        assert_eq!(bench.protected(returned(payload)), [unexpected()]);
    }
    assert_eq!(bench.smf(1, 1, accept()), [opened(1, &accept())]);
}

#[test]
fn a_reported_error_can_end_a_request() {
    use SmCause as Cause;
    // The cause, and whether it ends a request with its transaction or with another one.
    for (cause, same, other) in [
        (Cause::PtiMismatch, true, false),
        (Cause::InvalidPtiValue, true, false),
        (Cause::MessageTypeNotImplemented, true, true),
        (Cause::ProtocolErrorUnspecified, false, false),
    ] {
        let aborted = SessionFailure::Aborted(cause);
        for (number, ends) in [(1, same), (9, other)] {
            let mut bench = Bench::registered();
            bench.ask(1);
            let mut expected = vec![reported(1, cause)];
            if ends {
                expected.push(not_opened(1, aborted));
            }
            assert_eq!(bench.smf(1, number, Status { cause }), expected);
            assert_eq!(bench.wait(FOREVER).is_empty(), ends);
        }
        for (number, ends) in [(2, same), (9, other)] {
            let mut bench = Bench::closing();
            let mut expected = vec![reported(1, cause)];
            if ends {
                expected.push(not_closed(1, aborted));
            }
            assert_eq!(bench.smf(1, number, Status { cause }), expected);
            assert_eq!(bench.sessions().len(), usize::from(ends));
            assert_eq!(bench.wait(FOREVER).is_empty(), ends);
        }
        // It does not touch a session that is open.
        let mut bench = Bench::open();
        let did = bench.smf(1, 1, Status { cause });
        assert_eq!(did, [reported(1, cause)]);
        assert_eq!(bench.sessions(), [1]);
    }
}

/// A phone with the session 1 that lost its connection while it asked to open the session 2 and
/// to close the session 3. Also returns what it did then. T3517 runs since now.
fn interrupted() -> (Bench, Vec<Did>) {
    let mut bench = Bench::open();
    bench.ask(3);
    bench.smf(3, 2, accept());
    bench.ask(2);
    bench.close(3);
    let did = bench.radio(Downlink::Release);
    assert_eq!(bench.sessions(), [1]);
    (bench, did)
}

/// The network serves a phone that wants to say something about its three sessions, but has only
/// these. Returns what the phone does then.
fn serve(bench: &mut Bench, did: &[Did], sessions: &[u8]) -> Vec<Did> {
    let request = service_request(bench, did);
    assert_eq!(request.kind, ServiceType::Signalling);
    // TS 24.501 §9.11.3.44: also those that are not open yet or not closed yet.
    assert_eq!(request.sessions, Some(set(&[1, 2, 3])));
    let mut did = bench.protected(service_accept(sessions));
    // The first event says that the connection is protected now.
    assert_eq!(did.remove(1), SERVED);
    did.split_off(1)
}

/// TS 24.501 §6.4.1.6 h and §6.4.3.5 f.
#[test]
fn repeats_requests_after_a_lost_connection() {
    let (mut bench, did) = interrupted();
    // The gNB also answers what it got after it ended the connection. That is no news.
    assert_eq!(bench.radio(Downlink::NoConnection), NOTHING);
    let repeated = [asked(2, 5, None), asked_to_close(3, 4)];
    assert_eq!(serve(&mut bench, &did, &[1, 3]), repeated);
    // The answer to the first request is too late, because the network has started over.
    let mismatch = [told(2, 3, SmCause::PtiMismatch), unexpected()];
    assert_eq!(bench.smf(2, 3, accept()), mismatch);
    assert_eq!(bench.smf(2, 5, accept()), [opened(2, &accept())]);
    let command = release(SmCause::RegularDeactivation);
    assert_eq!(bench.smf(3, 4, command)[0], completed(3, 4));
    assert_eq!(bench.sessions(), [1, 2]);
    assert_eq!(bench.wait(FOREVER), NOTHING);

    // The network got the request to close the session 3 before, and has done so.
    let (mut bench, did) = interrupted();
    let gone = dropped(3, SessionFailure::UnknownToNetwork);
    let expected = [gone, asked(2, 5, None)];
    assert_eq!(serve(&mut bench, &did, &[1]), expected);

    // Both were repeated just now because nobody answered in time, so the phone waits again.
    let (mut bench, did) = interrupted();
    serve(&mut bench, &did, &[1, 3]);
    let repeated = [asked(2, 5, None), asked_to_close(3, 4)];
    assert_eq!(bench.wait(TIMER), repeated);
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    let did = bench.wait(TIMER);
    assert_eq!(serve(&mut bench, &did, &[1, 3]), repeated);

    // The network has reacted to the request already.
    let mut bench = Bench::open();
    bench.ask(2);
    bench.smf(2, 9, accept());
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    let did = bench.wait(TIMER);
    service_request(&mut bench, &did);

    // The phone learns only from the answer of the gNB that it has no connection.
    let mut bench = Bench::open();
    bench.ask(2);
    let did = bench.radio(Downlink::NoConnection);
    service_request(&mut bench, &did);
}

/// TS 24.501 §6.4.1.6 a and §6.4.3.5 a. Lost ones count like those without an answer.
#[test]
fn repeats_requests_only_four_times() {
    // The connection ends each time.
    let ends: fn(&mut Bench, &[Did]) -> Vec<Did> = |bench, did| {
        assert_eq!(serve(bench, did, &[1, 3]).len(), 2);
        bench.radio(Downlink::Release)
    };
    // The phone gets none, and tries again only after a while.
    let has_none: fn(&mut Bench, &[Did]) -> Vec<Did> = |bench, did| {
        service_request(bench, did);
        assert_eq!(bench.radio(Downlink::Reject { wait: None }), NOTHING);
        assert_eq!(bench.wait(TIMER.checked_sub(MOMENT).unwrap()), NOTHING);
        bench.wait(MOMENT)
    };
    for fails in [ends, has_none] {
        let (mut bench, mut did) = interrupted();
        for _ in 0..4 {
            did = fails(&mut bench, &did);
        }
        if did.is_empty() {
            // The network may still answer the last one.
            did = bench.wait(TIMER);
        }
        // The network may still have the session 3, so the phone tells.
        let [did @ .., Did::Connected(..)] = &did[..] else {
            panic!("does not tell: {did:?}");
        };
        let [not_open, plan, gone] = did else {
            panic!("unexpected {did:?}");
        };
        assert_eq!(*not_open, not_opened(2, SessionFailure::NoAnswer));
        asks_again_after(plan, 2);
        assert_eq!(*gone, dropped(3, SessionFailure::NoAnswer));
        assert_eq!(bench.sessions(), [1]);
    }
}

/// What the phone sent to get a connection.
fn service_request(bench: &mut Bench, did: &[Did]) -> ServiceRequest {
    let [Did::Connected(RrcEstablishmentCause::MoSignalling, s_tmsi, octets)] = did else {
        panic!("no request: {did:?}");
    };
    assert_eq!(*s_tmsi, Some(guti().s_tmsi()));
    // Which sessions it has is not said in the clear (TS 24.501 §4.4.6).
    let Ok(Pdu::Protected(envelope)) = Pdu::decode(octets) else {
        panic!("no protection");
    };
    let Ok(Nas::ServiceRequest(readable)) = Nas::decode(envelope.payload()) else {
        panic!("no service request");
    };
    assert_eq!(readable.sessions, None);
    assert!(readable.container.is_some());
    let network = bench.network.as_mut().unwrap();
    match network.open_initial(octets) {
        Ok(InitialMessage::Service(request)) => request,
        other => panic!("not genuine: {other:?}"),
    }
}

fn set(sessions: &[u8]) -> BTreeSet<PduSessionId> {
    sessions.iter().copied().map(id).collect()
}

fn service_accept(sessions: &[u8]) -> ServiceAccept {
    ServiceAccept {
        sessions: Some(set(sessions)),
        not_reactivated: None,
    }
}

/// A phone that lost the connection on which it opened the session 1, and wants to open the
/// session 2. T3517 runs since now.
fn asking() -> Bench {
    let mut bench = Bench::open();
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    let did = bench.ask(2);
    service_request(&mut bench, &did);
    bench
}

const SERVED: Did = Did::Reported(Event::ServiceAccepted);

/// TS 24.501 §5.6.1.2.1 and §5.6.1.4.1.
#[test]
fn asks_for_a_service_to_open_and_close_sessions() {
    let mut bench = Bench::open();
    bench.radio(Downlink::Release);
    let did = bench.ask(2);
    let request = service_request(&mut bench, &did);
    assert_eq!(request.kind, ServiceType::Signalling);
    assert_eq!(request.key_set, KeySet::native(KEY_SET));
    assert_eq!(request.identity, guti().s_tmsi());
    assert_eq!(request.uplink_data, None);
    assert_eq!(request.sessions, Some(set(&[1])));

    // One connection is enough for all of it.
    assert_eq!(bench.close(1), NOTHING);
    assert_eq!(bench.close(1), [not_closed(1, SessionFailure::NotOpen)]);
    assert_eq!(bench.ask(2), [not_opened(2, SessionFailure::InUse)]);
    assert_eq!(bench.ask(3), NOTHING);
    assert_eq!(bench.close(3), [not_opened(3, SessionFailure::Withdrawn)]);

    let did = bench.protected(service_accept(&[1]));
    let secured = Did::Reported(Event::Secured {
        ciphering: NasAlgorithm::Aes,
    });
    let asks = [secured, SERVED, asked(2, 2, None), asked_to_close(1, 3)];
    assert_eq!(did, asks);
    assert_eq!(bench.smf(2, 2, accept()), [opened(2, &accept())]);
    assert_eq!(bench.sessions(), [2]);

    // The answer to a question that the phone did not ask.
    let did = bench.protected(service_accept(&[]));
    assert!(did.contains(&unexpected()), "{did:?}");
    assert_eq!(bench.sessions(), [2]);
}

#[test]
fn drops_the_sessions_that_the_network_does_not_have() {
    let mut bench = asking();
    assert_eq!(bench.close(1), NOTHING);
    let did = bench.protected(service_accept(&[]));
    let gone = dropped(1, SessionFailure::UnknownToNetwork);
    assert_eq!(did[1..], [SERVED, gone, asked(2, 2, None)]);
    assert_eq!(bench.sessions(), NONE);
    // The phone asks again only for one that it was not about to close.
    let mut bench = asking();
    let did = bench.protected(service_accept(&[]));
    asks_again_after(did.last().unwrap(), 1);

    // A network that does not name any has nothing to say about them.
    let mut bench = asking();
    bench.protected(ServiceAccept::default());
    assert_eq!(bench.sessions(), [1]);
}

/// TS 24.501 §5.6.1.7 a.
#[test]
fn asks_for_a_service_five_times_and_makes_a_pause() {
    const T3517: Duration = Duration::from_secs(15);
    const T3525: Duration = Duration::from_mins(1);
    let no_answer = || Did::Reported(Event::Disconnected(Failure::NoAnswer));
    let mut bench = asking();
    for _ in 1..5 {
        assert_eq!(bench.wait(T3517.saturating_sub(MOMENT)), NOTHING);
        let did = bench.wait(MOMENT);
        assert_eq!(did[..2], [Did::Left, no_answer()]);
        service_request(&mut bench, &did[2..]);
    }
    let did = bench.wait(T3517);
    let silent = SessionFailure::NoAnswer;
    let given_up = [not_opened(2, silent), Did::Left, no_answer()];
    assert_eq!(did, given_up);

    let pausing = SessionFailure::Pausing;
    assert_eq!(bench.ask(2), [not_opened(2, pausing)]);
    assert_eq!(bench.wait(T3525.saturating_sub(MOMENT)), NOTHING);
    assert_eq!(bench.close(1), [not_closed(1, pausing)]);
    // Now it may ask again.
    assert_eq!(before_planning(&bench.wait(MOMENT), 2), NOTHING);
    assert_eq!(bench.close(2), withdrawn(2));

    // The attempts still count, so the next one is followed by a pause again, however often.
    for _ in 0..300 {
        let did = bench.ask(2);
        service_request(&mut bench, &did);
        let did = bench.wait(T3517);
        assert_eq!(did[0], not_opened(2, silent));
        assert_eq!(bench.ask(2), [not_opened(2, pausing)]);
        bench.close(2);
        bench.wait(T3525);
    }

    let did = bench.ask(2);
    service_request(&mut bench, &did);
    bench.protected(service_accept(&[1]));
    assert_eq!(bench.smf(2, 2, accept()), [opened(2, &accept())]);
    // The success set the counter back.
    bench.radio(Downlink::Release);
    bench.close(1);
    assert_eq!(bench.wait(T3517).len(), 3);
}

/// TS 24.501 §5.6.1.7 l.
#[test]
fn gives_up_a_service_request_without_a_connection() {
    for (downlink, reason) in [
        (
            Downlink::Reject { wait: None },
            SessionFailure::NotConnected,
        ),
        (Downlink::Release, SessionFailure::ConnectionLost),
    ] {
        let mut bench = asking();
        let did = bench.radio(downlink);
        assert_eq!(before_planning(&did, 2), [not_opened(2, reason)]);
        assert_eq!(bench.close(2), withdrawn(2));
        assert_eq!(bench.wait(NEARLY_T3512), NOTHING);
        assert_eq!(bench.sessions(), [1]);
        let did = bench.close(1);
        service_request(&mut bench, &did);
    }
}

const fn refusal(cause: GmmCause) -> ServiceReject {
    ServiceReject {
        cause,
        sessions: None,
        wait: None,
    }
}

const fn service_rejected(cause: GmmCause) -> Did {
    Did::Reported(Event::ServiceRejected(cause))
}

/// TS 24.501 §5.6.1.5. Anyone could have sent a reject without protection, so the phone tries
/// again after some of them (§5.3.20.2).
#[test]
fn does_what_the_cause_of_a_service_reject_says() {
    let ended = SessionFailure::RegistrationEnded;
    let left = |departure| Did::Reported(Event::Deregistered(departure));

    // The phone registers from the start, and then opens the session.
    for (cause, keeps_identity) in [
        (GmmCause::UeIdentityCannotBeDerived, false),
        (GmmCause::ImplicitlyDeregistered, true),
    ] {
        let mut bench = asking();
        let did = bench.plain(refusal(cause));
        let anew = left(Departure::ToRegisterAgain);
        let expected = [service_rejected(cause), dropped(1, ended), anew];
        assert_eq!(before_planning(&did, 1), expected);
        let did = bench.radio(Downlink::Release);
        let [Did::Connected(_, s_tmsi, _)] = did[..] else {
            panic!("does not register: {did:?}");
        };
        assert_eq!(s_tmsi.is_some(), keeps_identity);
    }

    // The phone is not registered any more.
    for cause in [
        GmmCause::IllegalUe,
        GmmCause::IllegalMe,
        GmmCause::ServicesNotAllowed,
        GmmCause::PlmnNotAllowed,
        GmmCause::TrackingAreaNotAllowed,
        GmmCause::ServingNetworkNotAuthorized,
    ] {
        let gone = [
            service_rejected(cause),
            not_opened(2, ended),
            dropped(1, ended),
            left(Departure::Removed(Some(cause))),
        ];
        let mut bench = asking();
        let did = bench.protected(refusal(cause));
        assert_eq!(did[1..], gone);
        bench.radio(Downlink::Release);
        assert_eq!(bench.wait(FOREVER), NOTHING);

        let mut bench = asking();
        let did = bench.plain(refusal(cause));
        assert_eq!(did[..4], gone);
        let [Did::Reported(Event::WillRetry { after }), again_2, again_1] = &did[4..] else {
            panic!("does not doubt it: {did:?}");
        };
        asks_again_after(again_2, 2);
        asks_again_after(again_1, 1);
        assert_eq!(bench.close(1), withdrawn(1));
        assert_eq!(bench.close(2), withdrawn(2));
        bench.radio(Downlink::Release);
        assert!(matches!(bench.wait(*after)[..], [Did::Connected(..)]));
    }
}

/// TS 24.501 §5.6.1.5 and §5.6.1.7 i.
#[test]
fn a_phone_that_is_refused_a_service_can_stay_registered() {
    // It stays registered, but there is no other area or network to ask in.
    for cause in [
        GmmCause::RoamingNotAllowed,
        GmmCause::NoSuitableCells,
        GmmCause::N1ModeNotAllowed,
    ] {
        let refused = SessionFailure::ServiceRejected(cause);
        for is_protected in [true, false] {
            let mut bench = asking();
            if is_protected {
                bench.protected(refusal(cause));
            } else {
                let did = bench.plain(refusal(cause));
                assert_eq!(did, [service_rejected(cause), not_opened(2, refused)]);
            }
            assert!(bench.phone().is_registered());
            assert_eq!(bench.ask(2), [not_opened(2, refused)]);
            assert_eq!(bench.close(2), withdrawn(2));
            assert_eq!(bench.close(1), [not_closed(1, refused)]);
            // The network does not end the connection.
            assert_eq!(bench.wait(T3540), [Did::Left]);
            // T3247 lifts it if anyone could have sent the reject.
            assert_eq!(bench.wait(NEARLY_T3512.saturating_sub(T3540)), NOTHING);
            let did = bench.close(1);
            if is_protected {
                assert_eq!(did, [not_closed(1, refused)]);
            } else {
                service_request(&mut bench, &did);
            }
        }
    }

    // The first may not ask where it is until it registers again. Nobody but the network may
    // use the others.
    for (cause, needs_protection) in [
        (GmmCause::RestrictedServiceArea, false),
        (GmmCause::NotAuthorizedForCag, true),
        (GmmCause::PlmnNotAllowedAtLocation, true),
    ] {
        let mut bench = asking();
        let did = bench.plain(refusal(cause));
        if needs_protection {
            assert_eq!(did, [Did::Reported(Event::Untrusted)]);
            assert_eq!(bench.protected(service_accept(&[1]))[1], SERVED);
        } else {
            assert_eq!(did[0], service_rejected(cause));
        }
    }
    let no_connection = Downlink::Reject { wait: None };
    for (cause, end) in [
        (GmmCause::RestrictedServiceArea, Some(Downlink::Release)),
        (
            GmmCause::RestrictedServiceArea,
            Some(Downlink::NoConnection),
        ),
        (GmmCause::RestrictedServiceArea, Some(no_connection)),
        (GmmCause::RestrictedServiceArea, None),
        (GmmCause::NotAuthorizedForCag, Some(Downlink::Release)),
    ] {
        let mut bench = asking();
        bench.protected(refusal(cause));
        assert!(bench.phone().is_registered());
        assert_eq!(bench.close(2), withdrawn(2));
        // After the first, it updates its registration.
        let did = if let Some(end) = end {
            bench.radio(end)
        } else {
            let mut did = bench.wait(T3540);
            assert_eq!(did.remove(0), Did::Left);
            did
        };
        let updates = matches!(did[..], [Did::Connected(..)]);
        assert_eq!(updates, cause == GmmCause::RestrictedServiceArea);
        assert_eq!(bench.wait(MOMENT), NOTHING);
        let refused = SessionFailure::ServiceRejected(cause);
        assert_eq!(bench.close(1), [not_closed(1, refused)]);
        let did = bench.tell(Command::Register);
        assert!(matches!(did.last(), Some(Did::Connected(..))), "{did:?}");
    }
}

/// TS 24.501 §5.6.1.7 i. The phone does not support what 31 is about.
#[test]
fn a_phone_that_is_refused_a_service_may_ask_again() {
    for cause in [
        GmmCause::Congestion,
        GmmCause::RedirectionToEpcRequired,
        GmmCause::ProtocolErrorUnspecified,
    ] {
        let mut bench = asking();
        let did = bench.protected(refusal(cause));
        let refused = not_opened(2, SessionFailure::ServiceRejected(cause));
        let expected = [service_rejected(cause), refused];
        assert_eq!(before_planning(&did[1..], 2), expected);
        assert!(bench.phone().is_registered());
        assert_eq!(bench.sessions(), [1]);
        let did = bench.close(1);
        service_request(&mut bench, &did);
    }

    // The network can say which sessions it has, but only under protection.
    for (is_protected, expected) in [(true, &[][..]), (false, &[1])] {
        let mut bench = asking();
        let reject = ServiceReject {
            sessions: Some(set(&[])),
            ..refusal(GmmCause::Congestion)
        };
        if is_protected {
            bench.protected(reject);
        } else {
            bench.plain(reject);
        }
        assert_eq!(bench.sessions(), expected);
    }
}

/// TS 24.501 §5.3.1.3 asks for that after most of these, in the cases a and d.
#[test]
fn ends_the_connection_after_a_refused_service() {
    for cause in [
        GmmCause::IllegalUe,
        GmmCause::UeIdentityCannotBeDerived,
        GmmCause::ImplicitlyDeregistered,
        GmmCause::NoSuitableCells,
        GmmCause::RestrictedServiceArea,
        GmmCause::Congestion,
    ] {
        let mut bench = asking();
        bench.protected(refusal(cause));
        bench.close(2);
        if bench.sessions().is_empty() {
            bench.close(1);
        }
        assert_eq!(bench.wait(T3540.saturating_sub(MOMENT)), NOTHING);
        assert_eq!(bench.wait(MOMENT)[0], Did::Left, "{cause:?}");

        let mut bench = asking();
        bench.protected(refusal(cause));
        bench.radio(Downlink::Release);
        assert!(!bench.wait(T3540).contains(&Did::Left), "{cause:?}");
    }
}

/// The network may want to authenticate the phone first. T3517 does not run while the phone
/// waits for another challenge (TS 24.501 §5.4.1.3.7).
#[test]
fn a_service_request_can_need_an_authentication() {
    let mut bench = asking();
    let (challenge, expected) = common::challenge(2);
    let challenge = nas::AuthenticationRequest {
        key_set: KeySet::native(KEY_SET + 1).unwrap(),
        ..challenge
    };
    let mut forged = challenge.clone();
    let nas::AuthenticationChallenge::FiveGAka(content) = &mut forged.challenge else {
        panic!()
    };
    content.autn[15] ^= 1;
    bench.protected(forged);
    bench.wait(Duration::from_secs(14));
    bench.protected(challenge);
    bench.wait(Duration::from_secs(14));
    bench.network = Some(expected.security(NasAlgorithm::Aes));
    bench.protected(nas::SecurityModeCommand {
        key_set: KeySet::native(KEY_SET + 1).unwrap(),
        ..common::command(NasAlgorithm::Aes)
    });
    let did = bench.protected(service_accept(&[1]));
    assert_eq!(did, [SERVED, asked(2, 2, None)]);
}

#[test]
fn a_phone_that_asks_for_a_service_can_still_be_used() {
    let ended = SessionFailure::RegistrationEnded;
    for command in [Command::Register, Command::Deregister, Command::SwitchOff] {
        let mut bench = asking();
        let did = bench.tell(command);
        for expected in [Did::Left, not_opened(2, ended), dropped(1, ended)] {
            assert!(did.contains(&expected), "{did:?}");
        }
        assert!(did.iter().any(|did| matches!(did, Did::Connected(..))));
    }
    // No count is left for the request, so the keys are of no use any more.
    let mut bench = Bench::registered();
    bench.leave_counts(0);
    bench.radio(Downlink::Release);
    let did = bench.ask(1);
    let anew = Did::Reported(Event::Deregistered(Departure::ToRegisterAgain));
    assert!(did.contains(&anew), "{did:?}");
    assert!(matches!(did.last(), Some(Did::Connected(..))), "{did:?}");
    assert!(!bench.phone().is_registered());
}

#[test]
fn the_sessions_end_with_the_registration() {
    let ended = SessionFailure::RegistrationEnded;
    let several = || {
        let mut bench = Bench::open();
        bench.ask(2);
        bench
    };
    let mut bench = several();
    let did = bench.register();
    assert_eq!(
        did[..3],
        [Did::Left, dropped(1, ended), not_opened(2, ended)]
    );
    assert_eq!(bench.sessions(), NONE);

    let mut bench = several();
    let did = bench.protected(AuthenticationReject::default());
    let deregistered = Event::Deregistered(Departure::AuthenticationRejected);
    for expected in [
        dropped(1, ended),
        not_opened(2, ended),
        Did::Reported(deregistered),
    ] {
        assert!(did.contains(&expected), "{did:?}");
    }
    assert_eq!(did.len(), 3);
    bench.radio(Downlink::Release);
    assert_eq!(bench.wait(FOREVER), NOTHING);
}

#[test]
fn needs_a_registration() {
    let missing = SessionFailure::NotConnected;
    let mut left = Bench::registered();
    left.tell(Command::SwitchOff);
    for mut bench in [Bench::new(), left] {
        assert_eq!(bench.ask(1), [not_opened(1, missing)]);
        assert_eq!(bench.close(1), [not_closed(1, missing)]);
        bench.register();
        assert_eq!(bench.close(1), [not_closed(1, missing)]);
    }
}

#[test]
fn waits_until_the_phone_is_registered() {
    let mut bench = Bench::secured();
    assert_eq!(bench.ask(1), NOTHING);
    assert_eq!(bench.ask_for(2, Some(dnn("internet"))), NOTHING);
    assert_eq!(bench.ask(1), [not_opened(1, SessionFailure::InUse)]);

    let did = bench.protected(registration_accept());
    let asks = [asked(1, 1, None), asked(2, 2, Some(dnn("internet")))];
    assert!(did.ends_with(&asks), "{did:?}");
    assert_eq!(bench.smf(1, 1, accept()), [opened(1, &accept())]);
    assert_eq!(bench.sessions(), [1]);
}

#[test]
fn waits_for_the_next_try_to_register() {
    let mut bench = Bench::registering();
    assert_eq!(bench.ask(1), NOTHING);
    bench.radio(Downlink::Release);
    assert_eq!(bench.ask(2), NOTHING);

    // The phone tries again after ten seconds.
    let did = bench.wait(Duration::from_secs(10));
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    let did = authenticate_and_accept(&mut bench);
    let asks = [asked(1, 1, None), asked(2, 2, None)];
    assert!(did.ends_with(&asks), "{did:?}");
}

/// The network authenticates a phone that has asked to register, and accepts it.
fn authenticate_and_accept(bench: &mut Bench) -> Vec<Did> {
    let (challenge, expected) = common::challenge(1);
    bench.plain(challenge);
    bench.network = Some(expected.security(NasAlgorithm::Aes));
    bench.protected(common::command(NasAlgorithm::Aes));
    bench.protected(registration_accept())
}

/// Anyone could have sent the refusal, so the phone tries again after 30 to 60 minutes.
#[test]
fn waits_while_the_phone_doubts_a_refusal() {
    let mut bench = Bench::registering();
    let cause = GmmCause::IllegalUe;
    let did = bench.plain(RegistrationReject::new(cause));
    let Some(Did::Reported(Event::WillRetry { after })) = did.last() else {
        panic!("the phone does not try again: {did:?}")
    };
    bench.radio(Downlink::Release);
    assert_eq!(bench.ask(1), NOTHING);

    let did = bench.wait(*after);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    let did = authenticate_and_accept(&mut bench);
    assert!(did.ends_with(&[asked(1, 1, None)]), "{did:?}");
}

#[test]
fn waits_if_the_network_wants_the_phone_to_register_again() {
    let mut bench = Bench::registered();
    bench.protected(NetworkDeregistrationRequest {
        register_again: true,
        access: AccessType::ThreeGpp,
        cause: None,
        wait: None,
    });
    assert_eq!(bench.ask(1), NOTHING);

    let did = bench.radio(Downlink::Release);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    let did = bench.protected(registration_accept());
    assert!(did.ends_with(&[asked(1, 1, None)]), "{did:?}");
}

#[test]
fn a_session_that_waits_can_be_closed() {
    let mut bench = Bench::secured();
    bench.ask(1);
    let withdrawn = not_opened(1, SessionFailure::Withdrawn);
    assert_eq!(bench.close(1), [withdrawn]);
    let did = bench.protected(registration_accept());
    assert!(!did.contains(&asked(1, 1, None)), "{did:?}");
}

#[test]
fn to_close_a_session_that_waits_leaves_the_others_waiting() {
    let mut bench = Bench::secured();
    for session in [1, 2, 3] {
        assert_eq!(bench.ask(session), NOTHING);
    }
    let withdrawn = not_opened(2, SessionFailure::Withdrawn);
    assert_eq!(bench.close(2), [withdrawn]);

    let did = bench.protected(registration_accept());
    let asks: Vec<_> = did
        .iter()
        .skip_while(|did| **did != asked(1, 1, None))
        .collect();
    assert_eq!(asks, [&asked(1, 1, None), &asked(3, 2, None)]);
}

#[test]
fn stops_waiting_if_the_phone_will_not_register() {
    let ended = [not_opened(1, SessionFailure::RegistrationEnded)];
    let waiting = || {
        let mut bench = Bench::secured();
        assert_eq!(bench.ask(1), NOTHING);
        bench
    };
    let not_opened_in = |did: Vec<Did>| {
        let all = did.into_iter();
        all.filter(|did| matches!(did, Did::Reported(Event::SessionNotOpened { .. })))
            .collect::<Vec<_>>()
    };
    for command in [Command::Register, Command::Deregister, Command::SwitchOff] {
        assert_eq!(not_opened_in(waiting().tell(command)), ended);
    }
    // The network may say this for good, because the message is protected.
    let mut refused = waiting();
    assert_eq!(
        not_opened_in(refused.protected(AuthenticationReject::default())),
        ended
    );
    refused.radio(Downlink::Release);
    assert_eq!(refused.wait(FOREVER), NOTHING);
}

#[test]
fn a_number_stands_for_one_session() {
    let mut bench = Bench::open();
    assert_eq!(bench.ask(1), [not_opened(1, SessionFailure::InUse)]);
    assert_eq!(bench.close(2), [not_closed(2, SessionFailure::NotOpen)]);
    bench.ask(2);
    assert_eq!(bench.ask(2), [not_opened(2, SessionFailure::InUse)]);
    assert_eq!(bench.close(2), [not_closed(2, SessionFailure::NotOpen)]);
    bench.close(1);
    assert_eq!(bench.close(1), [not_closed(1, SessionFailure::NotOpen)]);
    assert_eq!(bench.sessions(), NONE);
}

#[test]
fn every_request_has_a_transaction_of_its_own() {
    // Session 1 was closed in transaction 2, and the network may repeat its command.
    let mut bench = Bench::closing();
    bench.smf(1, 2, release(SmCause::RegularDeactivation));
    // It stays in use.
    bench.ask(15);
    let cause = SmCause::NetworkFailure;
    let mut numbers = Vec::new();
    while numbers.len() < 300 {
        let did = bench.ask(2);
        let [Did::Said(Nas::UlNasTransport(transport))] = &did[..] else {
            panic!("{did:?}")
        };
        let request = sm::Message::decode(&transport.payload.0).unwrap();
        let number = request.transaction.unwrap().get();
        bench.smf(2, number, reject(cause));
        numbers.push(number);
    }
    let expected = (4..=254).chain([1]).chain(4..);
    assert!(
        numbers.iter().copied().eq(expected.take(300)),
        "{numbers:?}"
    );
}

#[test]
fn a_saved_phone_keeps_its_sessions() {
    let copy = |bench: &Bench| {
        let saved = serde_json::to_string(&bench.sim).unwrap();
        let sim: Sim<Phone> = serde_json::from_str(&saved).unwrap();
        let network = bench.network.clone();
        (
            saved,
            Bench {
                sim,
                network,
                listens: None,
                rests_at: None,
                sent: None,
            },
        )
    };
    let mut bench = Bench::open();
    bench.ask(2);
    bench.ask_for(3, Some(dnn("ims")));
    let refusal = EstablishmentReject {
        back_off: Some(BackOff::Seconds(60)),
        ..reject(SmCause::InsufficientResources)
    };
    bench.smf(3, 3, refusal);
    bench.close(1);

    let (saved, mut restored) = copy(&bench);
    assert_eq!(copy(&restored).0, saved);
    for bench in [&mut bench, &mut restored] {
        let ims = Some(dnn("ims"));
        let must_wait = [not_opened(3, SessionFailure::MustWait)];
        let did = bench.ask_for(3, ims.clone());
        assert_eq!(before_planning(&did, 3), must_wait);
        // Without a plan, it asks only when a step says so.
        assert_eq!(bench.close(3), withdrawn(3));
        assert_eq!(bench.smf(2, 2, accept()), [opened(2, &accept())]);
        assert_eq!(bench.wait(TIMER), [asked_to_close(1, 4)]);
        let regular = SmCause::RegularDeactivation;
        let closed = [completed(1, 4), released(1, regular)];
        assert_eq!(bench.smf(1, 4, release(regular)), closed);
        bench.wait(Duration::from_mins(1));
        assert_eq!(bench.ask_for(3, ims.clone()), [asked(3, 5, ims)]);
    }
    assert_eq!(copy(&restored).0, copy(&bench).0);
}
