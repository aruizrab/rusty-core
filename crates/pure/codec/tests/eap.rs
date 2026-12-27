//! EAP packets, octet by octet.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use proptest::{collection::vec, prelude::*};
use rusty_core_codec::{
    eap::{self, ChallengeRequest, Message, Packet, Unreadable},
    nas,
};
use rusty_core_crypto::key::{KAut, Res};

const RAND: [u8; 16] = [0x11; 16];
const AUTN: [u8; 16] = [0x22; 16];
const NETWORK: &[u8] = b"5G:mnc070.mcc999.3gppnetwork.org";

fn key() -> KAut {
    KAut::from_bytes([5; 32])
}

fn octets(hex: &str) -> Vec<u8> {
    let digits: Vec<_> = hex.chars().filter(|it| !it.is_whitespace()).collect();
    let octet = |pair: &[char]| u8::from_str_radix(&String::from_iter(pair), 16).unwrap();
    digits.chunks(2).map(octet).collect()
}

fn packet(hex: &str) -> Packet {
    octets(hex).try_into().unwrap()
}

/// A packet of EAP-AKA' with these attributes and the right length.
fn aka(code: u8, subtype: u8, attributes: &str) -> Packet {
    let attributes = octets(attributes);
    let len = u8::try_from(8 + attributes.len()).unwrap();
    let start = [code, 7, 0, len, 50, subtype, 0, 0];
    [&start[..], &attributes].concat().try_into().unwrap()
}

fn request() -> ChallengeRequest {
    ChallengeRequest {
        rand: RAND,
        autn: AUTN,
        kdfs: vec![eap::KDF],
        network: NETWORK.to_vec(),
    }
}

/// The layouts are those of RFC 4187 §8.1, §9 and §10, and of RFC 5448 §3.1 and §3.2.
#[test]
fn writes_the_octets_of_the_specifications() {
    let written = request().packet(7, &key());
    let (start, code) = written.octets().split_last_chunk::<16>().unwrap();
    let expected = octets(
        "01 07 006C 32 01 0000
         01 05 0000 11111111111111111111111111111111
         02 05 0000 22222222222222222222222222222222
         18 01 0001
         17 09 0020 35473A6D6E633037302E6D63633939392E336770706E6574776F726B2E6F7267
         0B 05 0000",
    );
    assert_eq!(start, expected);
    // It covers the packet with zeros in its place.
    assert_eq!(*code, key().code(&[start, &[0; 16]].concat()));

    let response = eap::challenge_response(7, &Res::from_bytes([0xAB; 8]), &key());
    let (start, _) = response.octets().split_last_chunk::<16>().unwrap();
    let expected = "02 07 0028 32 01 0000 03 03 0040 ABABABABABABABAB 0B 05 0000";
    assert_eq!(start, octets(expected));

    let auts = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
    for (written, expected) in [
        (
            eap::synchronization_failure(7, auts, &[1]),
            "02 07 001C 32 04 0000 04 04 0102030405060708090A0B0C0D0E 18 01 0001",
        ),
        (eap::authentication_reject(7), "02 07 0008 32 02 0000"),
        (eap::client_error(7), "02 07 000C 32 0E 0000 16 01 0000"),
        (
            eap::failure_notification(7),
            "01 07 000C 32 0C 0000 0C 01 4000",
        ),
        (eap::notification_response(7), "02 07 0008 32 0C 0000"),
        (eap::nak(7), "02 07 0006 03 32"),
        (eap::success(7), "03 07 0004"),
        (eap::failure(7), "04 07 0004"),
    ] {
        assert_eq!(written, packet(expected));
    }
}

