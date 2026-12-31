//! The messages (TS 38.423 §9.1), each as a table of its information elements.
//!
//! The rows are in the order of §9.3.4 and hold the identifier, the criticality and the presence
//! that it gives. Adding an element is adding a row.
//!
//! Then add it to `samples.rs` and `any.rs` of the tests, which every check uses.

use alloc::vec::Vec;

use rusty_core_types::Guami;

use super::{
    Activity, AddedSession, AddressForSession, AdmittedSession, AfterChange, AfterModification,
    AfterRelease, Algorithms, AmfRegion, AnyCell, Bearers, CalledArea, CalledPhone, Cause, Changed,
    DecodeError, History, NotAdded, NotChanged, Outcome, PhoneChange, RefusedSession,
    ReleasedSessions, RestedContext, RestedPhone, ResumeCode, Sender, SessionToAdd, TrackingAreas,
    UeContext, UeXnapId,
};
use crate::ngap::{
    Criticality, CriticalityDiagnostics, EncodeError, Fault, GlobalCell, IdentityIndex, KGnb,
    PagingDrx, TimeToWait, Transfer, TriggeringMessage,
    error::{Flaw, Header},
    ies::{self, Presence, Sending},
    table::messages,
};
use crate::session::Ambr;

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

    /// A phone that rested wants to come back at another gNB, which asks its last one for what that knows of it
    /// (TS 38.423 §9.1.1.8).
    RetrieveUeContextRequest = 3 Initiating Reject {
        /// The number that the new gNB gives the phone.
        27 Reject Required target_id: UeXnapId,
        /// The phone.
        82 Reject Required phone: RestedPhone,
        /// What proves that it is the phone.
        21 Reject Required code: ResumeCode,
        /// The new cell.
        26 Reject Required cell: AnyCell,
    }

    /// The old gNB says it (TS 38.423 §9.1.1.9).
    RetrieveUeContextResponse = 3 SuccessfulOutcome Reject {
        /// The number that the new gNB gave the phone.
        27 Ignore Required target_id: UeXnapId,
        /// The number that the old gNB gives the phone.
        29 Ignore Required source_id: UeXnapId,
        /// The identity of the AMF.
        15 Reject Required guami: Guami,
        /// The phone.
        84 Reject Required context: RestedContext,
        /// What the old gNB did not understand in the request.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The old gNB does not know the phone, or does not say it (TS 38.423 §9.1.1.10).
    RetrieveUeContextFailure = 3 UnsuccessfulOutcome Reject {
        /// The number that the new gNB gave the phone.
        27 Ignore Required target_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
        /// What the old gNB did not understand in the request.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The last gNB of a phone that rests has another one call it (TS 38.423 §9.1.1.7).
    RanPaging = 4 Initiating Reject {
        /// Tells when the phone listens.
        89 Reject Required index: IdentityIndex,
        /// The phone.
        90 Ignore Expected phone: CalledPhone,
        /// How often the phone listens.
        31 Ignore Expected drx: PagingDrx,
        /// Where it rests.
        52 Reject Required area: CalledArea,
    }

    /// The new gNB says where it wants the packets that still wait at the old one, or the first gNB of a
    /// phone where it wants those that its second one still gets (TS 38.423 §9.1.1.11).
    XnUAddressIndication = 5 Initiating Reject {
        /// The number that the new or first gNB gave the phone.
        27 Ignore Required target_id: UeXnapId,
        /// The number that the old or second gNB gave the phone.
        29 Ignore Required source_id: UeXnapId,
        /// The sessions, 1 to 256.
        11 Reject Required sessions: Vec<AddressForSession>,
    }

    /// The new gNB serves the phone, and the old one forgets it (TS 38.423 §9.1.1.5).
    UeContextRelease = 6 Initiating Reject {
        /// The number that the old gNB gave the phone.
        73 Reject Required source_id: UeXnapId,
        /// The number that the new gNB gave the phone.
        79 Reject Required target_id: UeXnapId,
    }

    /// The first gNB asks another to serve a phone too (TS 38.423 §9.1.2.1).
    SNodeAdditionRequest = 7 Initiating Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The algorithms that the phone supports.
        91 Reject Required algorithms: Algorithms,
        /// The key for the second gNB, `K_SN` (TS 33.501 §6.10.3.2).
        69 Reject Required key: KGnb,
        /// The most that all sessions there may use together.
        70 Reject Required ambr: Ambr,
        /// The sessions, 1 to 256.
        47 Reject Required sessions: Vec<SessionToAdd>,
        /// What the first gNB says about the radio (`CG-ConfigInfo`, TS 38.331 §11.2.2).
        24 Reject Required container: Transfer,
        /// The numbers that the second gNB may give its bearers. It gets them with every session that
        /// has bearers there, which is any that we have.
        95 Reject Required bearers: Bearers,
    }

    /// The other gNB serves the phone too (TS 38.423 §9.1.2.2).
    SNodeAdditionRequestAcknowledge = 7 SuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Reject Required second_id: UeXnapId,
        /// The sessions that it takes, 1 to 256.
        34 Ignore Expected added: Vec<AddedSession>,
        /// Those that it does not.
        37 Ignore Optional not_added: NotAdded,
        /// What the first gNB passes on to the phone (`CG-Config`, TS 38.331 §11.2.2).
        72 Reject Required container: Transfer,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The other gNB does not serve the phone (TS 38.423 §9.1.2.3).
    ///
    /// It gives the phone a number all the same.
    SNodeAdditionRequestReject = 7 UnsuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Reject Required second_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The first gNB says whether the phone did what the second one wanted (TS 38.423 §9.1.2.4).
    SNodeReconfigurationComplete = 8 Initiating Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Reject Required second_id: UeXnapId,
        /// Whether it did.
        60 Ignore Expected outcome: Outcome,
    }

    /// The first gNB changes what the second one does (TS 38.423 §9.1.2.5).
    SNodeModificationRequest = 9 Initiating Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Reject Required second_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
        /// The changes.
        85 Reject Optional change: PhoneChange,
    }

    /// The second gNB has done so (TS 38.423 §9.1.2.6).
    SNodeModificationRequestAcknowledge = 9 SuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Ignore Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Ignore Required second_id: UeXnapId,
        /// What it did.
        36 Ignore Optional changed: Changed,
        /// The sessions with which it could not.
        38 Ignore Optional not_changed: NotChanged,
        /// What the first gNB passes on to the phone, if anything.
        72 Ignore Optional container: Transfer,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The second gNB changes nothing (TS 38.423 §9.1.2.7).
    SNodeModificationRequestReject = 9 UnsuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Ignore Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Ignore Required second_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The second gNB wants to give sessions back (TS 38.423 §9.1.2.8).
    ///
    /// It could also change some, which is not implemented.
    SNodeModificationRequired = 10 Initiating Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Reject Required second_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
        /// The sessions.
        51 Ignore Optional released: ReleasedSessions,
    }

    /// The first gNB takes them back (TS 38.423 §9.1.2.9).
    SNodeModificationConfirm = 10 SuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Ignore Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Ignore Required second_id: UeXnapId,
        /// Where the packets go that the second gNB still gets.
        40 Ignore Optional released: AfterModification,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The first gNB does not (TS 38.423 §9.1.2.10).
    SNodeModificationRefuse = 10 UnsuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Ignore Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Ignore Required second_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The first gNB no longer needs the second one (TS 38.423 §9.1.2.14).
    SNodeReleaseRequest = 11 Initiating Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone, if the first one knows it.
        71 Reject Optional second_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
    }

    /// The second gNB stops (TS 38.423 §9.1.2.15).
    ///
    /// It could also refuse, which is not implemented.
    SNodeReleaseRequestAcknowledge = 11 SuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone, if the first one knows it.
        71 Reject Optional second_id: UeXnapId,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The second gNB can no longer serve the phone (TS 38.423 §9.1.2.17).
    SNodeReleaseRequired = 12 Initiating Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Reject Required second_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
    }

    /// The first gNB does without it from now on (TS 38.423 §9.1.2.18).
    SNodeReleaseConfirm = 12 SuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Ignore Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Ignore Required second_id: UeXnapId,
        /// Where the packets go that the second gNB still gets.
        39 Ignore Optional released: AfterRelease,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The second gNB wants a third one to take its place (TS 38.423 §9.1.2.11).
    SNodeChangeRequired = 14 Initiating Reject {
        /// The number that the first gNB gave the phone.
        23 Reject Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Reject Required second_id: UeXnapId,
        /// The third one.
        80 Reject Required target: Sender,
        /// Why.
        7 Ignore Expected cause: Cause,
        /// What the second gNB says about the radio (`CG-Config`, TS 38.331 §11.2.2).
        72 Reject Required container: Transfer,
    }

    /// The third gNB takes its place (TS 38.423 §9.1.2.12).
    SNodeChangeConfirm = 14 SuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Ignore Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Ignore Required second_id: UeXnapId,
        /// Where the packets go that the second gNB still gets.
        45 Ignore Optional moved: AfterChange,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The third gNB does not (TS 38.423 §9.1.2.13).
    SNodeChangeRefuse = 14 UnsuccessfulOutcome Reject {
        /// The number that the first gNB gave the phone.
        23 Ignore Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Ignore Required second_id: UeXnapId,
        /// Why.
        7 Ignore Expected cause: Cause,
        /// What the other gNB did not understand.
        10 Ignore Optional diagnostics: CriticalityDiagnostics,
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

    /// The second gNB says whether the phone sends and gets packets there (TS 38.423 §9.1.2.22).
    ///
    /// It can also say so for each session and flow, and that a page was in vain. Neither is
    /// implemented, and both are ignored.
    ActivityNotification = 24 Initiating Ignore {
        /// The number that the first gNB gave the phone.
        23 Ignore Required first_id: UeXnapId,
        /// The number that the second gNB gave the phone.
        71 Ignore Required second_id: UeXnapId,
        /// What the phone does there.
        92 Ignore Optional activity: Activity,
    }
}

