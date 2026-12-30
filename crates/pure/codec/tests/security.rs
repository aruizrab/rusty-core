//! Protected messages, against captures of other cores and against an attacker.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{any, octets, samples};
use proptest::{prelude::*, sample::select};
use rusty_core_codec::nas::{
    AccessType, Algorithm, AuthenticationChallenge, AuthenticationRequest,
    ConfigurationUpdateCommand, DecodeError, DeregistrationRequest, GmmCause, GmmStatus,
    InitialMessage, KeySet, Message, NasContainer, NotImplemented, OpenError, Pdu, ProtectError,
    RegistrationComplete, RegistrationRequest, SecurityContext, SecurityHeader,
    SecurityModeComplete, Side, protect,
};
use rusty_core_codec::sbi::Challenge;
use rusty_core_crypto::{
    Direction, Milenage, NasAlgorithm, NasCount,
    key::{K, KAmf, KAusf, KNasEnc, KNasInt, KSeaf, Opc},
};

/// What a core sent to a phone, from tests/fixtures/captured.tsv of oxirush-nas
/// 0.8.0 (Apache-2.0). Its author captured this in a lab run on 2026-10-12.
struct Session {
    core: &'static str,
    /// Digits of the phone's SUPI.
    imsi: &'static str,
    /// The Authentication Request.
    challenge: &'static str,
    /// The first protected messages, in order.
    protected: &'static [&'static str],
}

const FREE5GC: Session = Session {
    core: "free5GC v4.2.3",
    imsi: "208930000000001",
    challenge: "7e00560002000021cd5c5af5444d91e369196d063119dbe820105fc2be10849080001296434701604095",
    protected: &[
        "7e03cfac058a007e005d2200022020e1360102",
        "7e029697855301e48857409cf124d617184068507f7fd6e4f5a38d2c6c2204a5ce35c1a65a981ef5f4a42304827a96b809e101",
        "7e02e5c298580227c904be33557faf09fe00e437815e01c6164d9b903f43ad32286e9dd83b7b76ac6a",
    ],
};

const OPEN5GS: Session = Session {
    core: "Open5GS v2.8.0",
    imsi: "208930000000004",
    challenge: "7e0056040200002175133de9fd02619bde7d955213102bef2010b5fe4f1a35b28000e2fbc62b0e7d9795",
    protected: &[
        "7e03f467c48c007e005d2204022020e1360102",
        "7e020ac5f57c019c79fb3501aad7b75ac3497f62b1123db596406be4fd5b7511be512fd0733d88b45796605d19a7e38130",
        "7e0219cf94d302dfba207c3026bf7c9c439be9aeafef8a085f92acde997ca644086ffb6c881e6278343f0f799329da309ada04",
        "7e023f3b50ed0377789177",
    ],
};

impl Session {
    /// The phone's side of the authentication. Its keys are the test keys in the
    /// sample configuration of `PacketRusher`, which played the phone.
    fn k_amf(&self) -> KAmf {
        let key = |hex| <[u8; 16]>::try_from(octets(hex)).unwrap();
        let sim = Milenage::new(
            &K::from_bytes(key("8baf473f2f8fd09487cccbd7097c6862")),
            &Opc::from_bytes(key("8e27b6af0e692e750f32667a3b14605d")),
        );
        let challenge = Message::decode(&octets(self.challenge)).unwrap();
        let Message::AuthenticationRequest(AuthenticationRequest {
            abba,
            challenge: AuthenticationChallenge::FiveGAka(Challenge { rand, autn }),
            ..
        }) = challenge
        else {
            panic!("not a challenge");
        };
        let network = "5G:mnc093.mcc208.3gppnetwork.org";
        let sqn_xor_ak = *autn.first_chunk().unwrap();
        let (ck, ik) = (sim.f3(&rand), sim.f4(&rand));
        let k_ausf = KAusf::derive(&ck, &ik, network, sqn_xor_ak).unwrap();
        let k_seaf = KSeaf::derive(&k_ausf, network).unwrap();
        KAmf::derive(&k_seaf, self.imsi, &abba).unwrap()
    }

    fn side(&self, side: Side, ciphering: NasAlgorithm) -> SecurityContext {
        SecurityContext::new(side, &self.k_amf(), ciphering)
    }
}

