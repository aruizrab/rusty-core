//! Any octets that claim to be the chunks of an SCTP packet.
#![no_main]

use libfuzzer_sys::fuzz_target;
use rusty_core_sctp::packet::{Builder, Chunk, Packet, Parameter, cause};

mod packet_of;

fuzz_target!(|octets: &[u8]| {
    // Hardly any octets have the right checksum, so this is about what comes after it.
    if let Some(packet) = Packet::decode(octets) {
        packet.chunks().for_each(|chunk| check(&chunk));
    }
    let packet = packet_of::packet_of(octets);
    let packet = Packet::decode(&packet).expect("the checksum is right");
    packet.chunks().for_each(|chunk| check(&chunk));
});

/// Reads the lists in a chunk, and writes the chunk again.
fn check(chunk: &Chunk<'_>) {
    match chunk {
        Chunk::Init(init) | Chunk::InitAck(init) => {
            let whole = Parameter::list(init.parameters).map(|parameter| parameter.whole.len());
            assert!(whole.sum::<usize>() <= init.parameters.len());
        }
        Chunk::Abort { causes, .. } | Chunk::Error { causes } => {
            let values = cause::list(causes).map(|(_, value)| value.len());
            assert!(values.sum::<usize>() <= causes.len());
        }
        _ => {}
    }
    let packet = Builder::new(1, 2, 3).with(chunk).finish();
    let packet = Packet::decode(&packet).expect("we wrote it");
    let again: Vec<_> = packet.chunks().collect();
    assert_eq!(again, std::slice::from_ref(chunk));
}
