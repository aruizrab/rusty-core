//! A scripted AUSF asks the UDM.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{cell::Cell, num::NonZeroU8, time::Duration};

use rusty_core_codec::{
    sbi::{
        RecoveryTime, Request, RequestId, Response, Resynchronization, SupiOrSuci,
        nudm::{
            AccessData, Allowed, AuthData, AuthEvent, DeregisterAmf, DeregisterSmf, Error,
            GenerateAuthData, GetAccessData, GetSessionData, HomeVector, RegisterAmf, RegisterSmf,
            SessionData, Vector,
        },
    },
    session::{Ambr, BitRate, SessionType, SliceRate, SliceRates, SscMode},
};
use rusty_core_crypto::{
    Milenage, Profile,
    key::{HomeNetworkPrivateKey, K, Opc},
};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{
    ConcealedMsin, Msin, Plmn, ProtectionScheme, SchemeOutput, ServingNetworkName, SmallMap, Suci,
    Supi, collections::BTreeMap,
};
use rusty_core_udm::{
    Authentication, Event, HomeNetworkKey, Message, Method, SequenceNumber, ServingSmf,
    SubscribedSlices, Subscriber, Timer, Udm,
};

const UDM: NodeId = NodeId::new(1, 0);
const AUSF: NodeId = NodeId::new(2, 0);
const ID: RequestId = RequestId(7);

fn supi() -> Supi {
    "imsi-999700000000001".parse().unwrap()
}

fn network(plmn: &str) -> ServingNetworkName {
    plmn.parse::<Plmn>().unwrap().into()
}

fn subscriber(sqn: u64) -> Subscriber {
    Subscriber {
        authentication: Authentication {
            method: Method::FiveGAka,
            k: K::from_bytes([0xab; 16]),
            opc: Opc::from_bytes([0xcd; 16]),
            sqn: sqn.try_into().unwrap(),
        },
        slices: SubscribedSlices::new(["1".parse().unwrap()], []).unwrap(),
        ue_ambr: session_data().ambr,
        data_networks: SmallMap::from([(
            "1".parse().unwrap(),
            SmallMap::from([("internet".parse().unwrap(), session_data())]),
        )]),
        slice_rates: None,
    }
}

const KEY_A: NonZeroU8 = NonZeroU8::MIN;
const KEY_B: NonZeroU8 = NonZeroU8::MAX;

fn home_network_keys() -> BTreeMap<NonZeroU8, HomeNetworkKey> {
    let key = |profile| HomeNetworkKey {
        profile,
        private_key: HomeNetworkPrivateKey::from_bytes([5; 32]),
    };
    BTreeMap::from([(KEY_A, key(Profile::A)), (KEY_B, key(Profile::B))])
}

/// What a phone of this home network makes of these octets.
fn conceal(key_id: NonZeroU8, input: &[u8]) -> Vec<u8> {
    let key = &home_network_keys()[&key_id];
    let public_key = key.private_key.public_key(key.profile).unwrap();
    public_key.conceal(input, |octets| octets.fill(6))
}

fn concealed(scheme: u8, key_id: NonZeroU8, output: Vec<u8>) -> SupiOrSuci {
    let scheme = ProtectionScheme::new(scheme).unwrap();
    let msin = ConcealedMsin::new(scheme, key_id, output).unwrap();
    let output = SchemeOutput::Concealed(msin);
    let plmn = "999-70".parse().unwrap();
    SupiOrSuci::Suci(Suci::new(plmn, "0".parse().unwrap(), output).unwrap())
}

fn session_data() -> SessionData {
    SessionData {
        types: Allowed {
            default: SessionType::Ipv4,
            other: vec![],
        },
        ssc_modes: Allowed {
            default: SscMode::Mode1,
            other: vec![SscMode::Mode2],
        },
        default_qos: None,
        ambr: None,
    }
}

/// What the UDM sent in answer to one message, and what it reported.
#[derive(Default)]
struct Log {
    sent: Vec<Message>,
    reported: Vec<Event>,
}

/// Fills a log with what the UDM sent to one node.
struct Answers {
    to: NodeId,
    log: Log,
}

impl Observer<Udm> for Answers {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } if event.node == UDM && to == self.to => {
                self.log.sent.push(message.with_keys().clone());
            }
            EventKind::Reported(report) => self.log.reported.push(report.clone()),
            _ => {}
        }
    }
}

struct Network(Sim<Udm>);

impl Network {
    fn new(subscriber: Subscriber) -> Self {
        let mut sim = Sim::new(1);
        let udm = Udm::new(BTreeMap::from([(supi(), subscriber)]), home_network_keys());
        sim.insert(UDM, udm, Time::ZERO).unwrap();
        Self(sim)
    }

    fn send(&mut self, message: Message) -> Log {
        self.send_from(AUSF, message)
    }

    fn send_from(&mut self, from: NodeId, message: Message) -> Log {
        let log = Log::default();
        let mut answers = Answers { to: from, log };
        self.0.send(from, UDM, message, &mut answers);
        self.0.run_until(Time::ZERO, &mut answers);
        answers.log
    }