/// Both ends of a connection.
fn pair(ciphering: NasAlgorithm) -> (SecurityContext, SecurityContext) {
    let k_amf = KAmf::from_bytes([7; 32]);
    let side = |side| SecurityContext::new(side, &k_amf, ciphering);
    (side(Side::Phone), side(Side::Network))
}

/// One that asks for slices, which must not be sent in the clear.
fn request() -> RegistrationRequest {
    match samples::nas().swap_remove(0) {
        Message::RegistrationRequest(request) => request,
        other => panic!("not a request but {other:?}"),
    }
}

fn status(cause: GmmCause) -> Message {
    GmmStatus { cause }.into()
}

#[test]
fn a_phone_accepts_what_other_cores_sent() {
    // It is about names and time, which is not implemented here.
    let update = ConfigurationUpdateCommand::default();
    for session in [FREE5GC, OPEN5GS] {
        let mut phone = session.side(Side::Phone, NasAlgorithm::Aes);
        let mut received = session.protected.iter().map(|hex| phone.open(&octets(hex)));
        let mut next = || received.next().expect(session.core);

        let command = next().expect(session.core);
        let Message::SecurityModeCommand(command) = command else {
            panic!("{command:?}");
        };
        assert_eq!(command.ciphering, Algorithm::Aes);
        assert_eq!(command.integrity, Algorithm::Aes);
        let accept = next().expect(session.core);
        assert!(
            matches!(accept, Message::RegistrationAccept(_)),
            "{accept:?}"
        );
        assert_eq!(next(), Ok(update.clone().into()));
    }
}

#[test]
fn the_network_writes_the_octets_that_open5gs_wrote() {
    let mut network = OPEN5GS.side(Side::Network, NasAlgorithm::Aes);
    let message = status(GmmCause::DnnNotSupportedInSlice);
    let sent: Vec<_> = (0..4).map(|_| network.protect(&message).unwrap()).collect();
    assert_eq!(sent[3], octets(OPEN5GS.protected[3]));
}

/// There is no captured session with both directions. The expected octets come from
/// a program in Python, which also reproduces the codes of the captures above.
#[test]
fn the_phone_writes_the_expected_octets() {
    for (ciphering, complete, registered) in [
        (
            NasAlgorithm::Aes,
            "7e0467148df70089c794e300c96b2643",
            "7e0242e28ae601342f2f",
        ),
        (
            NasAlgorithm::Null,
            "7e04bed196d2007e005e7100037e0043",
            "7e02f00e4952017e0043",
        ),
    ] {
        let mut phone = OPEN5GS.side(Side::Phone, ciphering);
        let container = Some(NasContainer(vec![0x7E, 0, 0x43]));
        let message = SecurityModeComplete { container }.into();
        assert_eq!(phone.protect(&message), Ok(octets(complete)));
        let message = RegistrationComplete.into();
        assert_eq!(phone.protect(&message), Ok(octets(registered)));
    }
}

#[test]
fn a_replayed_message_is_refused() {
    for ciphering in [NasAlgorithm::Aes, NasAlgorithm::Null] {
        let (mut phone, mut network) = pair(ciphering);
        let message = RegistrationComplete.into();
        // More than once around the sequence number.
        let mut sent: Vec<Vec<u8>> = Vec::new();
        for _ in 0..600 {
            let octets = phone.protect(&message).unwrap();
            assert_eq!(network.open(&octets), Ok(message.clone()));
            sent.push(octets);
        }
        let before = network.clone();
        for octets in &sent {
            assert_eq!(network.open(octets), Err(OpenError::NotAuthentic));
        }
        assert_eq!(network, before);
    }
}

#[test]
fn lost_messages_do_no_harm_and_cannot_be_delivered_late() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    let message = RegistrationComplete.into();
    // With more, the sequence number no longer tells how many were lost.
    let lost: Vec<_> = (0..255).map(|_| phone.protect(&message).unwrap()).collect();
    let next = phone.protect(&message).unwrap();
    assert_eq!(network.open(&next), Ok(message));
    for octets in lost {
        assert_eq!(network.open(&octets), Err(OpenError::NotAuthentic));
    }
}

