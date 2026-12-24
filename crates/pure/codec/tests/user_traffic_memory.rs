//! Decoding user traffic takes no memory, and decoding PFCP takes it in proportion to
//! the octets that arrived.
//!
//! The only test in this file, because it measures the whole process.

#![expect(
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
    // The worst is a rule that has only its number: 10 octets become a type with room
    // for every field. A list that grows has up to three times its content for a moment.
    let limit = 2048 + 90 * message.len();
    let start = &message[..40.min(message.len())];
    assert!(
        peak < limit,
        "{peak} for {} octets: {start:02x?}",
        message.len()
    );
}

/// The elements in the octets of a group: type and content.
fn split(mut octets: &[u8]) -> Vec<(u16, &[u8])> {
    let mut elements = Vec::new();
    while let Some(([a, b, c, d], rest)) = octets.split_first_chunk() {
        let (content, rest) = rest.split_at(u16::from_be_bytes([*c, *d]).into());
        elements.push((u16::from_be_bytes([*a, *b]), content));
        octets = rest;
    }
    elements
}

fn join(elements: &[(u16, &[u8])]) -> Vec<u8> {
    let octets = elements.iter().flat_map(|(element, content)| {
        let length = u16::try_from(content.len()).unwrap();
        [&element.to_be_bytes(), &length.to_be_bytes(), *content].concat()
    });
    octets.collect()
}

/// Calls `check` with messages that are full of one element, for each element in every
/// place that has it, once as it is and once with nothing in it that can be left out.
/// `message` puts the elements of this group into a message.
fn fill(elements: &[u8], message: &dyn Fn(&[u8]) -> Vec<u8>, check: &dyn Fn(&[u8])) {
    let elements = split(elements);
    for (place, (id, content)) in elements.iter().enumerate() {
        let with = |content: &[u8], times| {
            let mut elements = elements.clone();
            elements.splice(place..=place, vec![(*id, content); times]);
            message(&join(&elements))
        };
        let mut least = content.to_vec();
        if pfcp_oracle::GROUPS.contains(id) {
            fill(content, &|content| with(content, 1), check);
            let mut inner = split(content);
            for place in (0..inner.len()).rev() {
                let left_out = inner.remove(place);
                // A group without content is ignored.
                let received = pfcp::Message::decode(&with(&join(&inner), 1));
                if !received.is_ok_and(|received| received.ignored.is_empty()) {
                    inner.insert(place, left_out);
                }
            }
            least = join(&inner);
        }
        for content in [content, &least[..]] {
            let space = pfcp::MAX_MESSAGE_LEN - with(content, 1).len();
            let most = 1 + space / (content.len() + 4);
            check(&with(content, most));
            // A list has just grown when it has one entry more than a power of two.
            let mut powers = (0..).map(|power| (1 << power) + 1);
            while let Some(times) = powers.next().filter(|times| *times <= most) {
                check(&with(content, times));
            }
        }
    }
}

#[test]
fn memory_is_bounded() {
    for packet in user_traffic::gtpu() {
        let octets = packet.encode().unwrap();
        let memory = peak(&octets, |octets| gtpu::Packet::decode(octets).is_ok());
        assert_eq!(memory, 0);
    }

    // A message that claims more than it has, and one that is too long.
    let claim = octets("2001FFFF00000100 0060FFFF");
    assert!(peak(&claim, pfcp::Message::decode) < 1024);
    let long = vec![0x20; pfcp::MAX_MESSAGE_LEN + 1];
    assert_eq!(peak(&long, pfcp::Message::decode), 0);

    for message in user_traffic::pfcp() {
        let octets = message.encode().unwrap();
        assert_bounded(&octets);
        let (header, elements) = octets.split_at(if octets[0] & 1 == 1 { 16 } else { 8 });
        let message = |elements: &[u8]| {
            let mut message = [header, elements].concat();
            let length = u16::try_from(message.len() - 4).unwrap();
            message[2..4].copy_from_slice(&length.to_be_bytes());
            message
        };
        fill(elements, &message, &|message| {
            assert!(pfcp::Message::decode(message).is_ok());
            assert_bounded(message);
        });
    }
}
