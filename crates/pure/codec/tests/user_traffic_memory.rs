//! Decoding user traffic takes no memory, and decoding PFCP takes it in proportion to
//! the octets that arrived.
//!
//! The only test in this file, because it measures the whole process.

#![allow(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{octets, pfcp_oracle, user_traffic};
use peak_alloc::PeakAlloc;
use rusty_core_codec::{gtpu, pfcp};

#[global_allocator]
static MEMORY: PeakAlloc = PeakAlloc;

/// Most memory that decoding took at any time, in octets.
fn peak<T>(octets: &[u8], decode: fn(&[u8]) -> T) -> usize {
    MEMORY.reset_peak_usage();
    let before = MEMORY.current_usage();
    let _ = decode(octets);
    MEMORY.peak_usage() - before
}

fn assert_bounded(message: &[u8]) {
    let peak = peak(message, pfcp::Message::decode);
    // Rules take more memory than octets, and a list that grows takes it twice.
    let limit = 2048 + 40 * message.len();
    let start = &message[..40.min(message.len())];
    assert!(
        peak < limit,
        "{peak} for {} octets: {start:02x?}",
        message.len()
    );
}

/// Type and content of the first element, and what follows it.
fn split(octets: &[u8]) -> Option<(u16, &[u8], &[u8])> {
    let ([a, b, c, d], rest) = octets.split_first_chunk()?;
    let length = u16::from_be_bytes([*c, *d]).into();
    Some((
        u16::from_be_bytes([*a, *b]),
        &rest[..length],
        &rest[length..],
    ))
}

fn element(element: u16, content: &[u8]) -> Vec<u8> {
    let length = u16::try_from(content.len()).unwrap();
    [&element.to_be_bytes(), &length.to_be_bytes(), content].concat()
}

/// These elements once for each of them and each in a group of them, which is there so
/// often that no more than `space` octets are added.
fn with_repetitions(elements: &[u8], space: usize) -> Vec<Vec<u8>> {
    let mut all = Vec::new();
    let mut after = elements;
    while let Some((id, content, rest)) = split(after) {
        let place = elements.len() - after.len();
        let (before, this) = (&elements[..place], &after[..after.len() - rest.len()]);
        all.push([before, &this.repeat(1 + space / this.len()), rest].concat());
        if pfcp_oracle::GROUPS.contains(&id) {
            let groups = with_repetitions(content, space).into_iter();
            all.extend(groups.map(|group| [before, &element(id, &group), rest].concat()));
        }
        after = rest;
    }
    all
}

#[test]
fn memory_is_bounded() {
    for packet in user_traffic::gtpu() {
        let octets = packet.encode().unwrap();
        assert_eq!(
            peak(&octets, |octets| gtpu::Packet::decode(octets).is_ok()),
            0
        );
    }

    // A message that claims more than it has, and one that is too long.
    assert!(peak(&octets("2001FFFF00000100 0060FFFF"), pfcp::Message::decode) < 1024);
    let long = vec![0x20; pfcp::MAX_MESSAGE_LEN + 1];
    assert_eq!(peak(&long, pfcp::Message::decode), 0);

    for message in user_traffic::pfcp() {
        let octets = message.encode().unwrap();
        assert_bounded(&octets);
        // Full of one element, in every place that has it.
        let header = if octets[0] & 1 == 1 { 16 } else { 8 };
        let space = pfcp::MAX_MESSAGE_LEN - octets.len();
        for elements in with_repetitions(&octets[header..], space) {
            let mut message = [&octets[..header], &elements].concat();
            let length = u16::try_from(message.len() - 4).unwrap();
            message[2..4].copy_from_slice(&length.to_be_bytes());
            assert!(message.len() <= pfcp::MAX_MESSAGE_LEN);
            assert!(pfcp::Message::decode(&message).is_ok());
            assert_bounded(&message);
        }
    }
}