#[test]
fn a_sender_can_read_what_it_sent_lately() {
    let (_, mut network) = pair(NasAlgorithm::Aes);
    let message = status(GmmCause::IllegalUe);
    let mut sent: Vec<_> = (0..300)
        .map(|_| network.protect(&message).unwrap())
        .collect();
    for (count, octets) in sent.iter().enumerate() {
        let read = network.open_own(octets);
        if count < 300 - 256 {
            assert_eq!(read, Err(OpenError::NotAuthentic));
        } else {
            let (own, own_message) = read.unwrap();
            assert_eq!(usize::try_from(u32::from(own)), Ok(count));
            assert_eq!(own_message, message);
        }
    }
    let last = sent.last_mut().unwrap();
    *last.last_mut().unwrap() ^= 1;
    assert_eq!(network.open_own(last), Err(OpenError::NotAuthentic));
    // Not what the other side sent, or would send later.
    let (mut phone, fresh) = pair(NasAlgorithm::Aes);
    let theirs = phone.protect(&message).unwrap();
    assert_eq!(network.open_own(&theirs), Err(OpenError::NotAuthentic));
    assert_eq!(fresh.open_own(&sent[0]), Err(OpenError::NotAuthentic));
    assert_eq!(network.open_own(&[]), Err(OpenError::NotProtected));
}

#[test]
fn a_changed_message_is_refused_and_does_no_harm() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    let message = status(GmmCause::IllegalUe);
    let sent = phone.protect(&message).unwrap();
    let before = network.clone();
    // Octet 1 has the header type, which the code does not cover.
    for place in (0..sent.len()).filter(|place| *place != 1) {
        for bit in 0..8 {
            let mut changed = sent.clone();
            changed[place] ^= 1 << bit;
            let error = network.open(&changed).unwrap_err();
            assert_eq!(error.answer(), None);
        }
    }
    for end in 0..sent.len() {
        assert!(network.open(&sent[..end]).is_err());
    }
    let longer = [&sent[..], &[0]].concat();
    assert_eq!(network.open(&longer), Err(OpenError::NotAuthentic));

    assert_eq!(network, before);
    assert_eq!(network.open(&sent), Ok(message));
}

#[test]
fn another_header_type_is_refused() {
    // Without encryption, the message inside can be read whatever the header says.
    for message in samples::nas() {
        let (mut phone, network) = pair(NasAlgorithm::Null);
        let sent = phone.protect(&message).unwrap();
        let accepted = (0..16).filter(|header| {
            let mut changed = sent.clone();
            changed[1] = *header;
            network.clone().open(&changed).is_ok()
        });
        assert_eq!(accepted.collect::<Vec<_>>(), [sent[1]], "{message:?}");
    }
}

#[test]
fn a_changed_header_type_loses_only_that_message() {
    let (mut phone, mut network) = pair(NasAlgorithm::Null);
    let message = RegistrationComplete.into();
    let sent = phone.protect(&message).unwrap();
    let mut changed = sent.clone();
    changed[1] = SecurityHeader::Integrity as u8;
    let error = network.open(&changed).unwrap_err();
    assert_eq!((error, error.answer()), (OpenError::WrongProtection, None));
    // The code was right, so the count is used up.
    assert_eq!(network.open(&sent), Err(OpenError::NotAuthentic));
    let next = phone.protect(&message).unwrap();
    assert_eq!(network.open(&next), Ok(message));
}

#[test]
fn a_message_without_protection_is_refused() {
    let (_, mut network) = pair(NasAlgorithm::Null);
    for message in samples::nas() {
        let error = network.open(&message.encode().unwrap()).unwrap_err();
        assert_eq!(error, OpenError::NotProtected);
        assert_eq!(error.answer(), None);
    }
}

#[test]
fn a_message_from_elsewhere_is_refused() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    let message = RegistrationComplete.into();
    // Its own message, sent back.
    let own = network.protect(&message).unwrap();
    assert_eq!(network.open(&own), Err(OpenError::NotAuthentic));
    // Another phone's.
    let mut stranger = OPEN5GS.side(Side::Phone, NasAlgorithm::Aes);
    let foreign = stranger.protect(&message).unwrap();
    assert_eq!(network.open(&foreign), Err(OpenError::NotAuthentic));

    assert_eq!(phone.open(&own), Ok(message));
}

