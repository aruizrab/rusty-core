//! What has to hold for any octets that claim to be a GTP-U packet. The tests and the
//! fuzz target share it.
//!
//! `oxirush-gtp-u` gives a second opinion. Every case in which only one of the two
//! accepts a packet has to be a known difference:
//!
//! - It reads at most 16 extension headers.
//! - It checks the length of extension headers that this crate skips.
//! - It reads every PDU session container of a packet and not only the first, and the
//!   fields that Releases 18 and 19 added.
//! - It does not refuse a packet for an extension header that has to be understood, a
//!   container of an unknown kind, an unknown type of message, or a missing
//!   information element.
//! - It knows the length of information elements that GTP-U does not have, and the
//!   content of the private extension.

use oxirush_gtp_u::{self as theirs, Error, ExtensionHeader, InformationElement, Part};
use rusty_core_codec::gtpu::{
    DecodeError, Downlink, EncodeError, Frame, Message, Packet, PagingPolicyIndicator,
    PduSessionContainer, Times, Uplink,
};
use rusty_core_types::Qfi;

/// Decodes the octets, checks the result, and gives it back.
pub(crate) fn check(octets: &[u8]) -> Option<Packet<'_>> {
    let result = Packet::decode(octets);
    match (
        &result,
        Frame::decode(octets),
        theirs::Packet::decode(octets),
    ) {
        (_, Ok(frame), Ok(theirs)) => {
            same_frame(&frame, &theirs);
            match &result {
                Ok(packet) => same_packet(packet, &theirs),
                Err(error) => assert_refused(*error, &frame, &theirs),
            }
        }
        (Ok(_), Ok(frame), Err(error)) => assert_ours_alone(&error, &frame),
        (Err(_), Ok(_), Err(_)) => {}
        (Err(ours), Err(frame), Err(_)) => assert_eq!(*ours, frame),
        (ours, _, Ok(theirs)) => panic!("only they accept it: {ours:?} for {theirs:?}"),
        (ours @ Ok(_), Err(frame), _) => panic!("{ours:?} although {frame:?}"),
    }
    match result {
        Ok(packet) => {
            match packet.encode() {
                Ok(again) => {
                    assert_eq!(Packet::decode(&again), Ok(packet));
                    let theirs = theirs::Packet::decode(&again).expect("they can read it");
                    same_packet(&packet, &theirs);
                }
                // A receiver does not care about these fields of the header.
                Err(error) => assert!(
                    !matches!(error, EncodeError::TooLong)
                        && !matches!(packet.message, Message::Data(_)),
                    "{error}"
                ),
            }
            Some(packet)
        }
        Err(error) => {
            if let Some(answer) = error.answer(7) {
                let answer = answer.encode().expect("an answer can be sent");
                theirs::Packet::decode(&answer).expect("they can read it");
            }
            None
        }
    }
}

fn same_frame(ours: &Frame<'_>, theirs: &theirs::Packet) {
    assert_eq!(ours.message_type, theirs.message_type.0);
    assert_eq!(ours.teid.0, theirs.teid);
    assert_eq!(ours.sequence, theirs.sequence);
    assert_eq!(ours.n_pdu_number, theirs.n_pdu_number);
    assert_eq!(ours.payload, theirs.payload);
    let extensions: Vec<_> = ours.extensions.clone().collect();
    assert_eq!(extensions.len(), theirs.extension_headers.len());
    for ((kind, content), theirs) in extensions.iter().zip(&theirs.extension_headers) {
        assert_eq!(*kind, theirs.kind().0);
        match theirs {
            ExtensionHeader::RanContainer(theirs)
            | ExtensionHeader::XwRanContainer(theirs)
            | ExtensionHeader::NrRanContainer(theirs)
            | ExtensionHeader::PduSetInformationContainer {
                content: theirs, ..
            }
            | ExtensionHeader::Other {
                content: theirs, ..
            } => assert_eq!(content, theirs),
            _ => {}
        }
    }
}

/// Both accept the packet.
fn same_packet(ours: &Packet<'_>, theirs: &theirs::Packet) {
    assert_eq!(ours.teid.0, theirs.teid);
    assert_eq!(ours.sequence, theirs.sequence);
    assert_eq!(
        ours.container,
        theirs.pdu_session_container().map(container)
    );

    let elements = match theirs.information_elements() {
        Ok(elements) => elements,
        Err(Error::NoInformationElements(_)) => {
            assert_eq!(ours.message, Message::Data(&theirs.payload));
            return;
        }
        Err(error) => {
            let private = Part::PrivateExtension;
            assert!(
                matches!(error, Error::InvalidLength { what, .. } if what == private),
                "they refuse an element: {error:?}"
            );
            return;
        }
    };
    let first = |wanted: fn(&InformationElement) -> bool| elements.iter().find(|e| wanted(e));
    match ours.message {
        Message::EchoRequest => assert_eq!(theirs.message_type.0, 1),
        Message::EchoResponse => {
            assert_eq!(theirs.message_type.0, 2);
            let recovery = first(|e| matches!(e, InformationElement::Recovery(_)));
            assert!(recovery.is_some());
        }
        Message::ErrorIndication { teid, address } => {
            assert_eq!(theirs.message_type.0, 26);
            assert_eq!(
                first(|e| matches!(e, InformationElement::TeidDataI(_))),
                Some(&InformationElement::TeidDataI(teid.0))
            );
            assert_eq!(
                first(|e| matches!(e, InformationElement::GtpUPeerAddress(_))),
                Some(&InformationElement::GtpUPeerAddress(address))
            );
        }
        Message::SupportedExtensionHeaders(types) => {
            assert_eq!(theirs.message_type.0, 31);
            let list = first(|e| matches!(e, InformationElement::ExtensionHeaderTypeList(_)));
            let Some(InformationElement::ExtensionHeaderTypeList(theirs)) = list else {
                panic!("they find no list")
            };
            assert!(theirs.iter().map(|kind| &kind.0).eq(types));
        }
        Message::EndMarker => assert_eq!(theirs.message_type.0, 254),
        Message::Data(_) => panic!("user data has no elements"),
    }
}

