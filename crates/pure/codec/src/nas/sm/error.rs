//! What can go wrong, and what to answer (TS 24.501 §7 and §6.4.1.3).

use core::fmt;

use rusty_core_types::PduSessionId;
use serde::Serialize;

use super::{
    Body, EstablishmentReject, Message, ModificationCommandReject, ReleaseComplete, ReleaseReject,
    ReleaseRequest, SmCause, Status, Transaction,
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
    /// error (§6.4.1.3). Also one of a new session that lacks a rate that its 5QI needs.
    Qos,
    /// The `QoS` rules do not go together, a semantic error (§6.4.1.3): there is not
    /// exactly one default rule, two have the same number or precedence, or a session
    /// of unstructured data has more than the default one or describes another flow.
    /// Also one that changes or deletes what a new session does not have.
    QosSemantics,
    /// A packet filter in a `QoS` rule is wrong (§6.4.1.3).
    PacketFilter,
    /// It changes a rule that sorts packets into flows, instead of replacing it, which is not implemented.
    RuleChange,
    /// Any other fault.
    Malformed,
}

impl Fault {
    /// The cause for a fault in the `QoS` (§6.3.2.4 and §6.4.1.3).
    pub(super) const fn qos_cause(self) -> SmCause {
        match self {
            Self::QosSemantics => SmCause::SemanticQosError,
            Self::PacketFilter => SmCause::SyntacticalPacketFilterError,
            // As from a phone that already has as many rules as it can have.
            Self::RuleChange => SmCause::InsufficientResources,
            // The others are not about the QoS, and do not get here.
            Self::Qos
            | Self::TooLong
            | Self::TooShort
            | Self::WrongProtocol
            | Self::ReservedTransaction
            | Self::ReservedSession
            | Self::UnknownType(_)
            | Self::InvalidMandatory
            | Self::Malformed => SmCause::SyntacticalQosError,
        }
    }
}

/// The start of a message, which can be read even if the rest cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Header {
    pub(super) session: Option<PduSessionId>,
    pub(super) transaction: Option<Transaction>,
    pub(super) code: u8,
}

/// A procedure of a data session (TS 24.501 §6.3 and §6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Procedure {
    /// It sets a session up.
    Establishment,
    /// It changes a session. No phone asks for that here, so none with a transaction is ever
    /// under way.
    Modification,
    /// It releases a session.
    Release,
}

/// What the header of a message says about its fate, before anybody looks at the content.
enum Verdict {
    /// Nobody gets an answer.
    Ignored,
    /// The header is already wrong.
    Wrong(SmCause),
    /// The content decides.
    Fine,
}

impl Header {
    /// Checks what the numbers alone tell, in the order that §7.1 demands: the transaction,
    /// the session, the type.
    ///
    /// Whether a number is in use is not known here.
    const fn verdict(self, receiver: Side) -> Verdict {
        match (receiver, self.code, self.transaction) {
            // §7.3.1, network, b and c.
            (Side::Network, Message::AUTHENTICATION_COMPLETE, Some(_))
            | (
                Side::Network,
                Message::ESTABLISHMENT_REQUEST
                | Message::MODIFICATION_REQUEST
                | Message::RELEASE_REQUEST,
                None,
            )
            // §7.3.1, phone, d.
            | (
                Side::Phone,
                Message::AUTHENTICATION_COMMAND | Message::AUTHENTICATION_RESULT,
                Some(_),
            ) => return Verdict::Wrong(SmCause::InvalidPtiValue),
            // §7.3.1, phone, e.
            (
                Side::Phone,
                Message::ESTABLISHMENT_ACCEPT
                | Message::ESTABLISHMENT_REJECT
                | Message::MODIFICATION_REJECT
                | Message::RELEASE_REJECT,
                None,
            ) => return Verdict::Ignored,
            _ => {}
        }
        match (receiver, self.code, self.session) {
            // §7.3.2, phone, a.
            (Side::Phone, _, None) => Verdict::Ignored,
            // §7.3.2, network, b. A request to change a session would get a reject too
            // (a), but that message is not implemented, so it goes on to its type.
            (Side::Network, Message::RELEASE_REQUEST, None) => {
                Verdict::Wrong(SmCause::InvalidSessionIdentity)
            }
            // §7.4.
            _ if !Body::is_type_for(self.code, receiver) => {
                Verdict::Wrong(SmCause::MessageTypeNotImplemented)
            }
            _ => Verdict::Fine,
        }
    }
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

