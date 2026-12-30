//! What can go wrong, and what to answer (TS 38.413 §10).

use alloc::vec::Vec;
use core::fmt;

use rusty_core_types::PduSessionId;
use serde::Serialize;

use super::{
    AmfUeNgapId, Cause, CauseProtocol, Criticality, CriticalityDiagnostics, ErrorIndication,
    HandoverFailure, HandoverPreparationFailure, HandoverRequest, HandoverRequired, IeDiagnostics,
    InitialContextSetupFailure, InitialContextSetupRequest, Message, NgSetupFailure,
    NgSetupRequest, PathNotSwitchedTransfer, PathSwitchRequest, PathSwitchRequestFailure,
    RanUeNgapId, SessionItem, TriggeringMessage, UeContextModificationFailure,
    UeContextModificationRequest, UeNgapIds, ies::first,
};

/// Identifiers that every message uses alike (§9.4.7).
const ID_AMF_UE_NGAP_ID: u16 = 10;
const ID_RAN_UE_NGAP_ID: u16 = 85;
const ID_UE_NGAP_IDS: u16 = 114;
/// Those of a Path Switch Request: the number from the AMF, and the sessions to switch.
const ID_SOURCE_AMF_UE_NGAP_ID: u16 = 100;
const ID_SESSIONS_TO_SWITCH: u16 = 76;

/// What is wrong with a received message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum Fault {
    /// It is longer than [`MAX_MESSAGE_LEN`](crate::MAX_MESSAGE_LEN).
    TooLong,
    /// Its octets are not an encoding of a message (§10.2).
    Malformed,
    /// Its procedure is unknown or not implemented (§10.3.4.1).
    UnknownProcedure,
    /// Information elements that it cannot do without are missing or not
    /// understood (§10.3.4, §10.3.5).
    Elements,
    /// Its information elements are in the wrong order or repeated (§10.3.6).
    FalselyConstructed,
}

impl Fault {
    /// The cause to report, or `None` if the sender does not want to know.
    pub(crate) fn cause(self, header: Option<Header>) -> Option<CauseProtocol> {
        Some(match self {
            Self::TooLong => CauseProtocol::Unspecified,
            Self::Malformed => CauseProtocol::TransferSyntaxError,
            Self::Elements => CauseProtocol::AbstractSyntaxErrorReject,
            Self::FalselyConstructed => CauseProtocol::AbstractSyntaxErrorFalselyConstructedMessage,
            Self::UnknownProcedure => match header?.criticality {
                Criticality::Reject => CauseProtocol::AbstractSyntaxErrorReject,
                Criticality::Notify => CauseProtocol::AbstractSyntaxErrorIgnoreAndNotify,
                Criticality::Ignore => return None,
            },
        })
    }

    /// Whether it was found after the message could be told apart.
    pub(crate) const fn is_understood(self) -> bool {
        matches!(self, Self::Elements | Self::FalselyConstructed)
    }

    /// Whether the sender gets an answer, given the procedure code of the Error Indication. See
    /// [`DecodeError::answer`] for when it does not.
    pub(crate) fn is_answered(self, header: Option<Header>, error_indication: u8) -> bool {
        header.is_none_or(|header| {
            let starts = header.triggering_message == TriggeringMessage::Initiating;
            header.procedure_code != error_indication && (starts || !self.is_understood())
        })
    }

    /// Says what is wrong with a message of this protocol.
    pub(crate) fn describe(
        self,
        protocol: &str,
        header: Option<Header>,
        elements: &[IeDiagnostics],
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        f.write_str(protocol)?;
        f.write_str(match self {
            Self::TooLong => " message is too long",
            Self::Malformed => " message is malformed",
            Self::UnknownProcedure => " procedure is not implemented",
            Self::Elements => " message misses elements, or has some that are not understood",
            Self::FalselyConstructed => " message has elements out of order or repeated",
        })?;
        if let Some(header) = header {
            write!(f, " (procedure {}", header.procedure_code)?;
            for element in elements {
                write!(f, ", {element}")?;
            }
            f.write_str(")")?;
        }
        Ok(())
    }
}