    fn generate(&mut self, identity: SupiOrSuci) -> (Result<AuthData, Error>, Vec<Event>) {
        self.generate_after(identity, None)
    }

    fn generate_after(
        &mut self,
        identity: SupiOrSuci,
        resynchronization: Option<Resynchronization>,
    ) -> (Result<AuthData, Error>, Vec<Event>) {
        let operation = GenerateAuthData {
            identity,
            serving_network: network("999-70"),
            resynchronization,
        };
        let mut log = self.send(Message::GenerateAuthData(Request { id: ID, operation }));
        let Some(Message::GenerateAuthDataResponse(Response { id: ID, result, .. })) =
            log.sent.pop()
        else {
            panic!("no answer");
        };
        assert_eq!(log.sent, []);
        (result, log.reported)
    }

    fn confirm(&mut self, id: u64, event: &AuthEvent) -> (Result<(), Error>, Vec<Event>) {
        let (id, operation) = (RequestId(id), event.clone());
        let log = self.send(Message::ConfirmAuth(Request { id, operation }));
        let [Message::ConfirmAuthResponse(Response { id: to, result, .. })] = log.sent[..] else {
            panic!("unexpected {:?}", log.sent);
        };
        assert_eq!(to, id);
        (result, log.reported)
    }

    fn udm(&self) -> &Udm {
        self.0.node(UDM).unwrap()
    }

    fn sqn(&self) -> SequenceNumber {
        self.udm().subscriber(supi()).unwrap().authentication.sqn
    }
}

fn suci(text: &str) -> SupiOrSuci {
    SupiOrSuci::Suci(text.parse().unwrap())
}

#[test]
fn reads_the_identity_from_a_suci_with_the_null_scheme() {
    let mut network = Network::new(subscriber(0));
    let (result, reported) = network.generate(suci("suci-0-999-70-0-0-0-0000000001"));
    assert_eq!(result.unwrap().supi, Some(supi()));
    assert_eq!(reported, [Event::ChallengeMade(supi())]);
}

#[test]
fn reveals_a_concealed_identity() {
    let msin = "0000000001".parse::<Msin>().unwrap().to_packed();
    for (scheme, key_id) in [(1, KEY_A), (2, KEY_B)] {
        let mut network = Network::new(subscriber(0));
        let identity = concealed(scheme, key_id, conceal(key_id, &msin));
        let (result, reported) = network.generate(identity);
        assert_eq!(result.unwrap().supi, Some(supi()));
        assert_eq!(reported, [Event::ChallengeMade(supi())]);
    }
}

#[test]
fn does_not_say_what_is_wrong_with_a_concealed_identity() {
    let msin = "0000000001".parse::<Msin>().unwrap().to_packed();
    let good = conceal(KEY_A, &msin);
    let mut wrong_tag = good.clone();
    *wrong_tag.last_mut().unwrap() ^= 1;
    let mut wrong_key = good.clone();
    wrong_key[0] ^= 1;
    for output in [
        vec![1],
        good[..39].to_vec(),
        [&good[..], &[0]].concat(),
        wrong_tag,
        wrong_key,
        vec![0; 45],
        conceal(KEY_B, &msin),
        // Authentic, but no subscriber: nothing, a digit above 9, and too many digits
        // for an MSIN and an IMSI.
        conceal(KEY_A, &[]),
        conceal(KEY_A, &[0x1A]),
        conceal(KEY_A, &[0x11; 6]),
        conceal(KEY_A, &[0x11; 1000]),
    ] {
        let mut network = Network::new(subscriber(0));
        let (result, reported) = network.generate(concealed(1, KEY_A, output));
        let error = Error::InvalidSchemeOutput;
        assert_eq!(result, Err(error));
        assert_eq!(reported, [Event::Refused(error)]);
    }
}

#[test]
fn needs_a_key_for_the_scheme() {
    let other = NonZeroU8::new(2).unwrap();
    for (scheme, key_id, error) in [
        (1, other, Error::InvalidPublicKeyId),
        (1, KEY_B, Error::InvalidPublicKeyId),
        (2, KEY_A, Error::InvalidPublicKeyId),
        (3, KEY_A, Error::UnsupportedProtectionScheme),
        (15, other, Error::UnsupportedProtectionScheme),
    ] {
        let mut network = Network::new(subscriber(0));
        let (result, _) = network.generate(concealed(scheme, key_id, vec![0; 45]));
        assert_eq!(result, Err(error), "scheme {scheme}, key {key_id}");
    }
}

#[test]
fn a_home_network_key_is_saved_and_not_shown() {
    let key = &home_network_keys()[&KEY_A];
    let saved = serde_json::to_string(key).unwrap();
    assert!(saved.contains("050505"), "{saved}");
    let restored: HomeNetworkKey = serde_json::from_str(&saved).unwrap();
    assert_eq!(&restored, key);
    assert_eq!(
        format!("{key:?}"),
        "HomeNetworkKey { profile: A, private_key: HomeNetworkPrivateKey(..) }"
    );
}

#[test]
fn does_not_repeat_an_identity_that_the_request_had() {
    let mut network = Network::new(subscriber(0));
    let (result, _) = network.generate(SupiOrSuci::Supi(supi()));
    assert_eq!(result.unwrap().supi, None);
}

