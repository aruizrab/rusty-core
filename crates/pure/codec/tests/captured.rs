//! Messages that other implementations sent.

mod common;

use common::{octets, rows};
use rusty_core_codec::{
    nas::{self, Pdu},
    ngap::{self, Fault},
};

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
        if expected == "same" {
            assert_eq!(written, sent, "{context}");
        } else {
            assert_ne!(written, sent, "{context}");
            let again = ngap::Message::decode(&written).expect(&context);
            assert_eq!(again.message, received.message, "{context}");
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
        if expected == "same" {
            assert_eq!(written, plain, "{context}");
        } else {
            assert_ne!(written, plain, "{context}");
            assert_eq!(nas::Message::decode(&written), Ok(decoded), "{context}");
        }
    }
}