impl Message {
    /// Whether the message is about one phone. Those use other SCTP streams than the rest
    /// (TS 38.422 §7).
    #[must_use]
    pub const fn is_ue_associated(&self) -> bool {
        match self {
            Self::XnSetupRequest(_)
            | Self::XnSetupResponse(_)
            | Self::XnSetupFailure(_)
            | Self::RanPaging(_) => false,
            Self::HandoverRequest(_)
            | Self::HandoverRequestAcknowledge(_)
            | Self::HandoverPreparationFailure(_)
            | Self::HandoverCancel(_)
            | Self::RetrieveUeContextRequest(_)
            | Self::RetrieveUeContextResponse(_)
            | Self::RetrieveUeContextFailure(_)
            | Self::XnUAddressIndication(_)
            | Self::UeContextRelease(_)
            | Self::SNodeAdditionRequest(_)
            | Self::SNodeAdditionRequestAcknowledge(_)
            | Self::SNodeAdditionRequestReject(_)
            | Self::SNodeReconfigurationComplete(_)
            | Self::SNodeModificationRequest(_)
            | Self::SNodeModificationRequestAcknowledge(_)
            | Self::SNodeModificationRequestReject(_)
            | Self::SNodeModificationRequired(_)
            | Self::SNodeModificationConfirm(_)
            | Self::SNodeModificationRefuse(_)
            | Self::SNodeReleaseRequest(_)
            | Self::SNodeReleaseRequestAcknowledge(_)
            | Self::SNodeReleaseRequired(_)
            | Self::SNodeReleaseConfirm(_)
            | Self::SNodeChangeRequired(_)
            | Self::SNodeChangeConfirm(_)
            | Self::SNodeChangeRefuse(_)
            | Self::ActivityNotification(_) => true,
            Self::ErrorIndication(error) => error.source_id.is_some() || error.target_id.is_some(),
        }
    }
}
