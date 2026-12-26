//! The messages (TS 38.423 §9.1), each as a table of its information elements.
//!
//! The rows are in the order of §9.3.4 and hold the identifier, the criticality and the presence
//! that it gives. Adding an element is adding a row.
//!
//! Then add it to `samples.rs` and `any.rs` of the tests, which every check uses.

use alloc::vec::Vec;

use rusty_core_types::Guami;

use super::{
    AdmittedSession, AmfRegion, Cause, DecodeError, History, RefusedSession, Sender, TrackingAreas,
    UeContext, UeXnapId,
};
use crate::ngap::{
    Criticality, CriticalityDiagnostics, EncodeError, Fault, GlobalCell, TimeToWait, Transfer,
    TriggeringMessage,
    error::{Flaw, Header},
    ies::{self, Presence, Sending},
    table::messages,
};

/// A message that was decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    /// The message.
    pub message: Message,
    /// Elements that were ignored although the sender asked to be told about that. The receiver
    /// reports them in its answer, or in an [`ErrorIndication`] if there is none (TS 38.413
    /// §10.3.4.2).
    pub ignored: Option<CriticalityDiagnostics>,
}

messages! {
    /// The old gNB asks the new one to take over a phone (TS 38.423 §9.1.1.1).
    HandoverRequest = 0 Initiating Reject {
        /// The number that the old gNB gave the phone.
        73 Reject Required source_id: UeXnapId,
        /// Why.
        7 Reject Required cause: Cause,
        /// The new cell.
        78 Reject Required target: GlobalCell,
        /// The identity of the AMF.
        15 Reject Required guami: Guami,
        /// The phone.
        83 Reject Required context: UeContext,
        /// Where it was.
        88 Ignore Expected history: History,
    }

    /// The new gNB takes the phone (TS 38.423 §9.1.1.2).
    HandoverRequestAcknowledge = 0 SuccessfulOutcome Reject {
        /// The number that the old gNB gave the phone.
        73 Ignore Required source_id: UeXnapId,
        /// The number that the new gNB gives the phone.
        79 Ignore Required target_id: UeXnapId,
        /// The sessions that it takes over, 1 to 256.
        42 Ignore Expected admitted: Vec<AdmittedSession>,
        /// Those that it does not, 1 to 256.
        43 Ignore Optional not_admitted: Vec<RefusedSession>,
        /// What the old gNB passes on to the phone (`HandoverCommand`, TS 38.331 §11.2.2).
        77 Ignore Expected container: Transfer,
        /// What the new gNB did not understand in the request.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The new gNB does not take the phone (TS 38.423 §9.1.1.3).
    HandoverPreparationFailure = 0 UnsuccessfulOutcome Reject {
        /// The number that the old gNB gave the phone.
        73 Ignore Required source_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
        /// What the new gNB did not understand in the request.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The old gNB gives up a handover that it asked for (TS 38.423 §9.1.1.6).
    HandoverCancel = 2 Initiating Ignore {
        /// The number that the old gNB gave the phone.
        73 Reject Required source_id: UeXnapId,
        /// The number that the new gNB gave the phone, if it answered already.
        79 Ignore Optional target_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
    }

    /// The new gNB serves the phone, and the old one forgets it (TS 38.423 §9.1.1.5).
    UeContextRelease = 6 Initiating Reject {
        /// The number that the old gNB gave the phone.
        73 Reject Required source_id: UeXnapId,
        /// The number that the new gNB gave the phone.
        79 Reject Required target_id: UeXnapId,
    }

    /// A gNB introduces itself to another (TS 38.423 §9.1.3.1).
    ///
    /// The list of its cells is optional, and not implemented. Its criticality is "reject", so a
    /// request that has one is refused with an [`XnSetupFailure`].
    XnSetupRequest = 17 Initiating Reject {
        /// The gNB.
        14 Reject Required gnb: Sender,
        /// The tracking areas that it serves.
        75 Reject Required tracking_areas: TrackingAreas,
        /// The groups of AMFs that it is connected to, 1 to 16.
        4 Reject Required amf_regions: Vec<AmfRegion>,
    }

    /// The other gNB answers (TS 38.423 §9.1.3.2).
    XnSetupResponse = 17 SuccessfulOutcome Reject {
        /// The gNB that answers.
        14 Reject Required gnb: Sender,
        /// The tracking areas that it serves.
        75 Reject Required tracking_areas: TrackingAreas,
        /// What it did not understand in the request.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
        /// The groups of AMFs that it is connected to, 1 to 16.
        4 Reject Optional amf_regions: Vec<AmfRegion>,
    }

    /// The other gNB does not want the connection (TS 38.423 §9.1.3.3).
    XnSetupFailure = 17 UnsuccessfulOutcome Reject {
        /// Why.
        7 Ignore Expected cause: Cause,
        /// How long the gNB waits before it tries again.
        76 Ignore Optional time_to_wait: TimeToWait,
        /// What the other gNB did not understand in the request.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// A message was wrong, and no other answer fits (TS 38.423 §9.1.3.12).
    ErrorIndication = 21 Initiating Ignore {
        /// The number that the old gNB gave the phone that the message was about.
        29 Ignore Optional source_id: UeXnapId,
        /// The number that the new gNB gave it.
        27 Ignore Optional target_id: UeXnapId,
        /// What was wrong. This or the diagnostics have to be there (§8.4.5.2).
        7 Ignore Optional cause: Cause,
        /// Details.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }
}

impl Message {
    /// Whether the message is about one phone. Those use other SCTP streams than the rest
    /// (TS 38.422 §7).
    #[must_use]
    pub const fn is_ue_associated(&self) -> bool {
        match self {
            Self::XnSetupRequest(_) | Self::XnSetupResponse(_) | Self::XnSetupFailure(_) => false,
            Self::HandoverRequest(_)
            | Self::HandoverRequestAcknowledge(_)
            | Self::HandoverPreparationFailure(_)
            | Self::HandoverCancel(_)
            | Self::UeContextRelease(_) => true,
            Self::ErrorIndication(error) => error.source_id.is_some() || error.target_id.is_some(),
        }
    }
}
