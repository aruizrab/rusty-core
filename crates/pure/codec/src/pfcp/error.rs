//! Why a message cannot be read or written, and what to answer.

use core::{error::Error, fmt};

use serde::Serialize;

use super::{Body, Cause, Header, Message, NodeId, Seid, VersionNotSupportedResponse, messages};

/// What is wrong with a message that cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum DecodeFault {
    /// It is longer than [`MAX_MESSAGE_LEN`](super::MAX_MESSAGE_LEN).
    TooLong,
    /// It is shorter than its header (TS 29.244 §7.6.3).
    TooShort,
    /// It has another version of the protocol than 1 (TS 29.244 §7.6.2).
    Version(u8),
    /// It is one of several in a datagram, which only peers may send that both have
    /// the feature `BUNDL` (TS 29.244 §6.5).
    Bundled,
    /// Its length is not what the header says (TS 29.244 §7.6.3).
    Length,
    /// It is of an unknown type (TS 29.244 §7.6.4).
    MessageType(u8),
    /// It has the name of a session although it is not about one, or the other way
    /// round (TS 29.244 §7.2.2).
    Session,
    /// An element is missing or wrong (TS 29.244 §7.6.6 to §7.6.8).
    Element {
        /// What is wrong with it.
        cause: Cause,
        /// Its type, or 0 if that cannot be told.
        element: u16,
    },
}

/// A message that cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct DecodeError {
    pub(super) fault: DecodeFault,
    /// Type and header, if they could be read.
    pub(super) start: Option<(u8, Header)>,
}

impl DecodeError {
    /// What is wrong.
    #[must_use]
    pub const fn fault(&self) -> DecodeFault {
        self.fault
    }

    /// The header, if it could be read.
    #[must_use]
    pub fn header(&self) -> Option<Header> {
        self.start.map(|(_, header)| header)
    }

    /// Whether it is an answer. `false` if that cannot be told.
    #[must_use]
    pub fn is_response(&self) -> bool {
        self.start
            .is_some_and(|(kind, _)| messages::is_response(kind))
    }

    /// Whether it answers a request of this type.
    pub(super) fn answers(&self, request: u8) -> bool {
        (self.start).is_some_and(|(kind, _)| messages::answers(kind, request))
    }

    /// The cause to reject a request with. `None` if the standard has no cause for the
    /// fault.
    #[must_use]
    pub const fn cause(&self) -> Option<Cause> {
        match self.fault {
            DecodeFault::Length => Some(Cause::InvalidLength),
            DecodeFault::Element { cause, .. } => Some(cause),
            _ => None,
        }
    }

    /// The answer to send. `None` if the message has to be discarded, as all faulty
    /// responses are (TS 29.244 §7.6).
    ///
    /// An answer about a session is addressed to session 0, because this function does
    /// not know the name that the peer gave to it. A receiver that knows the session
    /// from [`header`](Self::header) puts that name into the answer.
    #[must_use]
    pub fn answer(&self, node: &NodeId) -> Option<Message> {
        let (message_type, header) = self.start?;
        let body = if matches!(self.fault, DecodeFault::Version(_)) {
            // An answer to this answer could go on forever.
            (message_type != 11).then(|| VersionNotSupportedResponse {}.into())
        } else {
            let element = match self.fault {
                DecodeFault::Element { element, .. } if element != 0 => Some(element),
                _ => None,
            };
            Body::rejection(message_type, node, self.cause()?, element)
        }?;
        let session = messages::is_about_session(body.message_type());
        Some(Message {
            header: Header {
                sequence: header.sequence,
                session: session.then_some(Seid(0)),
                priority: header.priority.filter(|_| session),
            },
            body,
        })
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid PFCP message: ")?;
        f.write_str(match self.fault {
            DecodeFault::TooLong => "it is too long",
            DecodeFault::TooShort => "it is shorter than its header",
            DecodeFault::Version(version) => {
                return write!(f, "it has version {version} of the protocol");
            }
            DecodeFault::Bundled => "it is one of several in a datagram",
            DecodeFault::Length => "its length is not what its header says",
            DecodeFault::MessageType(kind) => return write!(f, "its type {kind} is unknown"),
            DecodeFault::Session => {
                "it names a session although it is not about one, or the other way round"
            }
            DecodeFault::Element { cause, element: 0 } => {
                return write!(f, "an element is missing or wrong ({cause:?})");
            }
            DecodeFault::Element { cause, element } => {
                return write!(f, "element {element} is missing or wrong ({cause:?})");
            }
        })
    }
}

impl Error for DecodeError {}

/// Why a message cannot be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum EncodeError {
    /// This field is needed, because of the table or because of another field.
    Missing(&'static str),
    /// This field has a value that the protocol does not have.
    Invalid(&'static str),
    /// The message would be longer than [`MAX_MESSAGE_LEN`](super::MAX_MESSAGE_LEN).
    TooLong,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(field) => write!(f, "PFCP message without {field}"),
            Self::Invalid(field) => write!(f, "PFCP message with an invalid {field}"),
            Self::TooLong => f.write_str("PFCP message that is too long"),
        }
    }
}

impl Error for EncodeError {}