#[test]
fn reads_what_it_writes() {
    let res = Res::from_bytes([0xAB; 8]);
    let auts = [3; 14];
    let kdfs = vec![1, 2];
    for (written, message) in [
        (
            request().packet(7, &key()),
            Message::ChallengeRequest(request()),
        ),
        (
            eap::challenge_response(7, &res, &key()),
            Message::ChallengeResponse {
                res: res.clone(),
                kdfs: vec![],
            },
        ),
        (
            eap::synchronization_failure(7, auts, &kdfs),
            Message::SynchronizationFailure { auts, kdfs },
        ),
        (eap::authentication_reject(7), Message::AuthenticationReject),
        (eap::client_error(7), Message::ClientError(0)),
        (
            eap::failure_notification(7),
            Message::NotificationRequest(16_384),
        ),
        (eap::notification_response(7), Message::NotificationResponse),
        (eap::nak(7), Message::Nak),
        (eap::success(7), Message::Success),
        (eap::failure(7), Message::Failure),
    ] {
        assert_eq!(Message::read(&written), Ok(message));
        assert_eq!(written.identifier(), 7);
    }
}

/// Names of other lengths are filled up with zeros (RFC 5448 §3.1).
#[test]
fn a_name_of_any_length_comes_back() {
    for len in 0..=9 {
        let network = vec![b'a'; len];
        let request = ChallengeRequest {
            network,
            ..request()
        };
        let written = request.packet(7, &key());
        assert!(written.octets().len().is_multiple_of(4));
        assert_eq!(
            Message::read(&written),
            Ok(Message::ChallengeRequest(request))
        );
    }
}

#[test]
fn a_code_protects_every_octet() {
    for genuine in [
        request().packet(7, &key()),
        eap::challenge_response(7, &Res::from_bytes([1; 8]), &key()),
    ] {
        assert!(genuine.is_authentic(&key()));
        assert!(!genuine.is_authentic(&KAut::from_bytes([6; 32])));
        for i in 0..genuine.octets().len() {
            let mut changed = genuine.octets().to_vec();
            changed[i] ^= 1;
            let changed = Packet::try_from(changed);
            assert!(!changed.is_ok_and(|it| it.is_authentic(&key())), "{i}");
        }
    }
    assert!(!eap::authentication_reject(7).is_authentic(&key()));
    assert!(!eap::success(7).is_authentic(&key()));
}

#[test]
fn the_length_has_to_be_right() {
    for hex in ["", "03 07 00", "03 07 0003", "03 07 0005", "03 07 0004 00"] {
        assert!(Packet::try_from(octets(hex)).is_err(), "{hex}");
    }
    let of = |len: u16| {
        let mut octets = vec![0; len.into()];
        octets[..4].copy_from_slice(&[[2, 7], len.to_be_bytes()].concat());
        Packet::try_from(octets)
    };
    assert!(of(1500).is_ok());
    assert!(of(1501).is_err(), "more than fits in a NAS message");
}

#[test]
fn only_a_response_with_the_same_number_answers() {
    let request = eap::failure_notification(7);
    assert!(request.is_request());
    assert!(eap::notification_response(7).answers(&request));
    assert!(!eap::notification_response(8).answers(&request));
    assert!(!request.answers(&request));
    assert!(!eap::success(7).answers(&request));
    assert!(!eap::success(7).is_request());
}

