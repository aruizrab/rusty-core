//! The security envelope around a message (TS 24.501 §9.1.1).

use alloc::vec::Vec;

use super::DecodeError;

/// Extended protocol discriminator of mobility management (TS 24.007 §11.2.3.1.1A).
pub(super) const MOBILITY_MANAGEMENT: u8 = 0x7E;
/// Octets before the payload: discriminator, header type, code and number.
const HEADER_LEN: usize = 7;

/// How a message is protected (TS 24.501 §9.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SecurityHeader {
    /// Integrity protected.
    Integrity = 1,
    /// Integrity protected and ciphered.
    IntegrityCiphered = 2,
    /// Integrity protected with a new security context. Only for a Security Mode
    /// Command.
    IntegrityNewContext = 3,
    /// Integrity protected and ciphered with a new security context. Only for a
    /// Security Mode Complete.
    IntegrityCipheredNewContext = 4,
}

impl SecurityHeader {
    /// Whether the payload is ciphered. With the null algorithm it still reads as
    /// plain.
    #[must_use]
    pub const fn is_ciphered(self) -> bool {
        matches!(
            self,
            Self::IntegrityCiphered | Self::IntegrityCipheredNewContext
        )
    }

    /// Whether the message starts to use a new security context.
    #[must_use]
    pub const fn is_new_context(self) -> bool {
        matches!(
            self,
            Self::IntegrityNewContext | Self::IntegrityCipheredNewContext
        )
    }
}

/// What arrives on N1: a message in the open or in a security envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pdu<'a> {
    /// The octets of a [`Message`](super::Message).
    Plain(&'a [u8]),
    /// A protected message.
    Protected(ProtectedMessage<'a>),
}

impl<'a> Pdu<'a> {
    /// Tells whether a message is protected, and takes the envelope apart.
    ///
    /// # Errors
    ///
    /// If the message is too long, too short, not one of mobility management, or
    /// has a header type that Release 17 does not define.
    pub fn decode(octets: &'a [u8]) -> Result<Self, DecodeError> {
        if octets.len() > crate::MAX_MESSAGE_LEN {
            return Err(DecodeError::TooLong);
        }
        let [discriminator, header, rest @ ..] = octets else {
            return Err(DecodeError::TooShort);
        };
        if *discriminator != MOBILITY_MANAGEMENT {
            return Err(DecodeError::WrongEnvelope);
        }
        // The other half of the octet is spare (§9.5).
        let header = match header & 0x0F {
            0 => return Ok(Self::Plain(octets)),
            1 => SecurityHeader::Integrity,
            2 => SecurityHeader::IntegrityCiphered,
            3 => SecurityHeader::IntegrityNewContext,
            4 => SecurityHeader::IntegrityCipheredNewContext,
            _ => return Err(DecodeError::WrongEnvelope),
        };
        let (code, covered) = rest.split_first_chunk::<4>().ok_or(DecodeError::TooShort)?;
        let [sequence_number, payload @ ..] = covered else {
            return Err(DecodeError::TooShort);
        };
        if payload.is_empty() {
            return Err(DecodeError::TooShort);
        }
        Ok(Self::Protected(ProtectedMessage {
            header,
            code: *code,
            sequence_number: *sequence_number,
            covered,
            payload,
        }))
    }
}

/// A protected message, taken apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtectedMessage<'a> {
    header: SecurityHeader,
    code: [u8; 4],
    sequence_number: u8,
    covered: &'a [u8],
    payload: &'a [u8],
}

impl<'a> ProtectedMessage<'a> {
    /// How the message is protected.
    #[must_use]
    pub const fn header(&self) -> SecurityHeader {
        self.header
    }

    /// The message authentication code. Compare it in constant time.
    #[must_use]
    pub const fn code(&self) -> [u8; 4] {
        self.code
    }

    /// The lowest eight bits of the NAS COUNT.
    #[must_use]
    pub const fn sequence_number(&self) -> u8 {
        self.sequence_number
    }

    /// What the code covers: the sequence number and the payload, as they arrived
    /// (TS 24.501 §4.4.3.3).
    #[must_use]
    pub const fn covered(&self) -> &'a [u8] {
        self.covered
    }

    /// The message inside, which is still ciphered if the header says so.
    #[must_use]
    pub const fn payload(&self) -> &'a [u8] {
        self.payload
    }
}

/// Puts a message into a security envelope.
///
/// `payload` is the encoded message, already ciphered if the header says so.
/// `code` computes the message authentication code over the octets it is given,
/// which are the sequence number and the payload.
///
/// ```
/// use rusty_core_codec::nas::{Pdu, SecurityHeader, protect};
///
/// let octets = protect(SecurityHeader::Integrity, 7, &[0x7E, 0, 0x43], |covered| {
///     assert_eq!(covered, [7, 0x7E, 0, 0x43]);
///     [1, 2, 3, 4]
/// });
/// let Ok(Pdu::Protected(message)) = Pdu::decode(&octets) else {
///     panic!("the envelope is valid");
/// };
/// assert_eq!(message.code(), [1, 2, 3, 4]);
/// assert_eq!(message.payload(), [0x7E, 0, 0x43]);
/// ```
#[must_use]
pub fn protect(
    header: SecurityHeader,
    sequence_number: u8,
    payload: &[u8],
    code: impl FnOnce(&[u8]) -> [u8; 4],
) -> Vec<u8> {
    let mut covered = Vec::with_capacity(1 + payload.len());
    covered.push(sequence_number);
    covered.extend_from_slice(payload);
    let mut octets = Vec::with_capacity(HEADER_LEN + payload.len());
    octets.extend_from_slice(&[MOBILITY_MANAGEMENT, header as u8]);
    octets.extend_from_slice(&code(&covered));
    octets.append(&mut covered);
    octets
}
