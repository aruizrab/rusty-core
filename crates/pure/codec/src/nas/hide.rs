//! Permanent identities in what is sent on N1, and how to replace them (TS 24.501 §9.11.3.4).

use alloc::vec::Vec;

use rusty_core_types::{Mcc, Mnc, Msin, Plmn};

use super::envelope::MOBILITY_MANAGEMENT;
use crate::eap;

/// How often a message can be inside another. Usual are three: the envelope, a Security Mode
/// Complete, and the first message that it repeats.
const MAX_DEPTH: u8 = 4;

/// A copy of what is sent on N1 with other permanent identities. `rename` gets the home network
/// and the subscriber in it, and says what to write instead. Everything else keeps its place, so
/// the copy has the same length.
///
/// All of this becomes zero:
///
/// - The numbers of devices (IMEI, IMEISV, MAC address and EUI-64), and identities that are not
///   an IMSI.
/// - What the message carries for others than the SMF, such as short messages, and for 4G.
/// - What cannot be read, and EAP packets with anything but the attributes of EAP-AKA' that name
///   nobody.
///
/// What a phone tells the SMF stays, although it can name a user or a device in the data network.
/// An identity that a phone concealed with profile A or B stays, and so does what is encrypted.
/// Where that happens to look like a message, some of it changes too. The authentication code
/// does not fit a changed message any more.
#[must_use]
pub fn with_other_identities(octets: &[u8], rename: &mut dyn FnMut(Plmn, Msin) -> Msin) -> Vec<u8> {
    let mut copy = octets.to_vec();
    hide_in_pdu(&mut copy, MAX_DEPTH, rename);
    copy
}

fn hide_in_pdu(octets: &mut [u8], depth: u8, rename: &mut dyn FnMut(Plmn, Msin) -> Msin) {
    let Some(depth) = depth.checked_sub(1) else {
        return octets.fill(0);
    };
    match octets {
        // The other half of the second octet is spare (TS 24.501 §9.5).
        [MOBILITY_MANAGEMENT, header, rest @ ..] => match *header & 0x0F {
            0 => hide_in_message(rest, depth, rename),
            // The payload comes after the code and the number (§9.1.1).
            header @ 1..=4 => {
                let payload = rest.get_mut(5..).unwrap_or_default();
                if starts_message(payload) {
                    hide_in_pdu(payload, depth, rename);
                } else if header == 1 || header == 3 {
                    payload.fill(0);
                }
            }
            _ => rest.fill(0),
        },
        _ => octets.fill(0),
    }
}

/// Whether this can be a message that is not encrypted. With the null algorithm, those that are
/// marked as encrypted look like this too.
fn starts_message(octets: &[u8]) -> bool {
    matches!(octets, [MOBILITY_MANAGEMENT, header, ..] if header & 0x0F <= 4)
}

/// Goes through a message from its type on (§9.7).
fn hide_in_message(octets: &mut [u8], depth: u8, rename: &mut dyn FnMut(Plmn, Msin) -> Msin) {
    let [kind, content @ ..] = octets else {
        return;
    };
    let elements = match *kind {
        // Registration Request, Deregistration Request of a phone and Service Request: one octet
        // and an identity (§8.2.6, §8.2.12, §8.2.16).
        0x41 | 0x45 | 0x4C => hide_first_identity(content.get_mut(1..).unwrap_or_default(), rename),
        // Identity Response (§8.2.22).
        0x5C => hide_first_identity(content, rename),
        // Authentication Response and Security Mode Complete (§8.2.2, §8.2.26).
        0x57 | 0x5E => content,
        // UL and DL NAS Transport (§8.2.10, §8.2.11): a session message, or anything else.
        0x67 | 0x68 => match content {
            [what, ..] if *what & 0x0F == 1 => return,
            [_, rest @ ..] => return rest.fill(0),
            [] => return,
        },
        // These have no place for such an identity: registration, deregistration, service,
        // configuration, authentication, security, status and notifications.
        0x42..=0x44
        | 0x46..=0x48
        | 0x4D
        | 0x4E
        | 0x54..=0x56
        | 0x58..=0x5B
        | 0x5D
        | 0x5F
        | 0x64..=0x66 => return,
        _ => return content.fill(0),
    };
    hide_in_elements(elements, depth, rename);
}