#[test]
fn an_authentic_message_with_a_fault_is_answered() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    // A Notification (TS 24.501 §9.7), which is not implemented here.
    let header = SecurityHeader::IntegrityCiphered;
    let octets = network.protect_anything(header, vec![0x7e, 0, 0x65, 1]);
    let octets = octets.unwrap();
    let error = phone.open(&octets).unwrap_err();
    let answer = status(GmmCause::MessageTypeNotImplemented);
    assert_eq!(error.answer(), Some(answer));
    // It counts as received, so a copy gets no second answer.
    let error = phone.open(&octets).unwrap_err();
    assert_eq!((error, error.answer()), (OpenError::NotAuthentic, None));
}

#[test]
fn the_security_mode_command_is_readable_before_it_is_checked() {
    let (_, mut network) = pair(NasAlgorithm::Aes);
    let command = samples::nas()
        .into_iter()
        .find(|message| matches!(message, Message::SecurityModeCommand(_)))
        .unwrap();
    let sent = network.protect(&command).unwrap();
    let Pdu::Protected(envelope) = Pdu::decode(&sent).unwrap() else {
        panic!("not protected");
    };
    assert_eq!(envelope.header(), SecurityHeader::IntegrityNewContext);
    assert_eq!(Message::decode(envelope.payload()), Ok(command));
}

/// What anyone on the way can read, and the rest under encryption.
#[test]
fn a_request_that_starts_a_connection_hides_only_what_it_must() {
    let request = request();
    assert!(request.requested_slices.is_some());
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    // The counts go on from the last connection.
    let last = phone.protect(&RegistrationComplete.into()).unwrap();
    network.open(&last).unwrap();

    let sent = phone.protect_initial(request.clone()).unwrap();

    let Pdu::Protected(envelope) = Pdu::decode(&sent).unwrap() else {
        panic!("not protected");
    };
    assert_eq!(envelope.header(), SecurityHeader::Integrity);
    assert_eq!(envelope.sequence_number(), 1);
    let Ok(Message::RegistrationRequest(readable)) = Message::decode(envelope.payload()) else {
        panic!("not readable");
    };
    let NasContainer(hidden) = readable.container.clone().unwrap();
    assert_eq!(
        RegistrationRequest {
            container: None,
            ..readable
        },
        request.cleartext()
    );
    let mut whole = Message::from(request.clone()).encode().unwrap();
    assert_ne!(hidden, whole);
    let k_nas_enc = KNasEnc::derive(&KAmf::from_bytes([7; 32]), NasAlgorithm::Aes);
    k_nas_enc.apply_nea2(NasCount::new(0, 1), Direction::Uplink, &mut whole);
    assert_eq!(hidden, whole);

    assert_eq!(network.open_initial(&sent), Ok(request.into()));
    assert_eq!(network.last_received(), Some(NasCount::new(0, 1)));
    assert_eq!(network.open_initial(&sent), Err(OpenError::NotAuthentic));
}

#[test]
fn knows_a_copy_of_what_it_accepted() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    let mut protect = || phone.protect_initial(request()).unwrap();
    let first = protect();
    assert!(!network.has_accepted(&first), "nothing came yet");
    network.open_initial(&first).unwrap();
    assert!(network.has_accepted(&first));
    let second = protect();
    assert!(!network.has_accepted(&second), "it is new");

    // Changed, or without protection.
    let mut changed = first.clone();
    *changed.last_mut().unwrap() ^= 1;
    assert!(!network.has_accepted(&changed));
    assert!(!network.has_accepted(&first[7..]));

    // After 255 others, the next message has the same sequence number.
    for _ in 0..255 {
        assert!(network.has_accepted(&first));
        network.open_initial(&protect()).unwrap();
    }
    assert!(!network.has_accepted(&first), "too old");
}

#[test]
fn a_request_without_secrets_has_no_container() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    let request = request().cleartext();
    let sent = phone.protect_initial(request.clone()).unwrap();
    let plain = Message::from(request.clone()).encode().unwrap();
    assert_eq!(sent[7..], plain);
    assert_eq!(network.open_initial(&sent), Ok(request.into()));
}

/// A phone that leaves has nothing to hide (TS 24.501 §4.4.6).
#[test]
fn a_phone_can_start_a_connection_to_leave() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    let request = DeregistrationRequest {
        switch_off: false,
        access: AccessType::ThreeGpp,
        key_set: KeySet::native(0),
        identity: request().identity,
    };
    let message = Message::from(request.clone());
    let sent = phone.protect_initial(request.clone()).unwrap();
    assert_eq!(sent[1], SecurityHeader::Integrity as u8);
    assert_eq!(sent[7..], message.encode().unwrap());
    assert_eq!(network.open_initial(&sent), Ok(request.into()));
    // On a secured connection, it is ciphered like any other message.
    let sent = phone.protect(&message).unwrap();
    assert_eq!(sent[1], SecurityHeader::IntegrityCiphered as u8);
    assert_eq!(network.open(&sent), Ok(message));
}