/// What this crate makes of a container that they read.
fn container(theirs: &theirs::PduSessionContainer) -> PduSessionContainer {
    let qfi = |qfi| Qfi::new(qfi).expect("a QFI has 6 bits");
    match theirs {
        theirs::PduSessionContainer::Downlink(theirs) => PduSessionContainer::Downlink(Downlink {
            qfi: qfi(theirs.qfi),
            reflective: theirs.rqi,
            paging_policy: theirs.ppi.and_then(PagingPolicyIndicator::new),
            sent: theirs.dl_sending_time_stamp,
            sequence: theirs.dl_qfi_sequence_number,
            multicast_sequence: theirs.dl_mbs_qfi_sequence_number,
        }),
        theirs::PduSessionContainer::Uplink(theirs) => PduSessionContainer::Uplink(Uplink {
            qfi: qfi(theirs.qfi),
            times: theirs.time_stamps.map(|times| Times {
                downlink_sent: times.dl_sending_repeated,
                downlink_received: times.dl_received,
                uplink_sent: times.ul_sending,
            }),
            downlink_delay: theirs.dl_delay_result,
            uplink_delay: theirs.ul_delay_result,
            sequence: theirs.ul_qfi_sequence_number,
            network_delay: theirs.n3_n9_delay_result,
            includes_phone: theirs.d1_ul_pdcp_delay_result_ind,
        }),
        _ => panic!("this crate accepts a container of another kind"),
    }
}

/// This crate refuses a packet that they accept.
fn assert_refused(error: DecodeError, frame: &Frame<'_>, theirs: &theirs::Packet) {
    let known = match error {
        DecodeError::NotUnderstood { extension, .. } => {
            extension & 0x80 != 0
                && extension != PduSessionContainer::TYPE
                && frame.extensions.clone().any(|(kind, _)| kind == extension)
        }
        DecodeError::Container => matches!(
            theirs.pdu_session_container(),
            Some(theirs::PduSessionContainer::Other(_))
        ),
        DecodeError::MessageType(kind) => {
            kind == frame.message_type && !matches!(kind, 1 | 2 | 26 | 31 | 254 | 255)
        }
        DecodeError::Element => match theirs.information_elements() {
            Err(_) => true,
            Ok(elements) => {
                let kinds: Vec<_> = elements.iter().map(|element| element.kind().0).collect();
                let needed: &[u8] = match frame.message_type {
                    2 => &[14],
                    26 => &[16, 133],
                    31 => &[141],
                    _ => &[],
                };
                needed.iter().any(|kind| !kinds.contains(kind))
                    || kinds
                        .iter()
                        .any(|kind| *kind < 128 && ![14, 16].contains(kind))
            }
        },
        _ => false,
    };
    assert!(known, "only they accept it: {error:?} for {theirs:?}");
}

/// This crate accepts a packet that they refuse.
fn assert_ours_alone(error: &Error, frame: &Frame<'_>) {
    let extensions: Vec<_> = frame.extensions.clone().collect();
    let has = |wanted: &[u8], length| {
        let mut extensions = extensions.iter();
        extensions.any(|(kind, content)| wanted.contains(kind) && content.len() != length)
    };
    let known = match error {
        Error::TooManyExtensionHeaders { max } => extensions.len() > *max,
        Error::InvalidLength { what, .. } => match what {
            Part::UdpPort => has(&[0x40], 2),
            Part::LongPdcpPduNumber => has(&[0x03], 6),
            Part::ServiceClassIndicator => has(&[0x20], 2),
            _ => false,
        },
        Error::Truncated { .. } => {
            let mut containers = extensions
                .iter()
                .filter(|(kind, _)| *kind == PduSessionContainer::TYPE);
            let first = containers.next().expect("a container is cut off").1;
            containers.next().is_some() || has_later_fields(first)
        }
        _ => false,
    };
    assert!(known, "only we accept it: {error:?} for {frame:?}");
}

/// Whether a PDU session container has fields of Releases 18 or 19, which this crate
/// ignores (TS 38.415 §5.5.2).
fn has_later_fields(container: &[u8]) -> bool {
    let (flags, flow) = (container[0], container[1]);
    if flags >> 4 == 0 {
        return flow & 0x80 != 0 && container[2] & 3 != 0;
    }
    let sizes = [(8, 24), (4, 4), (2, 4), (1, 3)];
    let before: usize = sizes
        .iter()
        .filter(|(flag, _)| flags & flag != 0)
        .map(|(_, size)| size)
        .sum();
    let before = 2 + before + if flow & 0x80 != 0 { 4 } else { 0 };
    flow & 0x40 != 0 && container[before] & 0x1E != 0
}