fn five_g_aka(result: Result<AuthData, Error>) -> HomeVector {
    match result.unwrap().vector {
        Vector::FiveGAka(vector) => vector,
        Vector::EapAkaPrime(vector) => panic!("EAP: {vector:?}"),
    }
}

#[test]
fn each_subscriber_has_its_method() {
    let mut eap = subscriber(0);
    eap.authentication.method = Method::EapAkaPrime;
    let mut network = Network::new(eap);
    let (result, _) = network.generate(SupiOrSuci::Supi(supi()));
    assert!(matches!(result.unwrap().vector, Vector::EapAkaPrime(_)));
}

#[test]
fn every_challenge_is_new() {
    let mut network = Network::new(subscriber(0));
    let (first, _) = network.generate(SupiOrSuci::Supi(supi()));
    assert_eq!(u64::from(network.sqn()), 33);
    let (second, _) = network.generate(SupiOrSuci::Supi(supi()));
    assert_eq!(u64::from(network.sqn()), 66);
    let (first, second) = (five_g_aka(first), five_g_aka(second));
    assert_ne!(first.challenge.rand, second.challenge.rand);
    assert_ne!(first.challenge.autn, second.challenge.autn);
}

#[test]
fn refuses_what_it_cannot_authenticate() {
    let last_sqn = (1 << 48) - 1;
    for (sqn, identity, error) in [
        (
            0,
            suci("suci-0-999-70-0-0-0-0000000002"),
            Error::UserNotFound,
        ),
        (
            0,
            SupiOrSuci::Supi("imsi-999700000000002".parse().unwrap()),
            Error::UserNotFound,
        ),
        (
            0,
            concealed(1, KEY_A, conceal(KEY_A, &[0x21])),
            Error::UserNotFound,
        ),
        (last_sqn, SupiOrSuci::Supi(supi()), Error::SystemFailure),
    ] {
        let mut network = Network::new(subscriber(sqn));
        let (result, reported) = network.generate(identity);
        assert_eq!(result, Err(error));
        assert_eq!(reported, [Event::Refused(error)]);
        assert_eq!(u64::from(network.sqn()), sqn);
    }
}

#[test]
fn keeps_the_last_result_for_each_phone_and_network() {
    let mut nodes = Network::new(subscriber(0));
    let failure = AuthEvent {
        supi: supi(),
        serving_network: network("999-70"),
        success: false,
        time: Duration::from_secs(1),
    };
    let success = AuthEvent {
        success: true,
        time: Duration::from_secs(2),
        ..failure.clone()
    };
    let elsewhere = AuthEvent {
        serving_network: network("001-01"),
        ..failure.clone()
    };
    for (id, event) in (1..).zip([&failure, &success, &elsewhere]) {
        let (result, reported) = nodes.confirm(id, event);
        assert_eq!(result, Ok(()));
        assert_eq!(reported, [Event::ResultRecorded(event.clone())]);
    }
    // A late copy of the first one.
    assert_eq!(nodes.confirm(1, &failure), (Ok(()), vec![]));
    let last = |plmn| nodes.udm().last_authentication(supi(), network(plmn));
    assert_eq!(last("999-70"), Some(&success));
    assert_eq!(last("001-01"), Some(&elsewhere));
    assert_eq!(last("001-02"), None);

    let saved = serde_json::to_string(nodes.udm()).unwrap();
    assert_eq!(&serde_json::from_str::<Udm>(&saved).unwrap(), nodes.udm());

    let stranger = AuthEvent {
        supi: "imsi-999700000000002".parse().unwrap(),
        ..failure
    };
    let (result, reported) = nodes.confirm(4, &stranger);
    assert_eq!(result, Err(Error::UserNotFound));
    assert_eq!(reported, [Event::Refused(Error::UserNotFound)]);
}

#[test]
fn tells_the_amf_what_a_phone_may_do_and_remembers_the_amf() {
    let slice_rates = SliceRates::new([SliceRate {
        slice: "1".parse().unwrap(),
        most: Ambr {
            downlink: BitRate::MAX,
            uplink: BitRate::MAX,
        },
    }]);
    assert!(slice_rates.is_some());
    let mut network = Network::new(Subscriber {
        slice_rates: slice_rates.clone(),
        ..subscriber(0)
    });
    let guami = "999-70-010041".parse().unwrap();
    let stranger = "imsi-999700000000002".parse().unwrap();
    let data = AccessData {
        slices: subscriber(0).slices,
        ue_ambr: subscriber(0).ue_ambr,
        slice_rates,
    };
    for (id, supi, registered, known) in [
        (RequestId(1), supi(), Ok(()), Ok(data)),
        (
            RequestId(2),
            stranger,
            Err(Error::UserNotFound),
            Err(Error::UserNotFound),
        ),
    ] {
        let operation = RegisterAmf {
            supi,
            guami,
            recovery_time: RecoveryTime::ZERO,
        };
        let log = network.send(Message::RegisterAmf(Request { id, operation }));
        let event = match registered {
            Ok(()) => Event::AmfRegistered { supi, guami },
            Err(error) => Event::Refused(error),
        };
        let result = registered;
        assert_eq!(
            log.sent,
            [Message::RegisterAmfResponse(Response {
                overload: None,
                id,
                result
            })]
        );
        assert_eq!(log.reported, [event]);
        assert_eq!(
            network.udm().serving_amf(supi),
            registered.ok().map(|()| guami)
        );

        let operation = GetAccessData { supi };
        let log = network.send(Message::GetAccessData(Request { id: ID, operation }));
        let (id, result) = (ID, known);
        assert_eq!(
            log.sent,
            [Message::GetAccessDataResponse(Response {
                overload: None,
                id,
                result
            })]
        );
    }
}

