//! What can go wrong, and what to answer. TS 38.423 §10 applies the rules of TS 38.413 §10.

use alloc::vec::Vec;
use core::{fmt, ops::RangeInclusive};

use serde::Serialize;

use super::{
    Cause, ErrorIndication, HandoverPreparationFailure, HandoverRequest, Message,
    RetrieveUeContextFailure, RetrieveUeContextRequest, SNodeAdditionRequest, SNodeChangeRefuse,
    SNodeChangeRequired, SNodeModificationRefuse, SNodeModificationRequest,
    SNodeModificationRequestReject, SNodeModificationRequired, UeXnapId, XnSetupFailure,
    XnSetupRequest, XnUAddressIndication,
};
use crate::ngap::{
    CriticalityDiagnostics, Fault, IeDiagnostics,
    error::{Flaw, Header},
    ies::first,
};

/// Identifiers of the numbers of a phone in a handover, `id-sourceNG-RANnodeUEXnAPID` and
/// `id-targetNG-RANnodeUEXnAPID` (TS 38.423 §9.3.7).
const HANDOVER_IDS: [u16; 2] = [73, 79];
/// Those of a phone that rested, `id-oldNG-RANnodeUEXnAPID` and `id-newNG-RANnodeUEXnAPID`.
const RESTED_IDS: [u16; 2] = [29, 27];
/// Those of a phone with two gNBs, `id-S-NG-RANnodeUEXnAPID` and `id-M-NG-RANnodeUEXnAPID`. The
/// second gNB counts as the old one in an Error Indication (§9.1.3.12).
const TWO_GNB_IDS: [u16; 2] = [71, 23];
/// The procedures about a second gNB, from its addition to its change.
const TWO_GNB_PROCEDURES: RangeInclusive<u8> =
    SNodeAdditionRequest::PROCEDURE_CODE..=SNodeChangeRequired::PROCEDURE_CODE;

/// Why a message was not accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DecodeError {
    fault: Fault,
    header: Option<Header>,
    /// The number from the old gNB, or from the second one.
    source_id: Option<UeXnapId>,
    /// The number from the new gNB, or from the first one.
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
        let code = flaw.header.map(|header| header.procedure_code);
        let is_about_two = code.is_some_and(|code| TWO_GNB_PROCEDURES.contains(&code));
        let [source_id, target_id] = match code {
            _ if is_about_two => TWO_GNB_IDS,
            Some(
                RetrieveUeContextRequest::PROCEDURE_CODE | XnUAddressIndication::PROCEDURE_CODE,
            ) => RESTED_IDS,
            _ => HANDOVER_IDS,
        };
        Self {
            source_id: first(elements, source_id),
            target_id: first(elements, target_id),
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
        if let Some(refusal) = self.refusal_of_two(cause, diagnostics.as_ref()) {
            return Some(refusal);
        }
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
            (Some(RetrieveUeContextRequest::PROCEDURE_CODE), _)
                if self.fault.is_understood()
                    && let Some(target_id) = self.target_id =>
            {
                Message::from(RetrieveUeContextFailure {
                    target_id,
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

    /// The message that refuses a change of a phone with two gNBs. A gNB that is asked to become the
    /// second one has to give the phone a number first, so that has none here.
    fn refusal_of_two(
        &self,
        cause: Option<Cause>,
        diagnostics: Option<&CriticalityDiagnostics>,
    ) -> Option<Message> {
        let code = self
            .header
            .filter(|_| self.fault.is_understood())?
            .procedure_code;
        let (first_id, second_id) = (self.target_id?, self.source_id?);
        let diagnostics = diagnostics.cloned();
        Some(match code {
            SNodeModificationRequest::PROCEDURE_CODE => SNodeModificationRequestReject {
                first_id,
                second_id,
                cause,
                diagnostics,
            }
            .into(),
            SNodeModificationRequired::PROCEDURE_CODE => SNodeModificationRefuse {
                first_id,
                second_id,
                cause,
                diagnostics,
            }
            .into(),
            SNodeChangeRequired::PROCEDURE_CODE => SNodeChangeRefuse {
                first_id,
                second_id,
                cause,
                diagnostics,
            }
            .into(),
            _ => return None,
        })
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fault.describe("XnAP", self.header, &self.elements, f)
    }
}

impl core::error::Error for DecodeError {}
