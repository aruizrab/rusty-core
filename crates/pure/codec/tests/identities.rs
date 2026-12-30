//! What is left of the identities of phones in what may be given away.

mod common;

use common::{octets, rows, samples};
use rusty_core_codec::nas;
use rusty_core_codec::ngap::{self, DownlinkNasTransport, NasPdu};
use rusty_core_types::{Msin, Plmn};

/// Another identity, with as many digits.
fn nines(_: Plmn, msin: Msin) -> Msin {
    Msin::from_digits(msin.digits().map(|_| 9)).expect("the length is the same")
}

#[track_caller]
fn check(sent: &str, expected: &str) {
    let [sent, expected] = [sent, expected].map(|text| octets(&text.replace(' ', "")));
    let found = nas::with_other_identities(&sent, &mut nines);
    assert_eq!(found, expected, "{sent:02x?}");
}

#[test]
fn the_subscriber_is_replaced_and_the_rest_stays() {
    // 999-70 with an even and an odd number of digits, in each message that has an identity.
    for (start, end) in [
        ("7e0041 79", "2e02a0a0"),
        ("7e0045 01", ""),
        ("7e004c 10", "5002 2000"),
        ("7e005c", ""),
        ("7e01 aabbccdd 05 7e005c", ""),
        // Marked as encrypted, but with the null algorithm.
        ("7e02 aabbccdd 05 7e005c", ""),
        ("7e04 aabbccdd 00 7e005e 710017 7e0041 79", "2e02a0a0"),
    ] {
        check(
            &format!("{start} 000d 01 99f907 0000 00 00 0000000021 {end}"),
            &format!("{start} 000d 01 99f907 0000 00 00 9999999999 {end}"),
        );
        if !start.contains("710017") {
            check(
                &format!("{start} 000c 01 99f907 f0ff 00 00 100000f2 {end}"),
                &format!("{start} 000c 01 99f907 f0ff 00 00 999999f9 {end}"),
            );
        }
    }
    let mut seen = Vec::new();
    let sent = octets(
        "7e005c 000d 01 990970 0000 00 00 1032547698"
            .replace(' ', "")
            .as_str(),
    );
    let copy = nas::with_other_identities(&sent, &mut |home, msin| {
        seen.push(format!("{home} {msin}"));
        msin
    });
    assert_eq!(copy, sent);
    assert_eq!(seen, ["999-070 0123456789"]);
}

#[test]
fn what_is_no_permanent_identity_stays() {
    for same in [
        // Temporary identities, also of another network.
        "7e0041 79 000b f2 99f907 010041 00000001 77000b f2 99f907 010041 00000002",
        "7e004c 10 0007 f4 0041 00000001",
        "7e005c 0001 00",
        // Concealed with profile A and B.
        "7e0041 79 000e 01 99f907 0000 01 01 aabbccddeeff",
        "7e0041 79 000e 01 99f907 0000 02 02 aabbccddeeff",
        // Encrypted, alone and inside another.
        "7e02 aabbccdd 05 0123456789",
        "7e0041 79 0001 00 71000401020304",
        // A session message.
        "7e0067 01 0004 2e010ad1 1201",
        // Elements of all lengths.
        "7e0041 79 0001 00 b1 c0 1001ff 5299f907000001 740003010203 2e02a0a0",
    ] {
        check(same, same);
    }
    let mut changed = Vec::new();
    for [message, sender, sent, plain, _] in rows(include_str!("fixtures/nas.tsv")) {
        for hex in [sent, plain] {
            let sent = octets(hex);
            if nas::with_other_identities(&sent, &mut nines) != sent {
                changed.push(format!("{message} {sender}"));
            }
        }
    }
    changed.dedup();
    let has_identity = |name: &String| {
        [
            "RegistrationRequest",
            "SecurityModeComplete",
            "IdentityResponse",
        ]
        .iter()
        .any(|kind| name.starts_with(kind))
    };
    assert!(
        !changed.is_empty() && changed.iter().all(has_identity),
        "{changed:?}"
    );
}

