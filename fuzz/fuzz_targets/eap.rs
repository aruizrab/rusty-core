//! Any octets that a phone or a home network claims to be EAP.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::eap::{Message, Packet};
use rusty_core_crypto::key::KAut;
use rusty_core_fuzz::bounded;

fuzz_target!(|octets: &[u8]| {
    // The right length, which is hard to guess.
    let mut octets = octets.to_vec();
    let len = u16::try_from(octets.len()).unwrap_or(u16::MAX);
    if let Some(field) = octets.get_mut(2..4) {
        field.copy_from_slice(&len.to_be_bytes());
    }
    let Ok(packet) = Packet::try_from(octets) else {
        return;
    };
    let read = bounded(64, packet.octets(), |_| Message::read(&packet));
    if let Ok(Message::ChallengeRequest(challenge)) = read {
        let key = KAut::from_bytes([1; 32]);
        let again = challenge.packet(packet.identifier(), &key);
        assert!(again.is_authentic(&key));
        assert_eq!(
            Message::read(&again),
            Ok(Message::ChallengeRequest(challenge))
        );
    }
    let key = KAut::from_bytes([2; 32]);
    bounded(64, packet.octets(), |_| packet.is_authentic(&key));
});