    /// The cause that the side that received the message reports, or `None` if it ignores
    /// the message.
    ///
    /// It can be about the header and not the [`fault`](Self::fault), because the checks have
    /// an order (§7.1): the transaction (§7.3.1), the session (§7.3.2), the type (§7.4) and
    /// then the content. Only what the message itself shows is checked. Whether its
    /// transaction or session is in use is for the receiver to find out. For the transaction,
    /// [`ends`](Self::ends) says when that matters more than this cause.
    #[must_use]
    pub const fn cause(self, receiver: Side) -> Option<SmCause> {
        let Some(header) = self.header else {
            return None;
        };
        match header.verdict(receiver) {
            Verdict::Ignored => return None,
            Verdict::Wrong(cause) => return Some(cause),
            Verdict::Fine => {}
        }
        Some(match self.fault {
            Fault::TooShort
            | Fault::WrongProtocol
            | Fault::ReservedTransaction
            | Fault::ReservedSession => return None,
            Fault::UnknownType(_) => SmCause::MessageTypeNotImplemented,
            Fault::InvalidMandatory => SmCause::InvalidMandatoryInformation,
            fault
            @ (Fault::Qos | Fault::QosSemantics | Fault::PacketFilter | Fault::RuleChange) => {
                fault.qos_cause()
            }
            Fault::TooLong | Fault::Malformed => SmCause::ProtocolErrorUnspecified,
        })
    }

    /// Whether the message is a command to change a session. A phone that closes the session
    /// ignores it, whatever is wrong with it (§6.4.3.5 b).
    #[must_use]
    pub fn is_modification_command(self) -> bool {
        (self.header).is_some_and(|header| header.code == Message::MODIFICATION_COMMAND)
    }

    /// The procedure that the message ends, or `None` if it is a message that ends none for
    /// this receiver.
    ///
    /// The transaction of such a message must be that of a procedure under way, and this is
    /// checked before the content (§7.1). So if it is not, the receiver reports
    /// [`SmCause::PtiMismatch`] and not the [`cause`](Self::cause) (§7.3.1, network, a, and
    /// phone, a to c). An exception is a message that the phone ignores, which has no cause.
    ///
    /// Commands to release a session are not among them, because the phone has to look at
    /// more than that: the network can repeat one that the phone has already followed.
    #[must_use]
    pub const fn ends(self, receiver: Side) -> Option<Procedure> {
        let Some(header) = self.header else {
            return None;
        };
        match (receiver, header.code) {
            (Side::Phone, Message::ESTABLISHMENT_ACCEPT | Message::ESTABLISHMENT_REJECT) => {
                Some(Procedure::Establishment)
            }
            (Side::Phone, Message::MODIFICATION_REJECT)
            | (
                Side::Network,
                Message::MODIFICATION_COMPLETE | Message::MODIFICATION_COMMAND_REJECT,
            ) => Some(Procedure::Modification),
            // The network also starts this by itself, and then there is no transaction.
            (Side::Phone, Message::MODIFICATION_COMMAND) if header.transaction.is_some() => {
                Some(Procedure::Modification)
            }
            (Side::Phone, Message::RELEASE_REJECT) | (Side::Network, Message::RELEASE_COMPLETE) => {
                Some(Procedure::Release)
            }
            _ => None,
        }
    }

    /// The message to answer with, or `None` if nobody can be told. It reports the
    /// [`cause`](Self::cause).
    ///
    /// It ends the procedure of the faulty message where the specification says how
    /// (§7.3.2, §7.5.3), and is a [`Status`] otherwise. That depends on the side that received
    /// it, because a phone has no message to end what only a phone starts.
    ///
    /// A phone that was offered a session with a fault in its `QoS` asks to release
    /// it. Often, §6.4.1.3 lets it keep the session and ask for a change, such as when
    /// only a rule or flow besides the default one is at fault. That is not implemented.
    ///
    /// The answer has the transaction and the session of the faulty message, also if they are
    /// wrong. For a request to release a session, which starts a transaction, the phone can
    /// take another.
    #[must_use]
    pub fn answer(self, receiver: Side) -> Option<Message> {
        let (cause, header) = (self.cause(receiver)?, self.header?);
        let is_about_qos = matches!(
            cause,
            SmCause::SyntacticalQosError
                | SmCause::SemanticQosError
                | SmCause::SyntacticalPacketFilterError
                | SmCause::InsufficientResources
        );
        let ends_procedure = is_about_qos
            || matches!(
                cause,
                SmCause::InvalidSessionIdentity | SmCause::InvalidMandatoryInformation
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
            // Only for such faults (§6.3.2.4). §7.5.3 does not name this command.
            (Side::Phone, Message::MODIFICATION_COMMAND) if is_about_qos => {
                ModificationCommandReject { cause }.into()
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
            Fault::RuleChange => {
                "session message changes a part of a QoS rule, which is not implemented"
            }
            Fault::PacketFilter => "session message has an invalid packet filter",
            Fault::Malformed => "session message is malformed",
        })
    }
}

impl core::error::Error for DecodeError {}
