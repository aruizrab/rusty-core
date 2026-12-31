//! What the control plane and a user plane function say to each other over N4
//! (PFCP, TS 29.244).
//!
//! [`Message::decode`] reads a datagram and [`Message::encode`] writes one. The
//! messages are those for associations, heartbeats, sessions and reports. Their types
//! have only what this core uses of Release 17.
//!
//! # What a receiver does not use
//!
//! TS 29.244 §7.6 tells a receiver to go on without elements that it does not know,
//! that it does not expect, or that are optional and wrong. [`Received::ignored`] lists
//! all of them, and every value that was read only in part. A user plane function
//! should look at it, because a detection rule without one of its filters matches more
//! packets than the peer meant.
//!
//! An element without content counts as absent. In a changed rule it asks to remove
//! what is there (TS 29.244 §5.6.3). That is not supported, and listed too.
//!
//! # Checks
//!
//! The conditions that a message itself shows are checked in both directions, such as
//! that a rule to forward packets says where to. What a peer can leave out without harm
//! is only checked in what is written: the times of a usage report, and what explains
//! the cause of a rejection. Whatever needs more than the message is up to its
//! receiver: whether a rule exists, whether two rules have the same number, or whether
//! the peer has the feature that an element needs.
//!
//! # Delivery
//!
//! PFCP uses UDP, so messages get lost, repeated and mixed up. [`delivery`] deals with
//! that for both sides.

mod cause;
pub mod delivery;
mod element;
mod error;
mod flags;
mod messages;
mod overload;
mod rules;
mod values;

use alloc::vec::Vec;

use oxirush_pfcp::{Error, framing};
use serde::Serialize;

use self::element::{Fault, Notes};
pub use self::{
    cause::Cause,
    element::Ignored,
    error::{DecodeError, DecodeFault, EncodeError},
    flags::*,
    messages::*,
    overload::OverloadInformation,
    rules::*,
    values::*,
};

/// The UDP port that requests go to (TS 29.244 §4.2.2).
pub const PORT: u16 = 8805;

/// The longest message that is read or written, in octets.
///
/// The standard has no limit below that of UDP. This is enough for a session with more
/// than a hundred rules.
pub const MAX_MESSAGE_LEN: usize = 16 * 1024;

/// What a message starts with (TS 29.244 §7.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Header {
    /// Number of the request, which its response repeats. It has 24 bits.
    pub sequence: u32,
    /// The session that the message is about, by the name that its receiver chose.
    /// Only messages about a session have it.
    pub session: Option<Seid>,
    /// How important the message is, from 0, the most important, to 15. Only messages
    /// about a session can have it.
    pub priority: Option<u8>,
}

/// A message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// What it starts with.
    pub header: Header,
    /// What it says.
    pub body: Body,
}

/// A message that was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    /// The message.
    pub message: Message,
    /// All elements that are not in it, or only in part. The same one several times in a
    /// row is listed once.
    pub ignored: Vec<Ignored>,
}

impl Message {
    /// A message that is not about one session.
    #[must_use]
    pub fn node(sequence: u32, body: impl Into<Body>) -> Self {
        Self {
            header: Header {
                sequence,
                session: None,
                priority: None,
            },
            body: body.into(),
        }
    }

    /// A message about a session. A request to create one is about session 0
    /// (TS 29.244 §7.2.2.4.2).
    #[must_use]
    pub fn session(session: Seid, sequence: u32, body: impl Into<Body>) -> Self {
        Self {
            header: Header {
                sequence,
                session: Some(session),
                priority: None,
            },
            body: body.into(),
        }
    }

    /// Reads the message in a datagram.
    ///
    /// # Errors
    ///
    /// If TS 29.244 §7.6 says to reject or discard it. The error knows the answer.
    pub fn decode(octets: &[u8]) -> Result<Received, DecodeError> {
        if octets.len() > MAX_MESSAGE_LEN {
            return Err(DecodeError {
                fault: DecodeFault::TooLong,
                start: None,
            });
        }
        let too_short = DecodeError {
            fault: DecodeFault::TooShort,
            start: None,
        };
        let [_, _, high, low, after_length @ ..] = octets else {
            return Err(too_short);
        };
        let (wire, message_type, fits) = match framing::message_ies(octets) {
            Ok((header, message_type, _)) => {
                let length = usize::from(u16::from_be_bytes([*high, *low]));
                (header, message_type, length == after_length.len())
            }
            Err(Error::MessageLength {
                header,
                message_type,
                ..
            }) => (header, message_type, false),
            Err(_) => return Err(too_short),
        };
        let header = Header {
            sequence: wire.sequence,
            session: wire.seid.map(Seid),
            priority: wire.priority,
        };
        let refuse = |fault| {
            Err(DecodeError {
                fault,
                start: Some((message_type, header)),
            })
        };
        if wire.version != 1 {
            return refuse(DecodeFault::Version(wire.version));
        }
        if wire.follow_on {
            return refuse(DecodeFault::Bundled);
        }
        if messages::is_about_session(message_type) != header.session.is_some() {
            return refuse(DecodeFault::Session);
        }
        let elements = octets.get(wire.encoded_len()..).filter(|_| fits);
        let Some(elements) = elements else {
            return refuse(DecodeFault::Length);
        };
        let mut notes = Notes::default();
        match Body::read(message_type, elements, &mut notes) {
            Some(Ok(body)) => Ok(Received {
                message: Self { header, body },
                ignored: notes.ignored,
            }),
            Some(Err(Fault::Element { cause, id, .. })) => {
                refuse(DecodeFault::Element { cause, element: id })
            }
            Some(Err(Fault::Value)) => refuse(DecodeFault::Length),
            None => refuse(DecodeFault::MessageType(message_type)),
        }
    }

    /// Writes the message as the only one of a datagram.
    ///
    /// # Errors
    ///
    /// If it breaks a rule of the protocol, or is too long.
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        let Header {
            sequence,
            session,
            priority,
        } = self.header;
        let message_type = self.body.message_type();
        if messages::is_about_session(message_type) {
            let session = session.ok_or(EncodeError::Missing("session"))?;
            // The receiver has not chosen a name yet (TS 29.244 §7.2.2.4.2).
            if matches!(self.body, Body::SessionEstablishmentRequest(_)) && session != Seid(0) {
                return Err(EncodeError::Invalid("session"));
            }
        } else if session.is_some() {
            return Err(EncodeError::Invalid("session"));
        } else if priority.is_some() {
            return Err(EncodeError::Invalid("priority"));
        }
        let [0, sequence @ ..] = sequence.to_be_bytes() else {
            return Err(EncodeError::Invalid("sequence"));
        };
        if priority.is_some_and(|priority| priority > 15) {
            return Err(EncodeError::Invalid("priority"));
        }

        // The version, whether there is a priority, and whether there is a session.
        let flags = 1 << 5 | u8::from(priority.is_some()) << 1 | u8::from(session.is_some());
        let mut octets = Vec::from([flags, message_type, 0, 0]);
        if let Some(Seid(session)) = session {
            octets.extend(session.to_be_bytes());
        }
        octets.extend(sequence);
        octets.push(priority.unwrap_or(0) << 4);
        self.body.write(&mut octets)?;
        if octets.len() > MAX_MESSAGE_LEN {
            return Err(EncodeError::TooLong);
        }
        let length = u16::try_from(octets.len() - 4).map_err(|_| EncodeError::TooLong)?;
        octets.splice(2..4, length.to_be_bytes());
        Ok(octets)
    }
}
