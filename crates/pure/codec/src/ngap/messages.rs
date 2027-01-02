//! The messages (TS 38.413 §9.2), each as a table of its information elements.
//!
//! The rows are in the order of §9.4.4 and hold the identifier, the criticality
//! and the presence that it gives. Adding an element is adding a row.
//!
//! Then add it to `samples.rs` and `any.rs` of the tests, which every check uses.

use alloc::vec::Vec;

use rusty_core_types::{Guami, STmsi, Snssai};

use super::{
    AmfUeNgapId, BearerStatus, Cause, ConnectionIds, Criticality, CriticalityDiagnostics,
    DecodeError, EncodeError, Fault, GlobalGnbId, HandoverTarget, HandoverType, InactiveAssistance,
    InactiveReports, KGnb, ListedSession, LoadReduction, NasPdu, NodeName, OverloadResponse,
    PagingAreas, PagingDrx, PagingIdentity, PlmnSupport, RanUeNgapId, ResetType,
    RrcEstablishmentCause, RrcState, SecurityContext, ServedGuami, SessionItem, SessionToModify,
    SessionToSetUp, SessionToTakeOver, SupportedTa, TimeToWait, Transfer, TriggeringMessage,
    UeNgapIds, UeSecurityCapabilities, UserLocation,
    elements::Requested,
    error::{Flaw, Header},
    ies::{self, Presence, Sending},
    table::messages,
};
use crate::session::{Ambr, SliceRates};

/// A message that was decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    /// The message.
    pub message: Message,
    /// Elements that were ignored although the sender asked to be told about
    /// that. The receiver reports them in its answer, or in an
    /// [`ErrorIndication`] if there is none (TS 38.413 §10.3.4.2).
    pub ignored: Option<CriticalityDiagnostics>,
}

