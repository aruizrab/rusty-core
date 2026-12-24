//! Messages that other implementations sent.

#![allow(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{octets, rows};
use rusty_core_codec::{
    nas::{self, Pdu, sm},
    ngap::{self, Fault, SetupRequestTransfer, Transfer},
};

fn take<'a>(from: &mut &'a [u8], count: usize) -> &'a [u8] {
    let (taken, rest) = from.split_at(count);
    *from = rest;
    taken
}

/// Reads a length up to 16,383, which takes one or two octets.
fn length(from: &mut &[u8]) -> usize {
    let first = usize::from(take(from, 1)[0]);
    if first < 0x80 {
        return first;
    }
    assert!(first < 0xC0, "too long for this test");
    (first & 0x3F) << 8 | usize::from(take(from, 1)[0])
}

/// The elements of an NGAP message: number, criticality and value of each.
fn elements(message: &[u8]) -> Vec<(u16, u8, Vec<u8>)> {
    let mut rest = &message[3..];
    assert_eq!(length(&mut rest), rest.len());
    elements_of_transfer(rest)
}

/// The same for a [`SetupRequestTransfer`], which is only a list of elements.
fn elements_of_transfer(mut rest: &[u8]) -> Vec<(u16, u8, Vec<u8>)> {
    let start = take(&mut rest, 3);
    let count = u16::from_be_bytes([start[1], start[2]]);
    let elements = (0..count).map(|_| {
        let start = take(&mut rest, 3);
        let id = u16::from_be_bytes([start[0], start[1]]);
        let length = length(&mut rest);
        (id, start[2], take(&mut rest, length).to_vec())
    });
    elements.collect()
}

/// Name of the message, as the tables have it.
fn name(message: &impl std::fmt::Debug) -> String {
    let text = format!("{message:?}");
    let end = text.find('(').expect("a message in an enum");
    text[..end].to_lowercase()
}

#[test]
fn ngap() {
    for [message, sender, hex, expected] in rows(include_str!("fixtures/ngap.tsv")) {
        let context = format!("{message} of {sender}: {hex}");
        let sent = octets(hex);
        let decoded = ngap::Message::decode(&sent);

        if let Some(ids) = expected.strip_prefix("refuses ") {
            let error = decoded.expect_err(&context);
            assert_eq!(error.fault(), Fault::Elements, "{context}");
            let refused: Vec<_> = error.elements().iter().map(|e| e.id.to_string()).collect();
            assert_eq!(refused.join(" "), ids, "{context}");
            continue;
        }
        let received = decoded.expect(&context);
        assert_eq!(name(&received.message), message.to_lowercase(), "{context}");
        let written = received.message.encode().expect(&context);
        let again = ngap::Message::decode(&written).expect(&context);
        assert_eq!(again.message, received.message, "{context}");
        if expected == "same" {
            assert_eq!(written, sent, "{context}");
        } else if let Some(ids) = expected.strip_prefix("drops ") {
            let dropped: Vec<u16> = ids.split(' ').map(|id| id.parse().unwrap()).collect();
            let mut kept = elements(&sent);
            for id in dropped {
                let place = kept.iter().position(|element| element.0 == id);
                kept.remove(place.expect(&context));
            }
            assert_eq!(elements(&written), kept, "{context}");
        } else {
            assert_eq!(expected, "differs", "{context}");
            let values = |message| {
                elements(message)
                    .into_iter()
                    .map(|(id, _, value)| (id, value))
            };
            assert!(values(&written).eq(values(&sent)), "{context}");
        }
    }
}

/// What we write in place of a NAS message, after the last column of the tables.
fn changed(mut message: Vec<u8>, expected: &str, context: &str) -> Vec<u8> {
    let Some(changes) = expected.strip_prefix("drops ") else {
        assert_eq!(expected, "same", "{context}");
        return message;
    };
    for change in changes.split(' ') {
        let (from, to) = change.split_once('>').unwrap_or((change, ""));
        let from = octets(from);
        let place = message.windows(from.len()).position(|part| part == from);
        let place = place.expect(context);
        message.splice(place..place + from.len(), octets(to));
    }
    message
}

