//! Decoding takes memory in proportion to the octets that arrived.
//!
//! The only test in this file, because it measures the whole process.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{octets, samples};
use peak_alloc::PeakAlloc;
use rusty_core_codec::{MAX_MESSAGE_LEN, nas, ngap};

#[global_allocator]
static MEMORY: PeakAlloc = PeakAlloc;

/// Most memory that decoding took at any time, in octets.
#[expect(
    clippy::let_underscore_must_use,
    reason = "only the memory counts, not the result"
)]
fn peak(octets: &[u8]) -> usize {
    MEMORY.reset_peak_usage();
    let before = MEMORY.current_usage();
    let _ = ngap::Message::decode(octets);
    let _ = nas::Message::decode(octets);
    MEMORY.peak_usage() - before
}

/// The length of what follows, as NGAP writes it for up to 16,383 octets.
fn with_length(content: &[u8]) -> Vec<u8> {
    let length = u16::try_from(content.len()).unwrap();
    assert!(length < 1 << 14);
    let mut octets = (length | 1 << 15).to_be_bytes().to_vec();
    octets.extend(content);
    octets
}

#[test]
fn memory_is_bounded() {
    // Messages that claim more than they have: 65,535 elements, 1024 slices in a
    // network, 256 tracking areas, a NAS element of 65,535 octets.
    let claims = [
        "0015000400FFFF",
        "00150010000001 0066 00 09 00 000001 00 99F907 FFC0",
        "0015000B000001 0066 00 04 FF 000001",
        "7E004100 7E FFFF 01",
        "7E004179 FFFF 01",
    ];
    for claim in claims {
        let octets = octets(claim);
        assert!(peak(&octets) < 1024, "{claim}: {}", peak(&octets));
    }

    // The exception: 255 applications in an operator-defined access category (TS
    // 24.501 §9.11.3.38). `oxirush-nas` makes room for them before it reads them.
    let list = octets("7E00420101 76 0006 05 00 00 02 01 FF");
    assert!(peak(&list) < 16 * 1024, "{}", peak(&list));

    // Messages full of the smallest things that take the most memory.
    let elements = {
        let mut body = vec![0, 0x0F, 0xFF];
        body.extend([0x03, 0xE7, 0x00, 0x00].repeat(0x0FFF)[..].iter());
        body.truncate(16_383);
        [vec![0, 21, 0], with_length(&body)].concat()
    };
    let slices = [
        vec![0x7E, 0, 0x42, 1, 1, 0x15, 255],
        [1, 1].repeat(127),
        vec![1],
    ]
    .concat();
    let mut messages = vec![elements, slices, vec![0x7E; MAX_MESSAGE_LEN]];
    messages.extend(samples::ngap().iter().map(|m| m.encode().unwrap()));
    messages.extend(samples::nas().iter().map(|m| m.encode().unwrap()));
    for message in messages {
        let peak = peak(&message);
        let limit = 1024 + 40 * message.len();
        assert!(
            peak < limit,
            "{peak} for {} octets: {:02x?}",
            message.len(),
            &message[..20.min(message.len())]
        );
    }
}
