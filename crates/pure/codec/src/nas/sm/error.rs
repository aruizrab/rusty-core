//! What can go wrong, and what to answer (TS 24.501 §7 and §6.4.1.3).

use core::fmt;

use rusty_core_types::PduSessionId;
use serde::Serialize;

use super::{
    Body, EstablishmentReject, Message, ReleaseComplete, ReleaseReject, ReleaseRequest, SmCause,
    Status, Transaction,
};
use crate::nas::Side;

/// What is wrong with a received message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum Fault {
    /// It is longer than the 65,535 octets that a transport message can carry.
    TooLong,
    /// It ends before the type of the message (§7.2.1).
    TooShort,
    /// It is not a message of session management.
    WrongProtocol,
    /// Its transaction has the reserved number 255 (§7.3.1).
    ReservedTransaction,
    /// Its session has a number that phones do not use (§7.3.2). That clause wants
    /// the network to refuse a request to release such a session, but the AMF, which
    /// finds the SMF by this number, has nowhere to send it.
    ReservedSession,
    /// Its type is unknown or not implemented (§7.4).
    UnknownType(u8),
    /// A mandatory element is missing or wrong, or there is an unknown one that
    /// must be understood (§7.5.1).
    InvalidMandatory,
    /// A `QoS` rule or the description of a flow is wrong in itself, a syntactical
    /// error (§6.4.1.3). Also any flow with a guaranteed rate, which is not implemented.
    Qos,
    /// The `QoS` rules do not go together, a semantic error (§6.4.1.3): there is not
    /// exactly one default rule, two have the same number or precedence, or a session
    /// of unstructured data has more than the default one or describes another flow.
    /// Also one that changes or deletes what a new session does not have.
    QosSemantics,
    /// A packet filter in a `QoS` rule is wrong (§6.4.1.3).
    PacketFilter,
    /// Any other fault.
    Malformed,
}

/// The start of a message, which can be read even if the rest cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Header {
    pub(super) session: Option<PduSessionId>,
    pub(super) transaction: Option<Transaction>,
    pub(super) code: u8,
}

/// Why a message was not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct DecodeError {
    pub(super) fault: Fault,
    /// Absent if the message is ignored or could not be read that far.
    pub(super) header: Option<Header>,
}

impl DecodeError {
    pub(super) const fn early(fault: Fault) -> Self {
        Self {
            fault,
            header: None,
        }
    }

    /// What is wrong with the message.
    #[must_use]
    pub const fn fault(self) -> Fault {
        self.fault
    }

    /// The cause to report, or `None` for a message that is ignored.
    #[must_use]
    pub const fn cause(self) -> Option<SmCause> {
        Some(match self.fault {
            Fault::TooShort
            | Fault::WrongProtocol
            | Fault::ReservedTransaction
            | Fault::ReservedSession => return None,
            Fault::UnknownType(_) => SmCause::MessageTypeNotImplemented,
            Fault::InvalidMandatory => SmCause::InvalidMandatoryInformation,
            Fault::Qos => SmCause::SyntacticalQosError,
            Fault::QosSemantics => SmCause::SemanticQosError,
            Fault::PacketFilter => SmCause::SyntacticalPacketFilterError,
            Fault::TooLong | Fault::Malformed => SmCause::ProtocolErrorUnspecified,
        })
    }

    /// The message to answer with, or `None` if nobody can be told.
    ///
    /// It ends the procedure of the faulty message where the specification says how
    /// (§7.5.3), and is a [`Status`] otherwise. That depends on the side that received
    /// it, because a phone has no message to end what only a phone starts.
    ///
    /// A phone that was offered a session with a fault in its `QoS` asks to release
    /// it. Often, §6.4.1.3 lets it keep the session and ask for a change, such as when
    /// only a rule or flow besides the default one is at fault. That is not implemented.
    ///
    /// Whether the message has a transaction and a session comes first (§7.3), and is not
    /// checked here. Without them, there is another answer or none.
    ///
    /// The answer has the transaction of the faulty message. For a request to
    /// release a session, which starts a transaction, the phone can take another.
    #[must_use]
    pub fn answer(self, receiver: Side) -> Option<Message> {
        let (cause, header) = (self.cause()?, self.header?);
        let ends_procedure = matches!(
            self.fault,
            Fault::InvalidMandatory | Fault::Qos | Fault::QosSemantics | Fault::PacketFilter
        );
        let body: Body = match (receiver, header.code) {
            (Side::Network, Message::ESTABLISHMENT_REQUEST) if ends_procedure => {
                EstablishmentReject::new(cause).into()
            }
            (Side::Phone, Message::ESTABLISHMENT_ACCEPT) if ends_procedure => {
                ReleaseRequest { cause: Some(cause) }.into()
            }
            (Side::Network, Message::RELEASE_REQUEST) if ends_procedure => {
                ReleaseReject { cause }.into()
            }
            (Side::Phone, Message::RELEASE_COMMAND) if ends_procedure => {
                ReleaseComplete { cause: Some(cause) }.into()
            }
            _ => Status { cause }.into(),
        };
        Some(Message {
            session: header.session,
            transaction: header.transaction,
            body,
        })
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.fault {
            Fault::TooLong => "session message is too long",
            Fault::TooShort => "session message is too short",
            Fault::WrongProtocol => "not a NAS message of session management",
            Fault::ReservedTransaction => "session message has a reserved transaction number",
            Fault::ReservedSession => "session message has a session number that no phone uses",
            Fault::UnknownType(code) => {
                return write!(f, "session message type {code} is not implemented");
            }
            Fault::InvalidMandatory => "session message has invalid mandatory information",
            Fault::Qos => "session message has an invalid QoS rule or flow description",
            Fault::QosSemantics => "session message has QoS rules that contradict each other",
            Fault::PacketFilter => "session message has an invalid packet filter",
            Fault::Malformed => "session message is malformed",
        })
    }
}

impl core::error::Error for DecodeError {}