messages! {
    /// A gNB introduces itself to the AMF (TS 38.413 §9.2.6.1).
    NgSetupRequest = 21 Initiating Reject {
        /// The gNB.
        27 Reject Required gnb: GlobalGnbId,
        /// Its name.
        82 Ignore Optional name: NodeName,
        /// The tracking areas it serves, 1 to 256.
        102 Reject Required tracking_areas: Vec<SupportedTa>,
        /// How often its phones listen for paging, unless agreed otherwise.
        21 Ignore Expected default_paging_drx: PagingDrx,
    }

    /// The AMF accepts a gNB (TS 38.413 §9.2.6.2).
    NgSetupResponse = 21 SuccessfulOutcome Reject {
        /// Name of the AMF.
        1 Reject Required name: NodeName,
        /// The identities it serves, 1 to 256.
        96 Reject Required served_guamis: Vec<ServedGuami>,
        /// Its weight among the AMFs of its set.
        86 Ignore Expected relative_capacity: u8,
        /// The networks and slices it serves, 1 to 12 networks.
        80 Reject Required plmns: Vec<PlmnSupport>,
        /// What it did not understand in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The AMF refuses a gNB (TS 38.413 §9.2.6.3).
    NgSetupFailure = 21 UnsuccessfulOutcome Reject {
        /// Why.
        15 Ignore Expected cause: Cause,
        /// How long the gNB waits before it tries again.
        107 Ignore Optional time_to_wait: TimeToWait,
        /// What the AMF did not understand in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The first message of a phone, from the gNB to the AMF (TS 38.413 §9.2.5.1).
    InitialUeMessage = 15 Initiating Ignore {
        /// The number that the gNB gives the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// What the phone said.
        38 Reject Required nas: NasPdu,
        /// Where the phone is.
        121 Reject Required location: UserLocation,
        /// Why it connected.
        90 Ignore Expected establishment_cause: RrcEstablishmentCause,
        /// Its temporary identity, if it gave one to the gNB.
        26 Reject Optional s_tmsi: STmsi,
        /// Whether the gNB asks for a context with keys for the phone.
        112 Ignore Flag context_requested: Requested,
        /// The slices the phone may use, 1 to 8.
        0 Reject Optional allowed_slices: Vec<Snssai>,
    }

    /// A NAS message for a phone (TS 38.413 §9.2.5.2).
    DownlinkNasTransport = 4 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// The message.
        38 Reject Required nas: NasPdu,
        /// The slices the phone may use, 1 to 8.
        0 Reject Optional allowed_slices: Vec<Snssai>,
    }

    /// A NAS message from a phone that the AMF knows (TS 38.413 §9.2.5.3).
    UplinkNasTransport = 46 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// The message.
        38 Reject Required nas: NasPdu,
        /// Where the phone is.
        121 Ignore Expected location: UserLocation,
    }

    /// The gNB could not give a NAS message of the AMF to the phone (TS 38.413 §9.2.5.4).
    NasNonDeliveryIndication = 19 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// The message.
        38 Ignore Expected nas: NasPdu,
        /// Why.
        15 Ignore Expected cause: Cause,
    }

    /// The AMF gives the gNB what it needs to serve a phone, above all the key
    /// (TS 38.413 §9.2.2.1).
    InitialContextSetupRequest = 14 Initiating Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// What the gNB needs to let the phone rest.
        18 Ignore Optional assistance: InactiveAssistance,
        /// The identity of the AMF.
        28 Reject Required guami: Guami,
        /// The slices the phone may use, 1 to 8.
        0 Reject Required allowed_slices: Vec<Snssai>,
        /// The algorithms the phone supports.
        119 Reject Required security_capabilities: UeSecurityCapabilities,
        /// The key for the radio.
        94 Reject Required key: KGnb,
        /// A NAS message for the phone, such as a Registration Accept.
        38 Ignore Optional nas: NasPdu,
        /// Whether the gNB says when the phone starts and stops to rest.
        91 Ignore Optional reports: InactiveReports,
        /// The most that it may use in some slices.
        335 Ignore Optional slice_rates: SliceRates,
    }

    /// The gNB is ready to serve the phone (TS 38.413 §9.2.2.2).
    InitialContextSetupResponse = 14 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// What the gNB did not understand in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The gNB cannot serve the phone (TS 38.413 §9.2.2.3).
    InitialContextSetupFailure = 14 UnsuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// Why.
        15 Ignore Expected cause: Cause,
        /// What the gNB did not understand in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The AMF changes what the gNB has for a phone (TS 38.413 §9.2.2.7).
    UeContextModificationRequest = 40 Initiating Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// The most that all sessions of the phone may use together, for flows
        /// without a guaranteed rate.
        110 Ignore Optional ue_ambr: Ambr,
        /// What the gNB needs to let the phone rest.
        18 Ignore Optional assistance: InactiveAssistance,
        /// Whether the gNB says when the phone starts and stops to rest.
        91 Ignore Optional reports: InactiveReports,
    }

    /// The gNB has changed it (TS 38.413 §9.2.2.8).
    UeContextModificationResponse = 40 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// Whether the phone rests, if the AMF wants to know.
        92 Ignore Optional state: RrcState,
        /// Where the phone is.
        121 Ignore Optional location: UserLocation,
        /// What the gNB did not understand in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The gNB has not changed it (TS 38.413 §9.2.2.9).
    UeContextModificationFailure = 40 UnsuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// Why.
        15 Ignore Expected cause: Cause,
        /// What the gNB did not understand in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// A phone starts or stops to rest (TS 38.413 §9.2.2.10).
    RrcInactiveTransitionReport = 37 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// Whether it rests now.
        92 Ignore Expected state: RrcState,
        /// Where the phone is.
        121 Ignore Expected location: UserLocation,
    }

    /// The gNB lost a phone, or wants to let it go (TS 38.413 §9.2.2.4). The AMF
    /// answers with a [`UeContextReleaseCommand`].
    UeContextReleaseRequest = 42 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// The data sessions of the phone that are set up in the gNB, 1 to 256.
        133 Reject Optional sessions: Vec<ListedSession>,
        /// Why.
        15 Ignore Expected cause: Cause,
    }

    /// The AMF lets a phone go, for example after it refused the registration
    /// (TS 38.413 §9.2.2.5).
    UeContextReleaseCommand = 41 Initiating Reject {
        /// The phone.
        114 Reject Required ue_ids: UeNgapIds,
        /// Why.
        15 Ignore Expected cause: Cause,
    }

    /// The gNB let the phone go (TS 38.413 §9.2.2.6).
    UeContextReleaseComplete = 41 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// Where the phone was.
        121 Ignore Optional location: UserLocation,
        /// The data sessions of the phone that were set up in the gNB, 1 to 256.
        60 Reject Optional sessions: Vec<ListedSession>,
        /// What the gNB did not understand in the command.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The AMF asks the gNB for the radio part of data sessions
    /// (TS 38.413 §9.2.1.1). There is no failure message: the answer says for each
    /// session how it went.
    PduSessionResourceSetupRequest = 29 Initiating Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// A NAS message for the phone that is not about one of the sessions.
        38 Reject Optional nas: NasPdu,
        /// The sessions, 1 to 256.
        74 Reject Required sessions: Vec<SessionToSetUp>,
        /// The most that all sessions of the phone may use together, for flows
        /// without a guaranteed rate.
        110 Ignore Optional ue_ambr: Ambr,
    }

    /// The gNB says which sessions it set up (TS 38.413 §9.2.1.2).
    PduSessionResourceSetupResponse = 29 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// The sessions that are set up, 1 to 256, each with a
        /// [`SetupResponseTransfer`](super::SetupResponseTransfer).
        75 Ignore Optional set_up: Vec<SessionItem>,
        /// The sessions that failed, 1 to 256, each with a
        /// [`SetupFailureTransfer`](super::SetupFailureTransfer).
        58 Ignore Optional failed: Vec<SessionItem>,
        /// What the gNB did not understand in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The AMF asks the gNB to change sessions (TS 38.413 §9.2.1.5). The answer says for
    /// each session how it went.
    PduSessionResourceModifyRequest = 26 Initiating Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// The sessions, 1 to 256.
        64 Reject Required sessions: Vec<SessionToModify>,
    }

    /// The gNB says which sessions it changed (TS 38.413 §9.2.1.6).
    PduSessionResourceModifyResponse = 26 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// The sessions that changed at least in part, 1 to 256, each with a
        /// [`ModifyResponseTransfer`](super::ModifyResponseTransfer).
        65 Ignore Optional modified: Vec<SessionItem>,
        /// The sessions that stay as they were, 1 to 256, each with a
        /// [`SetupFailureTransfer`](super::SetupFailureTransfer), which has the same fields as
        /// the part that belongs here.
        54 Ignore Optional failed: Vec<SessionItem>,
        /// Where the phone is.
        121 Ignore Optional location: UserLocation,
        /// What the gNB did not understand in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The gNB asks the core to change sessions, for example to send their packets to another gNB
    /// that serves the phone too (TS 38.413 §9.2.1.8).
    PduSessionResourceModifyIndication = 27 Initiating Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// The sessions, 1 to 256, each with a
        /// [`ModifyIndicationTransfer`](super::ModifyIndicationTransfer).
        63 Reject Required sessions: Vec<SessionItem>,
        /// Where the phone is.
        121 Ignore Optional location: UserLocation,
    }

    /// The core says how that went for each session (TS 38.413 §9.2.1.9).
    PduSessionResourceModifyConfirm = 27 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// The sessions that changed at least in part, 1 to 256, each with a
        /// [`ModifyConfirmTransfer`](super::ModifyConfirmTransfer).
        62 Ignore Optional modified: Vec<SessionItem>,
        /// The sessions that stay as they are, 1 to 256, each with a
        /// [`PathNotSwitchedTransfer`](super::PathNotSwitchedTransfer), which has the same field as
        /// the type in §9.3.4.22.
        131 Ignore Optional failed: Vec<SessionItem>,
        /// What the AMF did not understand in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The AMF asks the gNB to let sessions go (TS 38.413 §9.2.1.3).
    PduSessionResourceReleaseCommand = 28 Initiating Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// A NAS message for the phone, such as the one that releases the session.
        38 Ignore Optional nas: NasPdu,
        /// The sessions, 1 to 256, each with a
        /// [`ReleaseCommandTransfer`](super::ReleaseCommandTransfer).
        79 Reject Required sessions: Vec<SessionItem>,
    }

    /// The gNB let sessions go (TS 38.413 §9.2.1.4).
    PduSessionResourceReleaseResponse = 28 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// The sessions, 1 to 256, each with a
        /// [`ReleaseResponseTransfer`](super::ReleaseResponseTransfer).
        70 Ignore Expected released: Vec<SessionItem>,
        /// Where the phone is.
        121 Ignore Optional location: UserLocation,
        /// What the gNB did not understand in the command.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The gNB let sessions or flows go by itself, or cannot serve flows as promised (TS 38.413
    /// §9.2.1.7).
    PduSessionResourceNotify = 30 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// The sessions that go on without some flows or promises, 1 to 256, each with a
        /// [`NotifyTransfer`](super::NotifyTransfer).
        66 Reject Optional notified: Vec<SessionItem>,
        /// The sessions that it let go, 1 to 256, each with a
        /// [`ReleaseCommandTransfer`](super::ReleaseCommandTransfer).
        67 Ignore Optional released: Vec<SessionItem>,
        /// Where the phone is.
        121 Ignore Optional location: UserLocation,
    }

    /// One side lost what it knew about some or all phones, and the other has to forget
    /// their connections too (TS 38.413 §9.2.6.11).
    NgReset = 20 Initiating Reject {
        /// Why.
        15 Ignore Expected cause: Cause,
        /// Which connections.
        88 Reject Required reset: ResetType,
    }

    /// The connections are forgotten, and their numbers are free (TS 38.413 §9.2.6.12).
    NgResetAcknowledge = 20 SuccessfulOutcome Reject {
        /// The connections that the reset named, in the same order, as many as fit (see
        /// [`ResetType::Connections`]). Those that
        /// were unknown are there too. `None` if the reset was about all.
        111 Ignore Optional connections: Vec<ConnectionIds>,
        /// What was not understood in the reset.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The AMF looks for a phone that has no connection (TS 38.413 §9.2.4.1).
    Paging = 24 Initiating Ignore {
        /// Whom it looks for.
        115 Ignore Required identity: PagingIdentity,
        /// How often the phone listens, if that is not what the gNB does by default.
        50 Ignore Optional drx: PagingDrx,
        /// Where it can be.
        103 Ignore Required tracking_areas: PagingAreas,
    }

    /// A phone has to move to a cell of another gNB (TS 38.413 §9.2.3.1). The old gNB asks for it.
    HandoverRequired = 12 Initiating Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// Between which systems.
        29 Reject Required handover_type: HandoverType,
        /// Why.
        15 Ignore Expected cause: Cause,
        /// The gNB to which it moves.
        105 Reject Required target: HandoverTarget,
        /// Whether the two gNBs can reach each other.
        22 Ignore Flag has_direct_path: Requested,
        /// The sessions to move, 1 to 256, each with a
        /// [`HandoverRequiredTransfer`](super::HandoverRequiredTransfer).
        61 Reject Required sessions: Vec<SessionItem>,
        /// An encoded [`SourceContainer`](super::SourceContainer) for the new gNB.
        101 Reject Required container: Transfer,
    }

    /// The new gNB is ready, and the old one tells the phone to go (TS 38.413 §9.2.3.2).
    HandoverCommand = 12 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// Between which systems. Only within 5G, there are no parameters for NAS.
        29 Reject Required handover_type: HandoverType,
        /// Sessions that move, 1 to 256, each with a
        /// [`HandoverCommandTransfer`](super::HandoverCommandTransfer).
        59 Ignore Optional moving: Vec<SessionItem>,
        /// Sessions that do not move, 1 to 256, each with a
        /// [`HandoverRefusedTransfer`](super::HandoverRefusedTransfer).
        78 Ignore Optional released: Vec<SessionItem>,
        /// An encoded [`TargetContainer`](super::TargetContainer) of the new gNB.
        106 Reject Required container: Transfer,
        /// What was not understood in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The phone cannot move there (TS 38.413 §9.2.3.3).
    HandoverPreparationFailure = 12 UnsuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// Why.
        15 Ignore Expected cause: Cause,
        /// What was not understood in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The AMF asks the new gNB to take a phone (TS 38.413 §9.2.3.4). It has no number for the
    /// phone yet.
    HandoverRequest = 13 Initiating Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// Between which systems.
        29 Reject Required handover_type: HandoverType,
        /// Why.
        15 Ignore Expected cause: Cause,
        /// The most that all sessions of the phone may use together, for flows
        /// without a guaranteed rate.
        110 Reject Required ue_ambr: Ambr,
        /// What the gNB needs to let the phone rest.
        18 Ignore Optional assistance: InactiveAssistance,
        /// The algorithms the phone supports.
        119 Reject Required security_capabilities: UeSecurityCapabilities,
        /// What the key for the radio is made from.
        93 Reject Required security_context: SecurityContext,
        /// Whether that comes from a new key of the AMF.
        41 Reject Flag has_new_key: Requested,
        /// What the phone needs to know about that key.
        37 Reject Optional nas: NasPdu,
        /// The sessions, 1 to 256.
        73 Reject Required sessions: Vec<SessionToTakeOver>,
        /// The slices the phone may use, 1 to 8.
        0 Reject Required allowed_slices: Vec<Snssai>,
        /// An encoded [`SourceContainer`](super::SourceContainer) of the old gNB.
        101 Reject Required container: Transfer,
        /// Whether the gNB says when the phone starts and stops to rest.
        91 Ignore Optional reports: InactiveReports,
        /// The identity of the AMF.
        28 Reject Required guami: Guami,
        /// The most that it may use in some slices.
        335 Ignore Optional slice_rates: SliceRates,
    }

    /// The new gNB waits for the phone (TS 38.413 §9.2.3.5).
    HandoverRequestAcknowledge = 13 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// The sessions that it takes over, 1 to 256, each with a
        /// [`HandoverAcceptedTransfer`](super::HandoverAcceptedTransfer).
        53 Ignore Expected admitted: Vec<SessionItem>,
        /// Those that it does not, 1 to 256, each with a
        /// [`SetupFailureTransfer`](super::SetupFailureTransfer), which has the same fields as
        /// the type in §9.3.4.19.
        56 Ignore Optional failed: Vec<SessionItem>,
        /// An encoded [`TargetContainer`](super::TargetContainer) for the old gNB.
        106 Reject Required container: Transfer,
        /// What was not understood in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The new gNB cannot take the phone (TS 38.413 §9.2.3.6).
    HandoverFailure = 13 UnsuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// Why.
        15 Ignore Expected cause: Cause,
        /// What was not understood in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// The phone is in the new cell (TS 38.413 §9.2.3.7).
    HandoverNotify = 11 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// Where the phone is.
        121 Ignore Expected location: UserLocation,
    }

    /// The old gNB says how far it got with the packets of the phone (TS 38.413 §9.2.3.13).
    UplinkRanStatusTransfer = 49 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// How far.
        84 Reject Required status: BearerStatus,
    }

    /// The AMF passes that on to the new gNB (TS 38.413 §9.2.3.14).
    DownlinkRanStatusTransfer = 7 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// How far the old gNB got.
        84 Reject Required status: BearerStatus,
    }

    /// The old gNB does not want the phone to move any more (TS 38.413 §9.2.3.11).
    HandoverCancel = 10 Initiating Reject {
        /// The number that the AMF gave the phone.
        10 Reject Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// Why.
        15 Ignore Expected cause: Cause,
    }

    /// The AMF gave up the handover (TS 38.413 §9.2.3.12).
    HandoverCancelAcknowledge = 10 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// What was not understood in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// A phone moved to another gNB, which knows it from the old one (TS 38.413 §9.2.3.8). The new
    /// gNB sends this.
    PathSwitchRequest = 25 Initiating Reject {
        /// The number that the new gNB gave the phone.
        85 Reject Required ran_ue_id: RanUeNgapId,
        /// The number that the AMF gave the phone while it was at the old gNB.
        100 Reject Required amf_ue_id: AmfUeNgapId,
        /// Where the phone is.
        121 Ignore Expected location: UserLocation,
        /// The algorithms that the phone supports, as the old gNB said.
        119 Ignore Expected security_capabilities: UeSecurityCapabilities,
        /// The sessions that the new gNB has, 1 to 256, each with a
        /// [`PathSwitchTransfer`](super::PathSwitchTransfer).
        76 Reject Required sessions: Vec<SessionItem>,
        /// Those that it does not have, 1 to 256, each with a
        /// [`PathNotSwitchedTransfer`](super::PathNotSwitchedTransfer).
        57 Ignore Optional failed: Vec<SessionItem>,
    }

    /// Packets for the phone go to the new gNB from now on (TS 38.413 §9.2.3.9).
    PathSwitchRequestAcknowledge = 25 SuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// The algorithms that the phone supports, if the gNB does not know them right.
        119 Reject Optional security_capabilities: UeSecurityCapabilities,
        /// What the key of the next gNB is made from.
        93 Reject Required security_context: SecurityContext,
        /// Whether that comes from a new key of the AMF.
        41 Reject Flag has_new_key: Requested,
        /// The sessions that were switched, 1 to 256, each with a
        /// [`PathSwitchedTransfer`](super::PathSwitchedTransfer).
        77 Ignore Expected switched: Vec<SessionItem>,
        /// Those that were not, 1 to 256, each with a
        /// [`PathNotSwitchedTransfer`](super::PathNotSwitchedTransfer).
        68 Ignore Optional released: Vec<SessionItem>,
        /// The slices the phone may use, 1 to 8.
        0 Reject Required allowed_slices: Vec<Snssai>,
        /// What the gNB needs to let the phone rest.
        18 Ignore Optional assistance: InactiveAssistance,
        /// Whether the gNB says when the phone starts and stops to rest.
        91 Ignore Optional reports: InactiveReports,
        /// What was not understood in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// No session was switched (TS 38.413 §9.2.3.10).
    PathSwitchRequestFailure = 25 UnsuccessfulOutcome Reject {
        /// The number that the AMF gave the phone.
        10 Ignore Required amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Required ran_ue_id: RanUeNgapId,
        /// The sessions, 1 to 256, each with a
        /// [`PathNotSwitchedTransfer`](super::PathNotSwitchedTransfer).
        69 Ignore Expected released: Vec<SessionItem>,
        /// What was not understood in the request.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
    }

    /// Reports a fault in a message that has no answer of its own
    /// (TS 38.413 §9.2.6.13). A sender sets the cause, the diagnostics or both
    /// (§8.7.5.2).
    ErrorIndication = 9 Initiating Ignore {
        /// The number that the AMF gave the phone.
        10 Ignore Optional amf_ue_id: AmfUeNgapId,
        /// The number that the gNB gave the phone.
        85 Ignore Optional ran_ue_id: RanUeNgapId,
        /// What went wrong.
        15 Ignore Optional cause: Cause,
        /// Details about the faulty message.
        19 Ignore Optional diagnostics: CriticalityDiagnostics,
        /// The temporary identity of the phone.
        26 Ignore Optional s_tmsi: STmsi,
    }

    /// The AMF has too much to do and wants fewer phones (TS 38.413 §9.2.6.14). Lists of slices are not implemented.
    OverloadStart = 22 Initiating Ignore {
        /// Which phones it is about.
        2 Reject Optional response: OverloadResponse,
        /// How many of them are turned away. All if absent.
        9 Ignore Optional reduction: LoadReduction,
    }

    /// The AMF takes all phones again (TS 38.413 §9.2.6.15).
    OverloadStop = 23 Initiating Reject {}
}