/// TS 29.503 §5.3.2.4.2. Only the pointer of the AMF may differ (§6.2.6.2.7).
#[test]
fn forgets_the_amf_only_for_that_amf() {
    let mut network = Network::new(subscriber(0));
    let stranger = "imsi-999700000000002".parse().unwrap();
    let mut ids = (0..).map(RequestId);
    let mut leave = |supi, guami: &str| {
        let operation = RegisterAmf {
            supi: self::supi(),
            guami: "999-70-010041".parse().unwrap(),
            recovery_time: RecoveryTime::ZERO,
        };
        let id = ids.next().unwrap();
        network.send(Message::RegisterAmf(Request { id, operation }));
        let guami = guami.parse().unwrap();
        let operation = DeregisterAmf {
            supi,
            guami,
            recovery_time: RecoveryTime::ZERO,
        };
        let mut ask = || {
            let id = ids.next().unwrap();
            let operation = operation.clone();
            let log = network.send(Message::DeregisterAmf(Request { id, operation }));
            let [Message::DeregisterAmfResponse(response)] = &log.sent[..] else {
                panic!("unexpected {:?}", log.sent);
            };
            assert_eq!(response.id, id);
            let serves = network.udm().serving_amf(self::supi()).is_some();
            (response.result, log.reported, serves)
        };
        [ask(), ask()]
    };
    let refused = |error| (Err(error), vec![Event::Refused(error)]);

    for guami in ["999-70-010041", "999-70-010042"] {
        let [first, second] = leave(supi(), guami);
        let events = vec![Event::AmfDeregistered(supi())];
        assert_eq!(first, (Ok(()), events, false), "{guami}");
        assert_eq!((second.0, second.1), refused(Error::ContextNotFound));
    }
    for (supi, guami, error) in [
        (supi(), "999-71-010041", Error::InvalidGuami),
        (supi(), "999-70-020041", Error::InvalidGuami),
        (supi(), "999-70-010081", Error::InvalidGuami),
        (stranger, "999-70-010041", Error::UserNotFound),
    ] {
        for (result, reported, serves) in leave(supi, guami) {
            assert_eq!((result, reported), refused(error), "{guami}");
            assert!(serves, "{guami}");
        }
    }
}

/// The AMF asks again if no answer comes, and both can arrive. The later one does not bring
/// back an AMF that has left the phone since, and does not remove one that has come back.
#[test]
fn a_copy_of_what_an_amf_said_counts_once() {
    let mut network = Network::new(subscriber(0));
    let guami = "999-70-010041".parse().unwrap();
    let operation = RegisterAmf {
        supi: supi(),
        guami,
        recovery_time: RecoveryTime::ZERO,
    };
    let register = Message::RegisterAmf(Request { id: ID, operation });
    let first = network.send(register.clone());
    assert_eq!(first.reported.len(), 1);
    let operation = DeregisterAmf {
        supi: supi(),
        guami,
        recovery_time: RecoveryTime::ZERO,
    };
    let id = RequestId(ID.0 + 1);
    let deregister = Message::DeregisterAmf(Request { id, operation });
    let left = network.send(deregister.clone());

    let copy = network.send(register);

    assert_eq!(copy.sent, first.sent);
    assert_eq!(copy.reported, []);
    assert_eq!(network.udm().serving_amf(supi()), None);

    let operation = RegisterAmf {
        supi: supi(),
        guami,
        recovery_time: RecoveryTime::ZERO,
    };
    let id = RequestId(ID.0 + 2);
    network.send(Message::RegisterAmf(Request { id, operation }));

    let copy = network.send(deregister);

    assert_eq!(copy.sent, left.sent);
    assert_eq!(copy.reported, []);
    assert_eq!(network.udm().serving_amf(supi()), Some(guami));
}

