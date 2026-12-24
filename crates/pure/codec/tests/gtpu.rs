//! Packets of user traffic, and messages about tunnels.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{gtpu_oracle, octets, user_traffic};
use proptest::{collection::vec, prelude::*, sample::select};
use rusty_core_codec::gtpu::{
    DecodeError::{self, *},
    Downlink, EncodeError, Message, Packet, PduSessionContainer, Uplink,
};
use rusty_core_types::{Qfi, Teid};

#[test]
fn what_we_write_is_right() {
    for packet in user_traffic::gtpu() {
        let octets = packet.encode().unwrap();
        assert_eq!(gtpu_oracle::check(&octets), Some(packet));
    }
}

/// Written by hand from the figures of TS 29.281 §5.1 and TS 38.415 §5.5.2, so that
/// reading and writing cannot be wrong in the same way.
#[test]
fn octets_are_where_the_standard_says() {
    let qfi = Qfi::new(9).unwrap();
    let data = |sequence, container| Packet {
        teid: Teid(0x0102_0304),
        sequence,
        container: Some(container),
        message: Message::Data(&[0xAA]),
    };
    let downlink = Downlink {
        reflective: true,
        sequence: Some(0x0A_0B0C),
        ..Downlink::new(qfi)
    };
    let uplink = Uplink {
        uplink_delay: Some(0x0D),
        includes_phone: Some(true),
        ..Uplink::new(qfi)
    };
    let table = [
        (
            "34 FF 000D 01020304 0000 00 85  02 04 49 0A0B0C 00 00  AA",
            data(None, PduSessionContainer::Downlink(downlink)),
        ),
        (
            "36 FF 0011 01020304 0005 00 85  03 12 49 0000000D 01 01 00 00 00  AA",
            data(Some(5), PduSessionContainer::Uplink(uplink)),
        ),
    ];
    for (hex, packet) in table {
        assert_eq!(packet.encode().unwrap(), octets(hex), "{hex}");
        assert_eq!(gtpu_oracle::check(&octets(hex)), Some(packet), "{hex}");
    }
}

#[test]
fn faults() {
    let not_understood = |extension, answered| NotUnderstood {
        extension,
        answered,
    };
    let table: &[(&str, DecodeError)] = &[
        ("", TooShort),
        ("30 FF 0000 000000", TooShort),
        // A flag promises 4 more octets.
        ("32 FF 0003 00000001 000000", TooShort),
        // Version 2, and GTP' for charging.
        ("50 FF 0000 00000001", Version),
        ("20 FF 0000 00000001", Version),
        // One octet less and one more than the header says.
        ("30 FF 0002 00000001 AA", Length),
        ("30 FF 0000 00000001 AA", Length),
        // An extension header of no octets, one that is cut off, and none at all.
        ("34 FF 0008 00000001 00000040 00000000", ExtensionHeader),
        ("34 FF 0008 00000001 00000040 02000000", ExtensionHeader),
        ("34 FF 0004 00000001 00000040", ExtensionHeader),
        // Extension headers that the receiver has to understand.
        (
            "34 FF 0008 00000001 000000C0 01000000",
            not_understood(0xC0, true),
        ),
        (
            "34 1A 0008 00000001 000000C0 01000000",
            not_understood(0xC0, false),
        ),
        // A container that is cut off, and one of kind 2.
        ("34 FF 0008 00000001 00000085 01080900", Container),
        ("34 FF 0008 00000001 00000085 01200900", Container),
        ("30 03 0000 00000000", MessageType(3)),
        // An Echo Response without its counter, an Error Indication without an address,
        // one with an address of 5 octets, and a list that is cut off.
        ("32 02 0004 00000000 00010000", Element),
        ("32 1A 0009 00000000 00010000 1000000001", Element),
        (
            "32 1A 0011 00000000 00010000 1000000001 850005 0102030405",
            Element,
        ),
        ("32 1F 0007 00000000 00010000 8D0285", Element),
    ];
    for (hex, fault) in table {
        assert_eq!(Packet::decode(&octets(hex)), Err(*fault), "{hex}");
        gtpu_oracle::check(&octets(hex));
        let answer = fault.answer(7).map(|answer| answer.encode().unwrap());
        // The list of extension headers that are understood, with a number.
        let expected = octets("32 1F 0007 00000000 00070000 8D0185");
        let answered = *fault == not_understood(0xC0, true);
        assert_eq!(answer, answered.then_some(expected), "{hex}");
    }
}

/// What later releases and other nodes may add does no harm.
#[test]
fn unknown_parts_are_skipped() {
    // A number of a 2G packet, and an extension header that endpoints may skip.
    let old = octets("35 FF 0009 00000001 0000 07 40 01 0000 00 AA");
    let packet = gtpu_oracle::check(&old).unwrap();
    assert_eq!(packet.message, Message::Data(&[0xAA]));
    assert_eq!((packet.sequence, packet.container), (None, None));

    // Release 18 says how large a burst is, but this container ends before that.
    let new = octets("34 FF 000D 00000001 0000 00 85 02 04 89 22 000001 00 AA");
    let container = gtpu_oracle::check(&new).unwrap().container;
    let Some(PduSessionContainer::Downlink(downlink)) = container else {
        panic!("{container:?}")
    };
    assert_eq!(downlink.sequence, Some(1));

    // A private extension after the counter.
    let private = octets("32 02 000B 00000000 0001 00 00 0E00 FF0002 0001");
    let packet = gtpu_oracle::check(&private).unwrap();
    assert_eq!(packet.message, Message::EchoResponse);
}

