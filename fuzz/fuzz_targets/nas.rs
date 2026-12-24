//! Any octets that claim to be a NAS message, protected or not.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::nas::{Message, Pdu, protect};
use rusty_core_fuzz::bounded;

fuzz_target!(|octets: &[u8]| {
    let plain = match Pdu::decode(octets) {
        Ok(Pdu::Protected(message)) => {
            let again = protect(
                message.header(),
                message.sequence_number(),
                message.payload(),
                |_| message.code(),
            );
            // The spare half octet before the header type is not kept.
            assert_eq!(again[2..], octets[2..]);
            message.payload()
        }
        _ => octets,
    };
    match bounded(64, plain, Message::decode) {
        Ok(message) => {
            let again = message.encode().expect("what was read can be written");
            assert_eq!(Message::decode(&again), Ok(message));
        }
        Err(error) => {
            if let Some(answer) = error.answer() {
                answer.encode().expect("an answer can be sent");
            }
        }
    }
});