/// Goes through optional elements, whose first octet says how long they are (TS 24.007 §11.2.4).
fn hide_in_elements(mut octets: &mut [u8], depth: u8, rename: &mut dyn FnMut(Plmn, Msin) -> Msin) {
    while let [first, ..] = *octets {
        let (header, length) = match (first, &*octets) {
            (0x80.., _) => (1, 0),
            // The last visited tracking area, the only one that does not follow the rule.
            (0x52, _) => (1, 6),
            (0x70..=0x7F, &[_, high, low, ..]) => (3, usize::from(u16::from_be_bytes([high, low]))),
            (_, &[_, length, ..]) => (2, usize::from(length)),
            _ => return octets.fill(0),
        };
        if octets.len() < header + length {
            return octets.fill(0);
        }
        let (element, rest) = octets.split_at_mut(header + length);
        let value = element.get_mut(header..).unwrap_or_default();
        match first {
            // IMEISV, or the temporary identity of another network.
            0x77 => hide_identity(value, rename),
            // The first message of the phone, which can be encrypted (TS 24.501 §4.4.6).
            0x71 if starts_message(value) => hide_in_pdu(value, depth, rename),
            // What a phone answers with EAP-AKA', in which it never names itself here.
            0x78 if eap::is_supported(value) => {}
            // Messages of 4G, for drones and for others, and an identity that is no IMEISV or
            // belongs to another kind of EAP.
            0x70 | 0x72 | 0x78 | 0x7B => value.fill(0),
            _ => {}
        }
        octets = rest;
    }
}

/// Changes an identity that comes after its length, and returns what follows it.
fn hide_first_identity<'a>(
    octets: &'a mut [u8],
    rename: &mut dyn FnMut(Plmn, Msin) -> Msin,
) -> &'a mut [u8] {
    let length = match *octets {
        [high, low, ..] => 2 + usize::from(u16::from_be_bytes([high, low])),
        _ => 0,
    };
    if octets.len() < length.max(2) {
        octets.fill(0);
        return &mut [];
    }
    let (identity, rest) = octets.split_at_mut(length);
    hide_identity(identity.get_mut(2..).unwrap_or_default(), rename);
    rest
}

/// Changes one 5GS mobile identity (TS 24.501 §9.11.3.4).
fn hide_identity(octets: &mut [u8], rename: &mut dyn FnMut(Plmn, Msin) -> Msin) {
    let [first, content @ ..] = octets else {
        return;
    };
    match *first & 0b111 {
        // None, a 5G-GUTI or a 5G-S-TMSI.
        0 | 2 | 4 => {}
        // A SUCI of an IMSI. Only 1 to 3 are other formats.
        1 if !matches!(*first >> 4 & 0b111, 1..=3) => hide_suci(content, rename),
        // The first digit of an IMEI is in the same octet as the type.
        _ => {
            *first &= 0b111;
            content.fill(0);
        }
    }
}

/// Changes a SUCI from its home network on.
fn hide_suci(octets: &mut [u8], rename: &mut dyn FnMut(Plmn, Msin) -> Msin) {
    let Some((&mut [a, b, c, _, _, scheme, _], output)) = octets.split_first_chunk_mut() else {
        return octets.fill(0);
    };
    let other = match scheme & 0x0F {
        // Null scheme.
        0 => home_network([a, b, c])
            .zip(Msin::from_packed(output).ok())
            .map(|(home, msin)| rename(home, msin).to_packed()),
        // Profile A and B.
        1 | 2 => return,
        _ => None,
    };
    match other {
        Some(other) if other.len() == output.len() => output.copy_from_slice(&other),
        _ => output.fill(0),
    }
}

/// Reads a network, whose code has 1111 as its third digit if that is missing.
fn home_network([a, b, c]: [u8; 3]) -> Option<Plmn> {
    let last = Some(b >> 4).filter(|&digit| digit != 0xF);
    Some(Plmn {
        mcc: Mcc::from_digits([a & 0xF, a >> 4, b & 0xF]).ok()?,
        mnc: Mnc::from_digits([c & 0xF, c >> 4].into_iter().chain(last)).ok()?,
    })
}