/// A repeated registration can overtake what the AMF said before. What it said last counts.
#[test]
fn an_older_request_of_an_amf_changes_nothing() {
    let guami = "999-70-010041".parse().unwrap();
    let amf = NodeId::new(4, 0);
    let register = |id| {
        let operation = RegisterAmf {
            supi: supi(),
            guami,
            recovery_time: RecoveryTime::ZERO,
        };
        let id = RequestId(id);
        Message::RegisterAmf(Request { id, operation })
    };
    let leave = |id| {
        let operation = DeregisterAmf {
            supi: supi(),
            guami,
            recovery_time: RecoveryTime::ZERO,
        };
        let id = RequestId(id);
        Message::DeregisterAmf(Request { id, operation })
    };
    let mut network = Network::new(subscriber(0));
    network.send_from(amf, register(5));

    let late = network.send_from(amf, leave(4)).reported;
    assert_eq!(late, [Event::Refused(Error::ContextNotFound)]);
    assert_eq!(network.send_from(amf, register(2)).reported, []);
    // It did not become the last word.
    let late = network.send_from(amf, leave(3)).reported;
    assert_eq!(late, [Event::Refused(Error::ContextNotFound)]);
    assert_eq!(network.udm().serving_amf(supi()), Some(guami));

    network.send_from(amf, leave(7));
    assert_eq!(network.udm().serving_amf(supi()), None);
    // Nor does one that arrives when the phone has left.
    let log = network.send_from(amf, register(6));
    assert_eq!((log.sent.len(), log.reported), (1, vec![]));
    assert_eq!(network.udm().serving_amf(supi()), None);
    network.send_from(amf, register(8));
    assert_eq!(network.udm().serving_amf(supi()), Some(guami));
}

/// Both are refused, or answered without effect, whichever of them there is something for.
#[test]
fn a_registration_that_arrives_after_its_end_does_not_count() {
    let (amf, smf) = (NodeId::new(4, 0), NodeId::new(3, 0));
    let (supi, session) = (supi(), "5".parse().unwrap());
    let guami = "999-70-010041".parse().unwrap();
    let recovery_time = RecoveryTime::ZERO;
    let of_phone = |id, is_end| {
        let id = RequestId(id);
        if is_end {
            let operation = DeregisterAmf {
                supi,
                guami,
                recovery_time,
            };
            return Message::DeregisterAmf(Request { id, operation });
        }
        let operation = RegisterAmf {
            supi,
            guami,
            recovery_time,
        };
        Message::RegisterAmf(Request { id, operation })
    };
    let of_session = |id, is_end| {
        let id = RequestId(id);
        if is_end {
            let operation = DeregisterSmf {
                supi,
                session,
                recovery_time,
            };
            return Message::DeregisterSmf(Request { id, operation });
        }
        let operation = RegisterSmf {
            supi,
            session,
            slice: "1".parse().unwrap(),
            dnn: "internet".parse().unwrap(),
            plmn: "999-70".parse().unwrap(),
            recovery_time,
        };
        Message::RegisterSmf(Request { id, operation })
    };
    let is_served = |network: &Network| {
        let udm = network.udm();
        let by_amf = udm.serving_amf(supi).is_some();
        (by_amf, udm.serving_smf(supi, session).is_some())
    };
    let mut network = Network::new(subscriber(0));
    // An end, one that is older and arrives later, and what they were for.
    for (id, is_end) in [(20, true), (10, true), (9, false), (15, false), (19, false)] {
        for (node, message) in [(amf, of_phone(id, is_end)), (smf, of_session(id, is_end))] {
            let log = network.send_from(node, message);
            let refused = is_end.then_some(Event::Refused(Error::ContextNotFound));
            assert_eq!(log.reported, Vec::from_iter(refused), "{id}");
        }
        assert_eq!(is_served(&network), (false, false), "{id}");
    }
    // A second end counts too.
    for (id, is_end, served) in [(30, true, false), (25, false, false), (31, false, true)] {
        network.send_from(amf, of_phone(id, is_end));
        network.send_from(smf, of_session(id, is_end));
        assert_eq!(is_served(&network), (served, served), "{id}");
    }
}

/// The same for an SMF and a session.
#[test]
fn an_older_request_of_an_smf_changes_nothing() {
    let (smf, other) = (NodeId::new(3, 0), NodeId::new(3, 1));
    let session = "5".parse().unwrap();
    let register = |id| {
        let operation = RegisterSmf {
            supi: supi(),
            session,
            slice: "1".parse().unwrap(),
            dnn: "internet".parse().unwrap(),
            plmn: "999-70".parse().unwrap(),
            recovery_time: RecoveryTime::ZERO,
        };
        let id = RequestId(id);
        Message::RegisterSmf(Request { id, operation })
    };
    let leave = |id| {
        let operation = DeregisterSmf {
            supi: supi(),
            session,
            recovery_time: RecoveryTime::ZERO,
        };
        let id = RequestId(id);
        Message::DeregisterSmf(Request { id, operation })
    };
    let refused = [Event::Refused(Error::ContextNotFound)];
    let mut network = Network::new(subscriber(0));
    network.send_from(smf, register(5));
    assert_eq!(network.send_from(smf, leave(4)).reported, refused);
    assert_eq!(network.send_from(smf, register(3)).reported, []);
    assert!(network.udm().serving_smf(supi(), session).is_some());

    let left = network.send_from(smf, leave(7));
    assert_eq!(left.reported.len(), 1);
    for late in [register(5), register(6), leave(7)] {
        let log = network.send_from(smf, late);
        assert_eq!((log.sent.len(), log.reported), (1, vec![]));
        assert_eq!(network.udm().serving_smf(supi(), session), None);
    }
    assert_eq!(network.send_from(smf, leave(8)).reported, refused);

    for late in [register(7), register(8)] {
        assert_eq!(network.send_from(smf, late).reported, []);
    }

    // The numbers of another one say nothing.
    network.send_from(other, register(1));
    let serving = network.udm().serving_smf(supi(), session).unwrap();
    assert_eq!(serving.smf, other);
}