/// What the SMF of each core asked of the gNB, and what the gNB answered.
#[test]
fn transfers() {
    let mut read = 0;
    for [_, sender, hex, _] in rows(include_str!("fixtures/ngap.tsv")) {
        let context = format!("{sender}: {hex}");
        let Ok(received) = ngap::Message::decode(&octets(hex)) else {
            continue;
        };
        match received.message {
            ngap::Message::PduSessionResourceSetupRequest(request) => {
                for session in request.sessions {
                    let Transfer(sent) = session.transfer;
                    let decoded = SetupRequestTransfer::decode(&sent).expect(&context);
                    // Both cores ran on one machine, and use 5QI 9 for flow 1.
                    let [flow] = decoded.flows[..] else {
                        panic!("{context}");
                    };
                    assert_eq!((flow.id.get(), flow.five_qi.get()), (1, 9), "{context}");
                    assert!(matches!(
                        decoded.uplink.address,
                        ngap::TunnelAddress::V4(address) if address.is_loopback()
                    ));
                    // Tunnels for a second gNB, which it may ignore and we drop.
                    let expected: Vec<_> = (elements_of_transfer(&sent).into_iter())
                        .filter(|element| element.0 != 126)
                        .collect();
                    let Transfer(written) = decoded.encode().expect(&context);
                    assert_eq!(elements_of_transfer(&written), expected, "{context}");
                    read += 1;
                }
            }
            ngap::Message::PduSessionResourceSetupResponse(response) => {
                for item in response.set_up.unwrap_or_default() {
                    let decoded = ngap::SetupResponseTransfer::decode(&item.transfer.0);
                    assert_eq!(decoded.expect(&context).encode(), Ok(item.transfer));
                    read += 1;
                }
            }
            ngap::Message::PduSessionResourceReleaseCommand(command) => {
                for item in command.sessions {
                    let decoded = ngap::ReleaseCommandTransfer::decode(&item.transfer.0);
                    let cause = ngap::Cause::Nas(ngap::CauseNas::NormalRelease);
                    assert_eq!(decoded.expect(&context).cause, cause);
                    read += 1;
                }
            }
            ngap::Message::PduSessionResourceReleaseResponse(response) => {
                for item in response.released.unwrap_or_default() {
                    ngap::ReleaseResponseTransfer::decode(&item.transfer.0).expect(&context);
                    read += 1;
                }
            }
            _ => {}
        }
    }
    assert_eq!(read, 11);
}

#[test]
fn sm() {
    for [message, sender, hex, expected] in rows(include_str!("fixtures/sm.tsv")) {
        let context = format!("{message} of {sender}: {hex}");
        let sent = octets(hex);
        let decoded = sm::Message::decode(&sent).expect(&context);
        assert_eq!(name(&decoded.body), message.to_lowercase(), "{context}");
        let expected = changed(sent, expected, &context);
        assert_eq!(decoded.encode().expect(&context), expected, "{context}");
    }
}

#[test]
fn nas() {
    for [message, sender, wire, plain, expected] in rows(include_str!("fixtures/nas.tsv")) {
        let context = format!("{message} of {sender}: {plain}");
        let (wire, plain) = (octets(wire), octets(plain));
        match Pdu::decode(&wire).expect(&context) {
            Pdu::Plain(octets) => assert_eq!(octets, plain, "{context}"),
            Pdu::Protected(protected) => {
                assert_eq!(protected.payload().len(), plain.len(), "{context}");
                let again = nas::protect(
                    protected.header(),
                    protected.sequence_number(),
                    protected.payload(),
                    |covered| {
                        assert_eq!(covered, protected.covered(), "{context}");
                        protected.code()
                    },
                );
                assert_eq!(again, wire, "{context}");
            }
        }

        let decoded = nas::Message::decode(&plain).expect(&context);
        assert_eq!(name(&decoded), message.to_lowercase(), "{context}");
        let written = decoded.encode().expect(&context);
        assert_eq!(written, changed(plain, expected, &context), "{context}");
        assert_eq!(nas::Message::decode(&written), Ok(decoded), "{context}");
    }
}