#[test]
fn a_request_on_a_secured_connection_is_ciphered_as_a_whole() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    let message = Message::from(request());
    let sent = phone.protect(&message).unwrap();
    assert_eq!(sent[1], SecurityHeader::IntegrityCiphered as u8);
    assert_ne!(sent[7..], message.encode().unwrap());
    assert_eq!(network.clone().open(&sent), Ok(message));
    // Each way to protect a request is refused in the place of the other.
    let wrong = Err(OpenError::WrongProtection);
    assert_eq!(network.open_initial(&sent), wrong);
    let sent = phone.protect_initial(request()).unwrap();
    assert_eq!(network.open(&sent), Err(OpenError::WrongProtection));
}

#[test]
fn a_changed_request_is_refused_but_can_still_be_read() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    let sent = phone.protect_initial(request()).unwrap();
    let before = network.clone();
    for place in (0..sent.len()).filter(|place| *place != 1) {
        let mut changed = sent.clone();
        changed[place] ^= 1;
        assert!(network.open_initial(&changed).is_err(), "octet {place}");
    }
    assert_eq!(network, before);

    // Keys that the network does not have.
    let mut stranger = OPEN5GS.side(Side::Phone, NasAlgorithm::Aes);
    let foreign = stranger.protect_initial(request()).unwrap();
    assert_eq!(network.open_initial(&foreign), Err(OpenError::NotAuthentic));
    let Ok(Pdu::Protected(envelope)) = Pdu::decode(&foreign) else {
        panic!("not protected");
    };
    let read = Message::decode(envelope.payload());
    assert!(
        matches!(read, Ok(Message::RegistrationRequest(read)) if read.identity == request().identity)
    );
    assert_eq!(network.open_initial(&sent), Ok(request().into()));
}

/// A phone that has the keys can still put anything into the container.
#[test]
fn a_container_must_hold_a_request() {
    let unknown = OpenError::Decode(DecodeError::UnknownType(0xFF));
    for (inside, error) in [
        (vec![0x7E, 0, 0x43], OpenError::WrongProtection),
        (vec![0x7E, 0, 0xFF], unknown),
    ] {
        let outside = RegistrationRequest {
            container: Some(NasContainer(inside)),
            ..request().cleartext()
        };
        let payload = Message::from(outside).encode().unwrap();
        let sent = protect(SecurityHeader::Integrity, 0, &payload, |covered| {
            let key = KNasInt::derive(&KAmf::from_bytes([7; 32]), NasAlgorithm::Aes);
            let count = NasCount::new(0, 0);
            *key.nia2(count, Direction::Uplink, covered).as_bytes()
        });
        let (_, mut network) = pair(NasAlgorithm::Null);
        assert_eq!(network.open_initial(&sent), Err(error));
    }
}

#[test]
fn a_message_that_cannot_be_sent_uses_up_no_count() {
    let (mut phone, _) = pair(NasAlgorithm::Aes);
    let before = phone.clone();
    let faulty = RegistrationRequest {
        requested_slices: Some(Vec::new()),
        ..request()
    };
    let error = phone.protect_initial(faulty).unwrap_err();
    assert!(matches!(error, ProtectError::Encode(_)), "{error:?}");
    let container = Some(NasContainer(Vec::new()));
    let faulty = SecurityModeComplete { container }.into();
    let error = phone.protect(&faulty).unwrap_err();
    assert!(matches!(error, ProtectError::Encode(_)), "{error:?}");
    assert_eq!(phone, before);
}

#[test]
fn a_restored_context_goes_on_where_it_was() {
    let (mut phone, mut network) = pair(NasAlgorithm::Aes);
    let message = RegistrationComplete.into();
    let first = phone.protect(&message).unwrap();
    network.open(&first).unwrap();

    let restore = |context: &SecurityContext| -> SecurityContext {
        serde_json::from_str(&serde_json::to_string(context).unwrap()).unwrap()
    };
    let (mut phone, mut network) = (restore(&phone), restore(&network));
    assert_eq!(network.open(&first), Err(OpenError::NotAuthentic));
    let second = phone.protect(&message).unwrap();
    assert_ne!(second, first);
    assert_eq!(network.open(&second), Ok(message));
}

