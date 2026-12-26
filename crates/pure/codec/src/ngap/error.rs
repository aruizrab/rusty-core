//! What can go wrong, and what to answer (TS 38.413 §10).

use alloc::vec::Vec;
use core::fmt;

use serde::Serialize;

use super::{
    AmfUeNgapId, Cause, CauseProtocol, Criticality, CriticalityDiagnostics, ErrorIndication,
    HandoverFailure, HandoverPreparationFailure, HandoverRequest, HandoverRequired, IeDiagnostics,
    InitialContextSetupFailure, InitialContextSetupRequest, Message, NgSetupFailure,
    NgSetupRequest, RanUeNgapId, TriggeringMessage,
};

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

/// The start of a message, which can be read even if the rest cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Header {
    pub(super) procedure_code: u8,
    pub(super) triggering_message: TriggeringMessage,
    pub(super) criticality: Criticality,
}

/// The numbers of a phone, as far as a message has them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(super) struct UeIds {
    pub(super) amf: Option<AmfUeNgapId>,
    pub(super) ran: Option<RanUeNgapId>,
}

/// Why a message was not accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DecodeError {
    pub(super) fault: Fault,
    pub(super) header: Option<Header>,
    pub(super) ue_ids: UeIds,
    pub(super) elements: Vec<IeDiagnostics>,
}

impl DecodeError {
    pub(super) const fn early(fault: Fault) -> Self {
        Self {
            fault,
            header: None,
            ue_ids: UeIds {
                amf: None,
                ran: None,
            },
            elements: Vec::new(),
        }
    }

    /// A fault that was found when only the start of the message was read.
    pub(super) const fn after(header: Header, fault: Fault) -> Self {
        let mut error = Self::early(fault);
        error.header = Some(header);
        error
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
        let cause = match self.fault {
            Fault::TooLong => CauseProtocol::Unspecified,
            Fault::Malformed => CauseProtocol::TransferSyntaxError,
            Fault::Elements => CauseProtocol::AbstractSyntaxErrorReject,
            Fault::FalselyConstructed => {
                CauseProtocol::AbstractSyntaxErrorFalselyConstructedMessage
            }
            Fault::UnknownProcedure => match self.header?.criticality {
                Criticality::Reject => CauseProtocol::AbstractSyntaxErrorReject,
                Criticality::Notify => CauseProtocol::AbstractSyntaxErrorIgnoreAndNotify,
                Criticality::Ignore => return None,
            },
        };
        Some(Cause::Protocol(cause))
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
        // Faults that were found after the message could be told apart.
        let understood = matches!(self.fault, Fault::Elements | Fault::FalselyConstructed);
        if let Some(header) = self.header {
            let code = header.procedure_code;
            let starts = header.triggering_message == TriggeringMessage::Initiating;
            if code == ErrorIndication::PROCEDURE_CODE || (understood && !starts) {
                return None;
            }
            // The answer itself says which procedure it is about (§9.3.1.3).
            let diagnostics = (!self.elements.is_empty()).then(|| CriticalityDiagnostics {
                elements: self.elements.clone(),
                ..CriticalityDiagnostics::default()
            });
            let failure = understood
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
            _ => return None,
        };
        Some(failure)
    }
}

impl Header {
    pub(super) fn diagnostics(self, elements: Vec<IeDiagnostics>) -> CriticalityDiagnostics {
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
        f.write_str(match self.fault {
            Fault::TooLong => "NGAP message is too long",
            Fault::Malformed => "NGAP message is malformed",
            Fault::UnknownProcedure => "NGAP procedure is not implemented",
            Fault::Elements => "NGAP message misses elements, or has some that are not understood",
            Fault::FalselyConstructed => "NGAP message has elements out of order or repeated",
        })?;
        if let Some(header) = self.header {
            write!(f, " (procedure {}", header.procedure_code)?;
            for element in &self.elements {
                write!(f, ", element {} {:?}", element.id, element.error)?;
            }
            f.write_str(")")?;
        }
        Ok(())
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
            Self::Missing(field) => write!(f, "NGAP message lacks its mandatory field {field}"),
            Self::Invalid(field) => write!(f, "NGAP message has an invalid {field}"),
            Self::TooLong => f.write_str("NGAP message is too long"),
        }
    }
}

impl core::error::Error for EncodeError {}
