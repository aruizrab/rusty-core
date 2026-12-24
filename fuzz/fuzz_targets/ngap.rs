//! Any octets that claim to be an NGAP message.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::ngap::{EncodeError, Message};
use rusty_core_fuzz::bounded;

fuzz_target!(|octets: &[u8]| {
    match bounded(64, octets, Message::decode) {
        Ok(received) => {
            match received.message.encode() {
                Ok(again) => {
                    let again = Message::decode(&again).expect("what we write can be read");
                    assert_eq!(again.message, received.message);
                }
                // A receiver may do without some mandatory elements.
                Err(error) => assert!(matches!(error, EncodeError::Missing(_)), "{error}"),
            }
        }
        Err(error) => {
            if let Some(answer) = error.answer() {
                answer.encode().expect("an answer can be sent");
            }
        }
    }
});
