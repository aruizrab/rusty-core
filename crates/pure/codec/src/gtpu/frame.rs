//! The parts of a packet (TS 29.281 §5).

use rusty_core_types::Teid;

use super::{DecodeError, take};

/// Flags of the first octet (TS 29.281 §5.1).
pub(super) const VERSION_1: u8 = 1 << 5;
pub(super) const GTP: u8 = 1 << 4;
pub(super) const EXTENSION: u8 = 1 << 2;
pub(super) const SEQUENCE: u8 = 1 << 1;
const N_PDU: u8 = 1;

/// A packet split into its parts. Their content is not checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    /// Type of the message (TS 29.281 §6.1).
    pub message_type: u8,
    /// The tunnel that the packet is for, or 0 if it is not about one.
    pub teid: Teid,
    /// Number of the packet.
    pub sequence: Option<u16>,
    /// A number that only 2G and 3G networks use.
    pub n_pdu_number: Option<u8>,
    /// The extension headers.
    pub extensions: Extensions<'a>,
    /// What follows the headers: user data or information elements.
    pub payload: &'a [u8],
}

impl<'a> Frame<'a> {
    /// Splits the packet in a datagram.
    ///
    /// # Errors
    ///
    /// If the packet has another version of the protocol, or lengths that do not fit
    /// the datagram.
    pub fn decode(octets: &'a [u8]) -> Result<Self, DecodeError> {
        let mut rest = octets;
        let [flags, message_type, length @ .., a, b, c, d] =
            *take::<8>(&mut rest).ok_or(DecodeError::TooShort)?;
        // The bit after the version tells GTP from GTP', which is for charging.
        if flags & 0xF0 != VERSION_1 | GTP {
            return Err(DecodeError::Version);
        }
        if rest.len() != usize::from(u16::from_be_bytes(length)) {
            return Err(DecodeError::Length);
        }
        let mut frame = Self {
            message_type,
            teid: Teid(u32::from_be_bytes([a, b, c, d])),
            sequence: None,
            n_pdu_number: None,
            extensions: Extensions {
                next: 0,
                octets: &[],
            },
            payload: rest,
        };
        // One flag is enough for all fields to be there. The others then mean nothing.
        if flags & (EXTENSION | SEQUENCE | N_PDU) != 0 {
            let [high, low, n_pdu, next] = *take(&mut rest).ok_or(DecodeError::TooShort)?;
            frame.sequence = (flags & SEQUENCE != 0).then(|| u16::from_be_bytes([high, low]));
            frame.n_pdu_number = (flags & N_PDU != 0).then_some(n_pdu);
            if flags & EXTENSION != 0 {
                let mut extensions = Extensions { next, octets: rest };
                while extensions.next != 0 {
                    extensions.split().ok_or(DecodeError::ExtensionHeader)?;
                }
                let length = rest.len() - extensions.octets.len();
                (extensions.octets, rest) = rest.split_at(length);
                frame.extensions = Extensions { next, ..extensions };
            }
            frame.payload = rest;
        }
        Ok(frame)
    }
}

/// The extension headers of a packet: type and content of each (TS 29.281 §5.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extensions<'a> {
    /// Type of the next one. 0 says that there is none.
    next: u8,
    octets: &'a [u8],
}

impl<'a> Extensions<'a> {
    /// `None` if the next header does not fit.
    fn split(&mut self) -> Option<(u8, &'a [u8])> {
        // The length counts units of 4 octets, with itself and the type of the next.
        let length = 4 * usize::from(*self.octets.first()?);
        let (header, rest) = self.octets.split_at_checked(length)?;
        let [_, content @ .., next] = header else {
            return None;
        };
        let extension = (self.next, content);
        (self.next, self.octets) = (*next, rest);
        Some(extension)
    }
}

impl<'a> Iterator for Extensions<'a> {
    type Item = (u8, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        if self.next == 0 { None } else { self.split() }
    }
}
