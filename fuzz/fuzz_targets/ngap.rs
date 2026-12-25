//! Any octets that claim to be an NGAP message.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::ngap::{EncodeError, Message, NgReset, NgResetAcknowledge, ResetType};
use rusty_core_fuzz::bounded;

/// Whether a list of connections is empty, because no item in it had a number. Such a list
/// can be read, but not written.
fn resets_nothing(message: &Message) -> bool {
    match message {
        Message::NgReset(NgReset {
            reset: ResetType::Connections(connections),
            ..
        })
        | Message::NgResetAcknowledge(NgResetAcknowledge {
            connections: Some(connections),
            ..
        }) => connections.is_empty(),
        _ => false,
    }
}

fuzz_target!(|octets: &[u8]| {
    match bounded(64, octets, Message::decode) {
        Ok(received) => {
            match received.message.encode() {
                Ok(again) => {
                    let again = Message::decode(&again).expect("what we write can be read");
                    assert_eq!(again.message, received.message);
                }
                // A receiver may do without some mandatory elements.
                Err(EncodeError::Missing(_)) => {}
                Err(error) => assert!(resets_nothing(&received.message), "{error}"),
            }
        }
        Err(error) => {
            if let Some(answer) = error.answer() {
                answer.encode().expect("an answer can be sent");
            }
        }
    }
});