impl Message {
    /// Whether the message is about one phone. Those use other SCTP streams than the
    /// rest (TS 38.412 §7).
    #[must_use]
    pub const fn is_ue_associated(&self) -> bool {
        match self {
            Self::NgSetupRequest(_)
            | Self::NgSetupResponse(_)
            | Self::NgSetupFailure(_)
            | Self::NgReset(_)
            | Self::NgResetAcknowledge(_)
            // It has no connection yet (TS 38.413 §8.5.1.1).
            | Self::Paging(_)
            | Self::OverloadStart(_)
            | Self::OverloadStop(_) => false,
            Self::InitialUeMessage(_)
            | Self::DownlinkNasTransport(_)
            | Self::UplinkNasTransport(_)
            | Self::NasNonDeliveryIndication(_)
            | Self::InitialContextSetupRequest(_)
            | Self::InitialContextSetupResponse(_)
            | Self::InitialContextSetupFailure(_)
            | Self::UeContextModificationRequest(_)
            | Self::UeContextModificationResponse(_)
            | Self::UeContextModificationFailure(_)
            | Self::RrcInactiveTransitionReport(_)
            | Self::UeContextReleaseRequest(_)
            | Self::UeContextReleaseCommand(_)
            | Self::UeContextReleaseComplete(_)
            | Self::PduSessionResourceSetupRequest(_)
            | Self::PduSessionResourceSetupResponse(_)
            | Self::PduSessionResourceModifyRequest(_)
            | Self::PduSessionResourceModifyResponse(_)
            | Self::PduSessionResourceModifyIndication(_)
            | Self::PduSessionResourceModifyConfirm(_)
            | Self::PduSessionResourceReleaseCommand(_)
            | Self::PduSessionResourceReleaseResponse(_)
            | Self::PduSessionResourceNotify(_)
            | Self::HandoverRequired(_)
            | Self::HandoverCommand(_)
            | Self::HandoverPreparationFailure(_)
            | Self::HandoverRequest(_)
            | Self::HandoverRequestAcknowledge(_)
            | Self::HandoverFailure(_)
            | Self::HandoverNotify(_)
            | Self::UplinkRanStatusTransfer(_)
            | Self::DownlinkRanStatusTransfer(_)
            | Self::PathSwitchRequest(_)
            | Self::PathSwitchRequestAcknowledge(_)
            | Self::PathSwitchRequestFailure(_)
            | Self::HandoverCancel(_)
            | Self::HandoverCancelAcknowledge(_) => true,
            // It answers in the way of the faulty message, and must name the phone if
            // that was about one (TS 38.413 §8.7.5.1 and §8.7.5.2).
            Self::ErrorIndication(error) => error.amf_ue_id.is_some() || error.ran_ue_id.is_some(),
        }
    }
}
