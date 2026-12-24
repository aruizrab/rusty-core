//! Messages that other implementations sent.

#![allow(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{octets, rows};
use rusty_core_codec::{
    nas::{self, Pdu},
    ngap::{self, Fault},
};

/// The elements of an NGAP message: number, criticality and value of each.
fn elements(message: &[u8]) -> Vec<(u16, u8, Vec<u8>)> {
    fn take<'a>(from: &mut &'a [u8], count: usize) -> &'a [u8] {
        let (taken, rest) = from.split_at(count);
        *from = rest;
        taken
    }
    // Lengths up to 16,383, which take one or two octets.
    fn length(from: &mut &[u8]) -> usize {
        let first = usize::from(take(from, 1)[0]);
        if first < 0x80 {
            return first;
        }
        assert!(first < 0xC0, "too long for this test");
        (first & 0x3F) << 8 | usize::from(take(from, 1)[0])
    }

    let mut rest = &message[3..];
    assert_eq!(length(&mut rest), rest.len());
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
        let mut kept = plain;
        if let Some(dropped) = expected.strip_prefix("drops ") {
            for change in dropped.split(' ') {
                let (from, to) = change.split_once('>').unwrap_or((change, ""));
                let from = octets(from);
                let place = kept.windows(from.len()).position(|part| part == from);
                let place = place.expect(&context);
                kept.splice(place..place + from.len(), octets(to));
            }
        } else {
            assert_eq!(expected, "same", "{context}");
        }
        assert_eq!(written, kept, "{context}");
        assert_eq!(nas::Message::decode(&written), Ok(decoded), "{context}");
    }
}