/// Two SMFs, of which the second takes a session over from the first.
#[test]
fn remembers_which_smf_serves_a_session() {
    let mut ids = (100..).map(RequestId);
    // Each request has a number of its own, which the answers here do not show.
    let mut ask = |network: &mut Network, smf: NodeId, mut message: Message| {
        let (Message::RegisterSmf(Request { id, .. }) | Message::DeregisterSmf(Request { id, .. })) =
            &mut message
        else {
            panic!("unexpected {message:?}");
        };
        *id = ids.next().unwrap();
        let mut log = network.send_from(smf, message);
        for answer in &mut log.sent {
            if let Message::RegisterSmfResponse(Response { id, .. })
            | Message::DeregisterSmfResponse(Response { id, .. }) = answer
            {
                *id = ID;
            }
        }
        (log.sent, log.reported)
    };
    let (first, second) = (NodeId::new(3, 0), NodeId::new(3, 1));
    let session = "5".parse().unwrap();
    let register_for = |supi, dnn: &str| {
        let operation = RegisterSmf {
            supi,
            session,
            slice: "1".parse().unwrap(),
            dnn: dnn.parse().unwrap(),
            plmn: "999-70".parse().unwrap(),
            recovery_time: RecoveryTime::ZERO,
        };
        Message::RegisterSmf(Request { id: ID, operation })
    };
    let register = |supi| register_for(supi, "internet");
    let registered = |result| {
        Message::RegisterSmfResponse(Response {
            overload: None,
            id: ID,
            result,
        })
    };
    let deregister = |supi, session: &str| {
        let session = session.parse().unwrap();
        let operation = DeregisterSmf {
            supi,
            session,
            recovery_time: RecoveryTime::ZERO,
        };
        Message::DeregisterSmf(Request { id: ID, operation })
    };
    let deregistered = |result| {
        Message::DeregisterSmfResponse(Response {
            overload: None,
            id: ID,
            result,
        })
    };
    let mut network = Network::new(subscriber(0));

    for smf in [first, second] {
        let (sent, reported) = ask(&mut network, smf, register(supi()));
        assert_eq!(sent, [registered(Ok(()))]);
        let supi = supi();
        assert_eq!(reported, [Event::SmfRegistered { supi, session, smf }]);
        let serving = ServingSmf {
            smf,
            slice: "1".parse().unwrap(),
            dnn: "internet".parse().unwrap(),
            plmn: "999-70".parse().unwrap(),
        };
        assert_eq!(network.udm().serving_smf(supi, session), Some(&serving));
    }

    // The phone may not use this data network, so nothing changes.
    let (sent, _) = ask(&mut network, first, register_for(supi(), "company"));
    assert_eq!(sent, [registered(Err(Error::DnnNotAllowed))]);

    // The first one does not serve it any more, and nobody serves another session.
    for (smf, number) in [(first, "5"), (second, "6")] {
        let (sent, reported) = ask(&mut network, smf, deregister(supi(), number));
        assert_eq!(sent, [deregistered(Err(Error::ContextNotFound))]);
        assert_eq!(reported, [Event::Refused(Error::ContextNotFound)]);
        assert!(network.udm().serving_smf(supi(), session).is_some());
    }

    let (sent, reported) = ask(&mut network, second, deregister(supi(), "5"));
    assert_eq!(sent, [deregistered(Ok(()))]);
    let gone = Event::SmfDeregistered {
        supi: supi(),
        session,
    };
    assert_eq!(reported, [gone]);
    assert_eq!(network.udm().serving_smf(supi(), session), None);
    let (sent, _) = ask(&mut network, second, deregister(supi(), "5"));
    assert_eq!(sent, [deregistered(Err(Error::ContextNotFound))]);

    let stranger = "imsi-999700000000002".parse().unwrap();
    let (sent, _) = ask(&mut network, first, register(stranger));
    assert_eq!(sent, [registered(Err(Error::UserNotFound))]);
    let (sent, _) = ask(&mut network, first, deregister(stranger, "5"));
    assert_eq!(sent, [deregistered(Err(Error::UserNotFound))]);
}

#[test]
fn tells_an_smf_which_sessions_a_phone_may_have() {
    let mut network = Network::new(subscriber(0));
    let mut ask = |supi: &str, slice: &str, dnn: &str| {
        let operation = GetSessionData {
            supi: supi.parse().unwrap(),
            slice: slice.parse().unwrap(),
            dnn: dnn.parse().unwrap(),
        };
        let request = Message::GetSessionData(Request { id: ID, operation });
        let log = network.send(request);
        let [Message::GetSessionDataResponse(response)] = &log.sent[..] else {
            panic!("{:?}", log.sent);
        };
        assert_eq!(response.id, ID);
        let error = response.result.as_ref().err();
        let reported: Vec<_> = error.map(|&e| Event::Refused(e)).into_iter().collect();
        assert_eq!(log.reported, reported);
        response.result.clone()
    };
    let (known, stranger) = ("imsi-999700000000001", "imsi-999700000000002");
    assert_eq!(ask(known, "1", "Internet"), Ok(session_data()));
    let not_found = Err(Error::DataNotFound);
    assert_eq!(ask(known, "1", "company"), not_found);
    assert_eq!(ask(known, "2", "internet"), not_found);
    let nobody = Err(Error::UserNotFound);
    assert_eq!(ask(stranger, "1", "internet"), nobody);
}