#[test]
fn refuses_what_it_does_not_understand() {
    const RAND: &str = "01050000 11111111111111111111111111111111";
    const AUTN: &str = "02050000 22222222222222222222222222222222";
    const MAC: &str = "0B050000 00000000000000000000000000000000";
    const KDF: &str = "18010001";
    const NAME: &str = "17020003 61626300";
    let request = |parts: &[&str]| Message::read(&aka(1, 1, &parts.concat()));
    assert!(request(&[RAND, AUTN, KDF, NAME, MAC]).is_ok());
    // The order does not matter, and nobody has to know this one (RFC 4187 §8.1).
    assert!(request(&[MAC, NAME, KDF, "80010000", AUTN, RAND]).is_ok());
    for parts in [
        // One is missing.
        &[AUTN, KDF, NAME, MAC][..],
        &[RAND, KDF, NAME, MAC],
        &[RAND, AUTN, KDF, MAC],
        &[RAND, AUTN, KDF, NAME],
        // One is there twice, or is unknown.
        &[RAND, RAND, AUTN, KDF, NAME, MAC],
        &[RAND, AUTN, KDF, NAME, MAC, MAC],
        &[RAND, AUTN, KDF, NAME, MAC, "7F010000"],
        // AT_RESULT_IND comes from the skippable ones, AT_ANY_ID_REQ does not.
        &[RAND, AUTN, KDF, NAME, MAC, "0D010000"],
        // A length of 0, or more than there is.
        &[RAND, AUTN, KDF, NAME, MAC, "80000000"],
        &[RAND, AUTN, KDF, NAME, MAC, "80020000"],
        // The name is longer than its attribute, or much shorter.
        &[RAND, AUTN, KDF, MAC, "17020005 61626300"],
        &[RAND, AUTN, KDF, MAC, "17030003 61626300 00000000"],
    ] {
        assert_eq!(request(parts), Err(Unreadable::Malformed), "{parts:?}");
    }

    for hex in [
        // No type, no subtype, a code that does not exist, and a success with content.
        "01 07 0004",
        "01 07 0005 32",
        "05 07 0004",
        "03 07 0005 00",
        // Identities and notifications for every method.
        "01 07 0005 01",
        "01 07 0005 02",
        // Identity and re-authentication of EAP-AKA'.
        "01 07 000C 32 05 0000 0A010000",
        "01 07 0008 32 0D 0000",
        // A RES of 4 octets.
        "02 07 0024 32 01 0000 03020020 ABABABAB 0B050000 00000000000000000000000000000000",
        // A RES of 65 bits.
        "02 07 0028 32 01 0000 03030041 ABABABABABABABAB 0B050000 00000000000000000000000000000000",
        // A notification of a success, and one after the authentication, which needs a code.
        "01 07 000C 32 0C 0000 0C018000",
        "01 07 000C 32 0C 0000 0C010000",
    ] {
        assert_eq!(
            Message::read(&packet(hex)),
            Err(Unreadable::Malformed),
            "{hex}"
        );
    }
    // EAP-AKA and EAP-TLS.
    for hex in ["01 07 0008 17 01 0000", "01 07 0006 0D 20"] {
        assert_eq!(Message::read(&packet(hex)), Err(Unreadable::OtherMethod));
    }
}

/// A NAS message that carries something else than an EAP packet cannot be read. Where the packet
/// is optional, it counts as absent.
#[test]
fn nas_carries_only_packets() {
    let reject = |hex: &str| nas::Message::decode(&octets(hex));
    let expected = |eap| Ok(nas::AuthenticationReject { eap }.into());
    assert_eq!(reject("7E0058"), expected(None));
    assert_eq!(
        reject("7E0058 780004 04070004"),
        expected(Some(eap::failure(7)))
    );
    assert_eq!(reject("7E0058 780004 04070005"), expected(None));
    let request = nas::Message::decode(&octets("7E005600 020000 780004 04070005"));
    assert_eq!(request, Err(nas::DecodeError::Conditional));
}

proptest! {
    #[test]
    fn reads_any_octets_without_a_panic(
        code in 0..6_u8,
        kind in prop_oneof![Just(50), any::<u8>()],
        subtype in 0..16_u8,
        attributes in vec((0..30_u8, 0..6_u8, vec(any::<u8>(), 2..20)), 0..6),
    ) {
        let mut content = vec![kind, subtype, 0, 0];
        for (kind, len, value) in attributes {
            content.extend([kind, len]);
            content.extend(value);
        }
        let len = u16::try_from(4 + content.len()).unwrap().to_be_bytes();
        let octets = [&[code, 7], &len[..], &content].concat();
        let packet = Packet::try_from(octets).unwrap();
        drop(Message::read(&packet));
        prop_assert!(!packet.is_authentic(&key()));
    }
}