#[test]
fn printing_a_context_shows_no_key() {
    let text = format!("{:?}", pair(NasAlgorithm::Aes).0);
    assert!(text.contains("KNasEnc(..)") && text.contains("KNasInt(..)"));
}

#[test]
fn only_implemented_algorithms_are_taken() {
    for algorithm in Algorithm::ALL {
        match NasAlgorithm::try_from(algorithm) {
            Ok(taken) => assert_eq!(Algorithm::from(taken), algorithm),
            Err(error) => assert_eq!(error, NotImplemented(algorithm)),
        }
    }
    let taken = Algorithm::ALL.map(|algorithm| NasAlgorithm::try_from(algorithm).is_ok());
    assert_eq!(taken.iter().filter(|taken| **taken).count(), 2);
}

proptest! {
    #[test]
    fn any_message_arrives(message in any::nas_message()) {
        for ciphering in [NasAlgorithm::Aes, NasAlgorithm::Null] {
            let (mut phone, mut network) = pair(ciphering);
            let sent = phone.protect(&message).unwrap();
            let plain = message.encode().unwrap();
            let secret = ciphering == NasAlgorithm::Aes
                && !matches!(message, Message::SecurityModeCommand(_));
            prop_assert_eq!(sent[7..] != plain[..], secret);
            prop_assert_eq!(network.open(&sent), Ok(message.clone()));
            let initial = match message.clone() {
                // A container inside another may not fit, and nobody sends one.
                Message::RegistrationRequest(request) => InitialMessage::from(RegistrationRequest {
                    container: None,
                    ..request
                }),
                Message::DeregistrationRequest(request) => request.into(),
                _ => continue,
            };
            let sent = phone.protect_initial(initial.clone()).unwrap();
            prop_assert_eq!(network.open_initial(&sent), Ok(initial));
        }
    }

    /// A phone that has the keys can still send nonsense.
    #[test]
    fn any_authentic_octets_are_handled(
        header in select(&[
            SecurityHeader::Integrity,
            SecurityHeader::IntegrityCiphered,
            SecurityHeader::IntegrityNewContext,
            SecurityHeader::IntegrityCipheredNewContext,
        ][..]),
        sequence_number: u8,
        kind in 0x41..0x70_u8,
        rest: Vec<u8>,
    ) {
        let (_, mut network) = pair(NasAlgorithm::Null);
        let payload = [&[0x7E, 0, kind][..], &rest].concat();
        let count = NasCount::new(0, sequence_number);
        let sent = protect(header, sequence_number, &payload, |covered| {
            let key = KNasInt::derive(&KAmf::from_bytes([7; 32]), NasAlgorithm::Aes);
            *key.nia2(count, Direction::Uplink, covered).as_bytes()
        });
        // The same, as the message that starts a connection.
        let initial = network.clone().open_initial(&sent);
        if let Ok(whole) = initial {
            prop_assert_eq!(header, SecurityHeader::Integrity);
            let whole = match whole {
                InitialMessage::Registration(request) => Message::from(request),
                InitialMessage::Deregistration(request) => request.into(),
                InitialMessage::Service(request) => request.into(),
            };
            let outside = Message::decode(&payload);
            let expected = match outside {
                Ok(Message::RegistrationRequest(mut request)) => match request.container.take() {
                    Some(container) => Message::decode(&container.0),
                    None => Ok(request.into()),
                },
                Ok(Message::ServiceRequest(mut request)) => match request.container.take() {
                    Some(container) => Message::decode(&container.0),
                    None => Ok(request.into()),
                },
                outside => outside,
            };
            prop_assert_eq!(expected, Ok(whole));
        }
        match network.open(&sent) {
            Ok(message) => prop_assert_eq!(Message::decode(&payload), Ok(message)),
            Err(OpenError::Decode(error)) => {
                prop_assert_eq!(Message::decode(&payload), Err(error));
            }
            Err(error) => prop_assert_eq!(error, OpenError::WrongProtection),
        }
        prop_assert_eq!(network.open(&sent), Err(OpenError::NotAuthentic));
    }
}