/// The start of a message, which can be read even if the rest cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Header {
    pub(crate) procedure_code: u8,
    pub(crate) triggering_message: TriggeringMessage,
    pub(crate) criticality: Criticality,
}

/// The numbers of a phone, as far as a message has them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
struct UeIds {
    amf: Option<AmfUeNgapId>,
    ran: Option<RanUeNgapId>,
}

/// What is wrong with a message, or with a part of it that has elements like a message.
#[derive(Debug)]
pub(crate) struct Flaw {
    pub(crate) fault: Fault,
    pub(crate) header: Option<Header>,
    pub(crate) elements: Vec<IeDiagnostics>,
}

impl Flaw {
    pub(crate) const fn early(fault: Fault) -> Self {
        Self {
            fault,
            header: None,
            elements: Vec::new(),
        }
    }

    /// A fault that was found when only the start of the message was read.
    pub(crate) const fn after(header: Header, fault: Fault) -> Self {
        Self {
            fault,
            header: Some(header),
            elements: Vec::new(),
        }
    }
}

/// Why a message was not accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DecodeError {
    fault: Fault,
    header: Option<Header>,
    ue_ids: UeIds,
    /// Those of a Path Switch Request, which its failure has to list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sessions: Vec<PduSessionId>,
    elements: Vec<IeDiagnostics>,
}

impl From<Flaw> for DecodeError {
    fn from(flaw: Flaw) -> Self {
        Self {
            fault: flaw.fault,
            header: flaw.header,
            ue_ids: UeIds::default(),
            sessions: Vec::new(),
            elements: flaw.elements,
        }
    }
}

impl DecodeError {
    /// `elements` are those of the message, which may say which phone it is about.
    pub(super) fn about(flaw: Flaw, elements: &[u8]) -> Self {
        let pair = match first(elements, ID_UE_NGAP_IDS) {
            Some(UeNgapIds::Pair { amf, ran }) => (Some(amf), Some(ran)),
            Some(UeNgapIds::Amf(amf)) => (Some(amf), None),
            None => (None, None),
        };
        let mut ue_ids = UeIds {
            amf: first(elements, ID_AMF_UE_NGAP_ID).or(pair.0),
            ran: first(elements, ID_RAN_UE_NGAP_ID).or(pair.1),
        };
        let mut sessions = Vec::new();
        if flaw.header.is_some_and(Header::is_path_switch_request) {
            ue_ids.amf = first(elements, ID_SOURCE_AMF_UE_NGAP_ID);
            let items: Option<Vec<SessionItem>> = first(elements, ID_SESSIONS_TO_SWITCH);
            sessions.extend(items.into_iter().flatten().map(|item| item.session));
        }
        Self {
            ue_ids,
            sessions,
            ..Self::from(flaw)
        }
    }

    /// What is wrong with the message.
    #[must_use]
    pub const fn fault(&self) -> Fault {
        self.fault
    }

    /// The information elements that are missing or not understood.
    #[must_use]
    pub fn elements(&self) -> &[IeDiagnostics] {
        &self.elements
    }

    /// The cause to report, or `None` if the sender does not want to know.
    #[must_use]
    pub fn cause(&self) -> Option<Cause> {
        self.fault.cause(self.header).map(Cause::Protocol)
    }

    /// The message to answer with, or `None` if the receiver has to deal with the
    /// fault on its own.
    ///
    /// That is the failure message of the procedure if it has one and enough was
    /// understood to fill it, and an Error Indication otherwise (§10.3.4.2,
    /// §10.3.5, §10.3.6).
    ///
    /// Two faults get no answer: any in an Error Indication (§10.5), and wrong
    /// elements in a message that is an answer itself (§10.3.4.2, §10.3.5). Such a
    /// message that cannot even be decoded gets an Error Indication like any other
    /// (§10.2).
    #[must_use]
    pub fn answer(&self) -> Option<Message> {
        let cause = self.cause()?;
        if !self
            .fault
            .is_answered(self.header, ErrorIndication::PROCEDURE_CODE)
        {
            return None;
        }
        if let Some(header) = self.header {
            let code = header.procedure_code;
            // The answer itself says which procedure it is about (§9.3.1.3).
            let diagnostics = (!self.elements.is_empty()).then(|| CriticalityDiagnostics {
                elements: self.elements.clone(),
                ..CriticalityDiagnostics::default()
            });
            let failure = (self.fault.is_understood())
                .then(|| self.failure(code, cause, diagnostics))
                .flatten();
            if failure.is_some() {
                return failure;
            }
        }
        Some(Message::from(ErrorIndication {
            amf_ue_id: self.ue_ids.amf,
            ran_ue_id: self.ue_ids.ran,
            cause: Some(cause),
            diagnostics: self
                .header
                .map(|header| header.diagnostics(self.elements.clone())),
            s_tmsi: None,
        }))
    }

