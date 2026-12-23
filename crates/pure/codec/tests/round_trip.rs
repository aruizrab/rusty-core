//! What is written can be read again, and anything may be read without a panic.

#![allow(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use proptest::prelude::*;
use rusty_core_codec::{nas, ngap};

/// Decodes any octets. What was accepted has to survive a round trip.
fn read(octets: &[u8]) {
    if let Ok(received) = ngap::Message::decode(octets) {
        match received.message.encode() {
            Ok(again) => {
                let again = ngap::Message::decode(&again).unwrap();
                assert_eq!(again.message, received.message);
            }
            // A receiver may do without some mandatory elements.
            Err(error) => assert!(matches!(error, ngap::EncodeError::Missing(_)), "{error}"),
        }
    }
    if let Ok(message) = nas::Message::decode(octets) {
        let again = message.encode().unwrap();
        assert_eq!(nas::Message::decode(&again), Ok(message));
    }
    let _ = nas::Pdu::decode(octets);
}

#[test]
fn samples() {
    for message in common::samples::ngap() {
        let received = ngap::Message::decode(&message.encode().unwrap()).unwrap();
        assert_eq!(received.message, message);
        assert_eq!(received.ignored, None);
    }
    for message in common::samples::nas() {
        assert_eq!(
            nas::Message::decode(&message.encode().unwrap()),
            Ok(message)
        );
    }
}

/// Cuts every sample at every place, and changes every one of its octets.
#[test]
fn damaged_samples() {
    let ngap = common::samples::ngap();
    let nas = common::samples::nas();
    let ngap = ngap.iter().map(|message| message.encode().unwrap());
    let nas = nas.iter().map(|message| message.encode().unwrap());
    for octets in ngap.chain(nas) {
        for place in 0..octets.len() {
            read(&octets[..place]);
            for change in [0x01, 0x08, 0x40, 0x80, 0xFF] {
                let mut octets = octets.clone();
                octets[place] ^= change;
                read(&octets);
            }
        }
    }
}

proptest! {
    #[test]
    fn ngap_messages(message in common::any::ngap_message()) {
        let received = ngap::Message::decode(&message.encode().unwrap()).unwrap();
        prop_assert_eq!(received.message, message);
        prop_assert_eq!(received.ignored, None);
    }

    #[test]
    fn nas_messages(message in common::any::nas_message()) {
        prop_assert_eq!(nas::Message::decode(&message.encode().unwrap()), Ok(message));
    }

    #[test]
    fn any_octets(octets in prop::collection::vec(any::<u8>(), 0..200)) {
        read(&octets);
    }
}