#[test]
fn wrong_packets_are_not_written() {
    let path = Packet {
        teid: Teid(0),
        sequence: Some(1),
        container: None,
        message: Message::EchoRequest,
    };
    let marker = Packet {
        message: Message::EndMarker,
        ..path
    };
    let qfi = Qfi::new(1).unwrap();
    let container = |sequence| {
        Some(PduSessionContainer::Uplink(Uplink {
            sequence: Some(sequence),
            ..Uplink::new(qfi)
        }))
    };
    let data = |data| Packet {
        message: Message::Data(data),
        ..path
    };
    let long = vec![0; 65_532];
    let table = [
        (
            Packet {
                sequence: None,
                ..path
            },
            EncodeError::Sequence,
        ),
        (marker, EncodeError::Sequence),
        (
            Packet {
                container: container(1 << 24),
                ..data(&[])
            },
            EncodeError::Sequence,
        ),
        (
            Packet {
                teid: Teid(1),
                ..path
            },
            EncodeError::Teid,
        ),
        (
            Packet {
                container: container(1),
                ..path
            },
            EncodeError::Container,
        ),
        (data(&long), EncodeError::TooLong),
        (
            Packet {
                message: Message::SupportedExtensionHeaders(&[0; 256]),
                ..path
            },
            EncodeError::TooLong,
        ),
    ];
    for (packet, error) in table {
        assert_eq!(packet.encode(), Err(error), "{packet:?}");
    }
    assert!(data(&long[1..]).encode().is_ok());
}

fn length(octets: &[u8]) -> u8 {
    octets.len().try_into().unwrap()
}

/// Extension headers: often one of a known type, often with a container that fits.
fn extensions() -> impl Strategy<Value = Vec<(u8, Vec<u8>)>> {
    let known = select(&[0x85, 0x85, 0x85, 0x85, 0x40, 0xC0, 0x03, 0x82, 0x20, 0x81][..]);
    let kind = prop_oneof![9 => known, 1 => 1..=255_u8];
    let content =
        (0..4_usize, vec(any::<u8>(), 38), 0..32_u8).prop_map(|(units, mut octets, first)| {
            octets.truncate([2, 6, 14, 38][units]);
            octets[0] = first;
            octets
        });
    prop_oneof![
        20 => vec((kind.clone(), content.clone()), 0..3),
        1 => vec((kind, content), 15..19),
    ]
}

/// Information elements that messages have, or like them.
fn elements() -> impl Strategy<Value = Vec<u8>> {
    let element = prop_oneof![
        any::<u8>().prop_map(|counter| vec![14, counter]),
        any::<[u8; 4]>().prop_map(|teid| [&[16][..], &teid].concat()),
        any::<[u8; 4]>().prop_map(|address| [&[133, 0, 4][..], &address].concat()),
        any::<[u8; 16]>().prop_map(|address| [&[133, 0, 16][..], &address].concat()),
        vec(any::<u8>(), 0..4).prop_map(|types| [&[141, length(&types)][..], &types].concat()),
        (128..=255_u8, vec(any::<u8>(), 0..4)).prop_map(|(kind, content)| [
            &[kind, 0, length(&content)][..],
            &content
        ]
        .concat()),
        vec(any::<u8>(), 1..4),
    ];
    vec(element, 0..4).prop_map(|elements| elements.concat())
}

prop_compose! {
    /// A packet whose lengths are right, with any content.
    fn packet()(
        flags in 0..16_u8,
        message_type in prop_oneof![
            9 => select(&[1, 2, 26, 31, 254, 255][..]),
            1 => any::<u8>(),
        ],
        teid in any::<[u8; 4]>(),
        optional in any::<[u8; 3]>(),
        extensions in extensions(),
        payload in elements(),
    ) -> Vec<u8> {
        let mut rest = Vec::new();
        if flags & 7 != 0 {
            rest.extend(optional);
            if flags & 4 != 0 {
                for (kind, content) in &extensions {
                    rest.push(*kind);
                    rest.push((length(content) + 2) / 4);
                    rest.extend(content);
                }
            }
            rest.push(0);
        }
        rest.extend(payload);
        let length = u16::try_from(rest.len()).unwrap().to_be_bytes();
        [&[0x30 | flags, message_type], &length[..], &teid, &rest].concat()
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// Both implementations agree. See `gtpu_oracle` for all that is checked.
    #[test]
    fn packets(octets in packet()) {
        gtpu_oracle::check(&octets);
    }

    #[test]
    fn changed_packets(
        mut octets in packet(),
        changes in vec((any::<prop::sample::Index>(), any::<u8>()), 1..3),
    ) {
        for (place, octet) in changes {
            let place = place.index(octets.len());
            octets[place] = octet;
        }
        gtpu_oracle::check(&octets);
    }

    #[test]
    fn any_octets(octets in vec(any::<u8>(), 0..64)) {
        gtpu_oracle::check(&octets);
    }
}