#[test]
fn drops_answers_to_questions_it_never_asked() {
    let mut network = Network::new(subscriber(0));
    let answer = Response {
        overload: None,
        id: ID,
        result: Ok(()),
    };
    let log = network.send(Message::ConfirmAuthResponse(answer));
    assert_eq!(log.sent, []);
    assert_eq!(log.reported, [Event::Ignored]);
}

/// What a phone says that accepted `sqn` last (TS 33.102 §6.3.3).
fn behind(sqn: u64) -> Resynchronization {
    let milenage = Milenage::new(&K::from_bytes([0xab; 16]), &Opc::from_bytes([0xcd; 16]));
    let (rand, [_, _, sqn @ ..]) = ([7; 16], sqn.to_be_bytes());
    let hidden = milenage.f5_star(&rand).mask(sqn);
    let code = milenage.f1_star(&rand, sqn, [0, 0]);
    let auts = [&hidden[..], code.as_bytes()].concat();
    Resynchronization {
        rand,
        auts: auts.try_into().unwrap(),
    }
}

/// TS 33.102 §6.3.5.
#[test]
fn goes_on_with_the_number_of_a_phone_that_cannot_use_its_own() {
    let far_ahead = ((1 << 28) + 1) << 5;
    for (stored, of_phone, next) in [
        (0, 40 << 5 | 3, 41 << 5 | 4),
        (far_ahead, 1 << 5 | 1, 2 << 5 | 2),
    ] {
        let mut network = Network::new(subscriber(stored));
        let (result, reported) =
            network.generate_after(SupiOrSuci::Supi(supi()), Some(behind(of_phone)));
        assert!(result.is_ok());
        let events = [Event::Resynchronized(supi()), Event::ChallengeMade(supi())];
        assert_eq!(reported, events);
        assert_eq!(u64::from(network.sqn()), next);
    }
}

#[test]
fn keeps_its_number_if_it_fits_or_the_request_is_forged() {
    let mut forged = behind(40 << 5);
    forged.auts[13] ^= 1;
    // The second is a phone that got two challenges in the wrong order, the third one
    // that missed two.
    for request in [forged, behind(5 << 5), behind(3 << 5)] {
        let mut network = Network::new(subscriber(5 << 5));
        let (_, reported) = network.generate_after(SupiOrSuci::Supi(supi()), Some(request));
        assert_eq!(reported, [Event::ChallengeMade(supi())]);
        assert_eq!(u64::from(network.sqn()), 6 << 5 | 1);
    }
}

/// TS 23.527 §6.4.2. What came from its former life does not count any more.
#[test]
fn an_amf_or_smf_that_restarted_serves_nobody() {
    let started = |second| RecoveryTime(Duration::from_secs(second));
    let phones =
        [1, 2, 3].map(|number| -> Supi { format!("imsi-99970000000000{number}").parse().unwrap() });
    let subscribers = phones.map(|supi| (supi, subscriber(0))).into();
    let mut sim = Sim::new(1);
    let udm = Udm::new(subscribers, home_network_keys());
    sim.insert(UDM, udm, Time::ZERO).unwrap();
    let mut network = Network(sim);

    let mut ids = (0..).map(RequestId);
    let mut serve_phone = |node, guami: &str, supi, second| {
        let operation = RegisterAmf {
            supi,
            guami: guami.parse().unwrap(),
            recovery_time: started(second),
        };
        let id = ids.next().unwrap();
        let log = network.send_from(node, Message::RegisterAmf(Request { id, operation }));
        let [Message::RegisterAmfResponse(response)] = &log.sent[..] else {
            panic!("unexpected {:?}", log.sent);
        };
        let served = phones.map(|supi| network.udm().serving_amf(supi).is_some());
        (response.result, log.reported, served)
    };
    let (amf, other) = (NodeId::new(4, 0), NodeId::new(4, 1));
    let (guami, other_guami) = ("999-70-010041", "999-70-010081");
    serve_phone(amf, guami, phones[0], 5).0.unwrap();
    serve_phone(other, other_guami, phones[1], 5).0.unwrap();
    let registered = Event::AmfRegistered {
        supi: phones[2],
        guami: guami.parse().unwrap(),
    };
    let gone = Event::AmfDeregistered(phones[0]);
    let expected = vec![Event::PeerRestarted(amf), gone, registered];
    let served = [false, true, true];
    assert_eq!(
        serve_phone(amf, guami, phones[2], 9),
        (Ok(()), expected, served)
    );
    let refused = || {
        (
            Err(Error::SystemFailure),
            vec![Event::Refused(Error::SystemFailure)],
        )
    };
    let (error, events) = refused();
    assert_eq!(
        serve_phone(amf, guami, phones[0], 5),
        (error, events, served)
    );

    let mut ids = (100..).map(RequestId);
    let mut serve_session = |smf, supi, session: &str, second| {
        let operation = RegisterSmf {
            supi,
            session: session.parse().unwrap(),
            slice: "1".parse().unwrap(),
            dnn: "internet".parse().unwrap(),
            plmn: "999-70".parse().unwrap(),
            recovery_time: started(second),
        };
        let id = ids.next().unwrap();
        let log = network.send_from(smf, Message::RegisterSmf(Request { id, operation }));
        let [Message::RegisterSmfResponse(response)] = &log.sent[..] else {
            panic!("unexpected {:?}", log.sent);
        };
        let sessions = ["5", "6"].map(|session| session.parse().unwrap());
        let serving = |supi| {
            sessions.map(|session| {
                let serving = network.udm().serving_smf(supi, session);
                serving.map(|serving| serving.smf)
            })
        };
        (response.result, log.reported, phones.map(serving))
    };
    let (smf, other) = (NodeId::new(3, 0), NodeId::new(3, 1));
    serve_session(smf, phones[0], "5", 5).0.unwrap();
    serve_session(other, phones[0], "6", 5).0.unwrap();
    serve_session(smf, phones[1], "5", 5).0.unwrap();
    let gone = |supi: Supi| Event::SmfDeregistered {
        supi,
        session: "5".parse().unwrap(),
    };
    let registered = Event::SmfRegistered {
        supi: phones[2],
        session: "6".parse().unwrap(),
        smf,
    };
    let restarted = Event::PeerRestarted(smf);
    let expected = vec![restarted, gone(phones[0]), gone(phones[1]), registered];
    let serving = [[None, Some(other)], [None, None], [None, Some(smf)]];
    let answer = serve_session(smf, phones[2], "6", 9);
    assert_eq!(answer, (Ok(()), expected, serving));
    let (error, events) = refused();
    let answer = serve_session(smf, phones[0], "5", 5);
    assert_eq!(answer, (error, events, serving));
}

