//! What can go wrong, and what to answer. TS 38.423 §10 applies the rules of TS 38.413 §10.

use alloc::vec::Vec;
use core::fmt;

use serde::Serialize;

use super::{
    Cause, ErrorIndication, HandoverPreparationFailure, HandoverRequest, Message, UeXnapId,
    XnSetupFailure, XnSetupRequest,
};
use crate::ngap::{
    CriticalityDiagnostics, Fault, IeDiagnostics,
    error::{Flaw, Header},
    ies::first,
};

/// Identifiers of the numbers of a phone, which every message uses alike but the Error Indication
/// (TS 38.423 §9.3.7).
const ID_SOURCE_UE_XNAP_ID: u16 = 73;
const ID_TARGET_UE_XNAP_ID: u16 = 79;

/// Why a message was not accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DecodeError {
    fault: Fault,
    header: Option<Header>,
    source_id: Option<UeXnapId>,
    target_id: Option<UeXnapId>,
    elements: Vec<IeDiagnostics>,
}

impl From<Flaw> for DecodeError {
    fn from(flaw: Flaw) -> Self {
        Self {
            fault: flaw.fault,
            header: flaw.header,
            source_id: None,
            target_id: None,
            elements: flaw.elements,
        }
    }
}

impl DecodeError {
    /// `elements` are those of the message, which may say which phone it is about.
    pub(super) fn about(flaw: Flaw, elements: &[u8]) -> Self {
        Self {
            source_id: first(elements, ID_SOURCE_UE_XNAP_ID),
            target_id: first(elements, ID_TARGET_UE_XNAP_ID),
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

    /// The message to answer with, or `None` if the receiver has to deal with the fault on its
    /// own.
    ///
    /// That is the failure message of the procedure if it has one and enough was understood to
    /// fill it, and an Error Indication otherwise. When there is no answer is the same as in
    /// [NGAP](crate::ngap::DecodeError::answer).
    #[must_use]
    pub fn answer(&self) -> Option<Message> {
        let cause = Some(self.cause()?);
        if !(self.fault).is_answered(self.header, ErrorIndication::PROCEDURE_CODE) {
            return None;
        }
        let code = self.header.map(|header| header.procedure_code);
        // The answer itself says which procedure it is about (§9.2.3.3).
        let diagnostics = (!self.elements.is_empty()).then(|| CriticalityDiagnostics {
            elements: self.elements.clone(),
            ..CriticalityDiagnostics::default()
        });
        Some(match (code, self.source_id) {
            (Some(XnSetupRequest::PROCEDURE_CODE), _) if self.fault.is_understood() => {
                Message::from(XnSetupFailure {
                    cause,
                    time_to_wait: None,
                    diagnostics,
                })
            }
            (Some(HandoverRequest::PROCEDURE_CODE), Some(source_id))
                if self.fault.is_understood() =>
            {
                Message::from(HandoverPreparationFailure {
                    source_id,
                    cause,
                    diagnostics,
                })
            }
            _ => Message::from(ErrorIndication {
                source_id: self.source_id,
                target_id: self.target_id,
                cause,
                diagnostics: (self.header).map(|header| header.diagnostics(self.elements.clone())),
            }),
        })
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fault.describe("XnAP", self.header, &self.elements, f)
    }
}

impl core::error::Error for DecodeError {}