#[test]
fn what_nobody_can_replace_becomes_zero() {
    for (sent, expected) in [
        // IMEI, IMEISV, MAC address, EUI-64.
        (
            "7e005c 0008 3b 21436587092143",
            "7e005c 0008 03 00000000000000",
        ),
        (
            "7e005e 770009 45 73806121856151f1",
            "7e005e 770009 05 0000000000000000",
        ),
        (
            "7e005e 780007 06 010203040506",
            "7e005e 780007 00 000000000000",
        ),
        (
            "7e005c 0009 07 0102030405060708",
            "7e005c 0009 07 0000000000000000",
        ),
        // user@example, and a scheme of an operator.
        ("7e005c 0005 11 75736572", "7e005c 0005 01 00000000"),
        (
            "7e005c 000a 01 99f907 0000 0c 01 1234",
            "7e005c 000a 01 99f907 0000 0c 01 0000",
        ),
        // Not digits, or no digits at all.
        (
            "7e005c 000a 01 99f907 0000 00 00 12ab",
            "7e005c 000a 01 99f907 0000 00 00 0000",
        ),
        ("7e005c 0004 01 99f907", "7e005c 0004 01 000000"),
        // A message for 4G, one of a drone, and one for others.
        (
            "7e0041 79 0001 00 70000207 41 c0",
            "7e0041 79 0001 00 7000020000 c0",
        ),
        ("7e0067 02 0003 010203", "7e0067 02 0000 000000"),
        ("7e004f 01 6f0201 02", "7e004f 00 000000 00"),
        // EAP can hold an identity.
        ("7e0057 780003 021234", "7e0057 780003 000000"),
        // An answer to a challenge, a failure to synchronize and a rejection name nobody.
        (
            "7e0057 780028 0207002832010000 030300400102030405060708 \
             0b050000000102030405060708090a0b0c0d0e0f",
            "7e0057 780028 0207002832010000 030300400102030405060708 \
             0b050000000102030405060708090a0b0c0d0e0f",
        ),
        (
            "7e0057 78001c 0207001c32040000 04040102030405060708090a0b0c0d0e 18010001",
            "7e0057 78001c 0207001c32040000 04040102030405060708090a0b0c0d0e 18010001",
        ),
        (
            "7e0057 780008 0207000832020000",
            "7e0057 780008 0207000832020000",
        ),
        // An IMSI, and a request for another method.
        (
            "7e0057 78001c 0207001c32050000 0e050010 30393939373030303030303030303031",
            "7e0057 78001c 0000000000000000 00000000 00000000000000000000000000000000",
        ),
        ("7e0057 780006 020700060332", "7e0057 780006 000000000000"),
        // A rejection with an attribute that nothing here reads.
        (
            "7e0057 78000c 0207000c32020000 82010000",
            "7e0057 78000c 0000000000000000 00000000",
        ),
        // Too short, or longer than the message.
        ("7e0041 79 00", "7e0041 79 00"),
        ("7e005c 00ff 01 99f907", "7e005c 0000 00 000000"),
        (
            "7e0041 79 0001 00 77 00ff 01",
            "7e0041 79 0001 00 00 0000 00",
        ),
        ("7e0041 79 0001 00 2e", "7e0041 79 0001 00 00"),
        // Not encrypted, but not a message either.
        ("7e01 aabbccdd 05 0123", "7e01 aabbccdd 05 0000"),
        ("7e03 aabbccdd 05 0123", "7e03 aabbccdd 05 0000"),
        ("7e05 0123", "7e05 0000"),
        ("2e010203", "00000000"),
        ("7e", "00"),
        ("", ""),
    ] {
        check(sent, expected);
    }
}

/// Each message is in the next one. It must not need a stack that grows with the message.
#[test]
fn messages_deep_inside_others_become_zero() {
    let mut message = octets("7e005c0001000000");
    while let Ok(length) = u16::try_from(message.len()) {
        let mut outer = octets("7e005e71");
        outer.extend(length.to_be_bytes());
        outer.append(&mut message);
        message = outer;
    }
    let copy = nas::with_other_identities(&message, &mut nines);
    assert_eq!(copy.len(), message.len());
    assert!(copy[40..].iter().all(|&octet| octet == 0));
}

#[test]
fn messages_inside_ngap_are_changed_in_their_place() {
    let own = octets("7e0043");
    let sent = octets("7e005c000d0199f907000000000000000021");
    let expected = octets("7e005c000d0199f907000000009999999999");
    let mut changed = 0;
    for message in samples::ngap() {
        let encoded = message.encode().unwrap();
        assert_eq!(ngap::with_other_identities(&encoded, &mut nines), encoded);

        let with = |nas: &[u8]| {
            let mut message = message.clone();
            let mut count = 0;
            let mut put = |place: &mut NasPdu| {
                assert_eq!(place.0, own);
                place.0 = nas.to_vec();
                count += 1;
            };
            match &mut message {
                ngap::Message::InitialUeMessage(it) => put(&mut it.nas),
                ngap::Message::DownlinkNasTransport(it) => put(&mut it.nas),
                ngap::Message::UplinkNasTransport(it) => put(&mut it.nas),
                ngap::Message::NasNonDeliveryIndication(it) => it.nas.iter_mut().for_each(put),
                ngap::Message::InitialContextSetupRequest(it) => {
                    it.nas.iter_mut().for_each(put);
                }
                ngap::Message::PduSessionResourceSetupRequest(it) => {
                    let sessions = it.sessions.iter_mut();
                    let inside = sessions.filter_map(|session| session.nas.as_mut());
                    it.nas.iter_mut().chain(inside).for_each(put);
                }
                ngap::Message::PduSessionResourceModifyRequest(it) => {
                    let sessions = it.sessions.iter_mut();
                    let inside = sessions.filter_map(|session| session.nas.as_mut());
                    inside.for_each(put);
                }
                ngap::Message::PduSessionResourceReleaseCommand(it) => {
                    it.nas.iter_mut().for_each(put);
                }
                _ => {}
            }
            (message.encode().unwrap(), count)
        };
        let (encoded, count) = with(&sent);
        let found = ngap::with_other_identities(&encoded, &mut nines);
        assert_eq!(found, with(&expected).0);
        changed += count;
    }
    assert!(changed >= 7, "{changed}");
}

#[test]
fn an_ngap_message_that_cannot_be_changed_becomes_zero() {
    let mut encoded = samples::ngap()[0].encode().unwrap();
    encoded.pop();
    let zeros = vec![0; encoded.len()];
    assert_eq!(ngap::with_other_identities(&encoded, &mut nines), zeros);

    // So long that NGAP splits it, and so short that the numbers of the phone look the same.
    let mut long = octets("7e005c000d0199f907000000000000000021");
    long.resize(20_000, 0);
    for nas in [long, vec![1]] {
        let message = ngap::Message::from(DownlinkNasTransport {
            restrictions: None,
            amf_ue_id: 1.try_into().unwrap(),
            ran_ue_id: 1.into(),
            nas: NasPdu(nas),
            allowed_slices: None,
        });
        let encoded = message.encode().unwrap();
        let zeros = vec![0; encoded.len()];
        assert_eq!(ngap::with_other_identities(&encoded, &mut nines), zeros);
    }
}