    /// The message that refuses a request of this procedure, if there is one and the numbers in it
    /// are known.
    fn failure(
        &self,
        procedure_code: u8,
        cause: Cause,
        diagnostics: Option<CriticalityDiagnostics>,
    ) -> Option<Message> {
        let cause = Some(cause);
        let UeIds { amf, ran } = self.ue_ids;
        let failure = match procedure_code {
            NgSetupRequest::PROCEDURE_CODE => Message::from(NgSetupFailure {
                cause,
                time_to_wait: None,
                diagnostics,
            }),
            InitialContextSetupRequest::PROCEDURE_CODE => {
                Message::from(InitialContextSetupFailure {
                    amf_ue_id: amf?,
                    ran_ue_id: ran?,
                    cause,
                    diagnostics,
                })
            }
            UeContextModificationRequest::PROCEDURE_CODE => {
                Message::from(UeContextModificationFailure {
                    amf_ue_id: amf?,
                    ran_ue_id: ran?,
                    cause,
                    diagnostics,
                })
            }
            HandoverRequired::PROCEDURE_CODE => Message::from(HandoverPreparationFailure {
                amf_ue_id: amf?,
                ran_ue_id: ran?,
                cause,
                diagnostics,
            }),
            HandoverRequest::PROCEDURE_CODE => Message::from(HandoverFailure {
                amf_ue_id: amf?,
                cause,
                diagnostics,
            }),
            // It gives the cause for each session, of which it needs at least one (§9.2.3.10).
            PathSwitchRequest::PROCEDURE_CODE if !self.sessions.is_empty() => {
                let transfer = PathNotSwitchedTransfer { cause: cause? }.encode().ok()?;
                let released = self.sessions.iter().map(|session| SessionItem {
                    session: *session,
                    transfer: transfer.clone(),
                });
                Message::from(PathSwitchRequestFailure {
                    amf_ue_id: amf?,
                    ran_ue_id: ran?,
                    released: Some(released.collect()),
                    diagnostics,
                })
            }
            _ => return None,
        };
        Some(failure)
    }
}

impl Header {
    fn is_path_switch_request(self) -> bool {
        self.procedure_code == PathSwitchRequest::PROCEDURE_CODE
            && self.triggering_message == TriggeringMessage::Initiating
    }

    pub(crate) fn diagnostics(self, elements: Vec<IeDiagnostics>) -> CriticalityDiagnostics {
        CriticalityDiagnostics {
            procedure_code: Some(self.procedure_code),
            triggering_message: Some(self.triggering_message),
            procedure_criticality: Some(self.criticality),
            elements,
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fault.describe("NGAP", self.header, &self.elements, f)
    }
}

impl core::error::Error for DecodeError {}

/// Why a message cannot be sent. The text is the name of the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum EncodeError {
    /// The field is mandatory for a sender.
    Missing(&'static str),
    /// The field does not fit, such as a list that is empty or too long.
    Invalid(&'static str),
    /// The message is longer than [`MAX_MESSAGE_LEN`](crate::MAX_MESSAGE_LEN).
    TooLong,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(field) => write!(f, "message lacks its mandatory field {field}"),
            Self::Invalid(field) => write!(f, "message has an invalid {field}"),
            Self::TooLong => f.write_str("message is too long"),
        }
    }
}

impl core::error::Error for EncodeError {}
