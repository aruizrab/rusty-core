//! What can go wrong, and what to answer (TS 24.501 §7).

use core::fmt;

use serde::Serialize;

use super::{GmmCause, GmmStatus, Message};

/// Why a message was not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum DecodeError {
    /// It is longer than [`MAX_MESSAGE_LEN`](crate::MAX_MESSAGE_LEN).
    TooLong,
    /// It ends before the type of the message (§7.2.1).
    TooShort,
    /// It is not a message of mobility management, its security header type is
    /// reserved, or it is protected and has to be read as a [`Pdu`](super::Pdu)
    /// first.
    WrongEnvelope,
    /// Its type is unknown or not implemented (§7.4).
    UnknownType(u8),
    /// A mandatory element is missing or wrong, or there is an unknown one that
    /// must be understood (§7.5.1).
    InvalidMandatory,
    /// An element is missing that this case requires (§7.7.2).
    Conditional,
    /// It has a kind of mobile identity that is not implemented.
    UnsupportedIdentity,
    /// It carries something for a phone or from it that is not implemented, such as a
    /// text message.
    UnsupportedPayload,
    /// Any other fault.
    Malformed,
}

impl DecodeError {
    /// The cause to report, or `None` for a message that is ignored.
    #[must_use]
    pub const fn cause(self) -> Option<GmmCause> {
        Some(match self {
            Self::TooShort | Self::WrongEnvelope => return None,
            Self::UnknownType(_) => GmmCause::MessageTypeNotImplemented,
            Self::InvalidMandatory => GmmCause::InvalidMandatoryInformation,
            Self::Conditional => GmmCause::ConditionalIeError,
            Self::TooLong
            | Self::UnsupportedIdentity
            | Self::UnsupportedPayload
            | Self::Malformed => GmmCause::ProtocolErrorUnspecified,
        })
    }

    /// The status message to answer with, if there is a cause to report.
    ///
    /// A phone has to send it. For the network it is a "should" in most cases, so
    /// the AMF decides. Clause 7 makes no exception for a faulty [`GmmStatus`]. Two
    /// sides cannot answer each other forever, because this message has no fault.
    #[must_use]
    pub fn answer(self) -> Option<Message> {
        self.cause().map(|cause| GmmStatus { cause }.into())
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLong => "NAS message is too long",
            Self::TooShort => "NAS message is too short",
            Self::WrongEnvelope => "not a plain NAS message of mobility management",
            Self::UnknownType(code) => {
                return write!(f, "NAS message type {code} is not implemented");
            }
            Self::InvalidMandatory => "NAS message has invalid mandatory information",
            Self::Conditional => "NAS message lacks an element that this case requires",
            Self::UnsupportedIdentity => "NAS message has a kind of identity that is not supported",
            Self::UnsupportedPayload => "NAS message carries something that is not supported",
            Self::Malformed => "NAS message is malformed",
        })
    }
}

impl core::error::Error for DecodeError {}

/// Why a message cannot be sent. The text names the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum EncodeError {
    /// The field does not fit, such as a list that is empty or too long.
    Invalid(&'static str),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(field) => write!(f, "NAS message has an invalid {field}"),
        }
    }
}

impl core::error::Error for EncodeError {}