/// The restarted function serves the phone again when the request of its former life arrives.
#[test]
fn a_late_deregistration_does_not_end_what_came_after_a_restart() {
    let started = |second| RecoveryTime(Duration::from_secs(second));
    let (amf, smf) = (NodeId::new(4, 0), NodeId::new(3, 0));
    let (supi, session) = (supi(), "5".parse().unwrap());
    let guami = "999-70-010041".parse().unwrap();
    let mut network = Network::new(subscriber(0));
    let ask = |network: &mut Network, node, message| {
        let log = network.send_from(node, message);
        assert_eq!(log.sent.len(), 1);
        let is_served = (
            network.udm().serving_amf(supi).is_some(),
            network.udm().serving_smf(supi, session).is_some(),
        );
        (log.reported, is_served)
    };
    // They count up, also after a restart.
    let last = Cell::new(0);
    let next_id = || {
        last.set(last.get() + 1);
        RequestId(last.get())
    };
    let register = |network: &mut Network, second| {
        let recovery_time = started(second);
        let operation = RegisterAmf {
            supi,
            guami,
            recovery_time,
        };
        let id = next_id();
        ask(
            network,
            amf,
            Message::RegisterAmf(Request { id, operation }),
        );
        let operation = RegisterSmf {
            supi,
            session,
            slice: "1".parse().unwrap(),
            dnn: "internet".parse().unwrap(),
            plmn: "999-70".parse().unwrap(),
            recovery_time,
        };
        let id = next_id();
        ask(
            network,
            smf,
            Message::RegisterSmf(Request { id, operation }),
        )
        .1
    };
    let amf_leaves = |second| {
        let id = next_id();
        let operation = DeregisterAmf {
            supi,
            guami,
            recovery_time: started(second),
        };
        Message::DeregisterAmf(Request { id, operation })
    };
    let smf_leaves = |second| {
        let id = next_id();
        let operation = DeregisterSmf {
            supi,
            session,
            recovery_time: started(second),
        };
        Message::DeregisterSmf(Request { id, operation })
    };
    register(&mut network, 5);
    assert_eq!(register(&mut network, 9), (true, true));
    let refused = vec![Event::Refused(Error::ContextNotFound)];
    let expected = (refused.clone(), (true, true));
    assert_eq!(ask(&mut network, amf, amf_leaves(5)), expected);
    assert_eq!(ask(&mut network, smf, smf_leaves(5)), expected);

    // It restarted once more, which this shows too.
    let after = |node, gone| {
        let error = Event::Refused(Error::ContextNotFound);
        vec![Event::PeerRestarted(node), gone, error]
    };
    let (reported, served) = ask(&mut network, amf, amf_leaves(12));
    assert_eq!(reported, after(amf, Event::AmfDeregistered(supi)));
    assert_eq!(served, (false, true));
    let (reported, served) = ask(&mut network, smf, smf_leaves(12));
    assert_eq!(
        reported,
        after(smf, Event::SmfDeregistered { supi, session })
    );
    assert_eq!(served, (false, false));

    // In time, it ends what it says.
    assert_eq!(register(&mut network, 12), (true, true));
    assert_eq!(ask(&mut network, amf, amf_leaves(12)).1, (false, true));
    assert_eq!(ask(&mut network, smf, smf_leaves(12)).1, (false, false));
}
