//! Why something was refused or released (TS 38.413 §9.3.1.2).

use core::fmt;

use oxirush_aper::Writer;
use serde::{Deserialize, Serialize};

use super::aper::{Aper, Decoder, Read, Unreadable, Write, enumerated};

/// The reason for an event (TS 38.413 §9.3.1.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Cause {
    /// Radio network layer.
    RadioNetwork(CauseRadioNetwork),
    /// Transport layer.
    Transport(CauseTransport),
    /// Non-access stratum.
    Nas(CauseNas),
    /// Protocol.
    Protocol(CauseProtocol),
    /// Everything else.
    Misc(CauseMisc),
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RadioNetwork(cause) => write!(f, "radio cause {cause:?}"),
            Self::Transport(cause) => write!(f, "transport cause {cause:?}"),
            Self::Nas(cause) => write!(f, "NAS cause {cause:?}"),
            Self::Protocol(cause) => write!(f, "protocol cause {cause:?}"),
            Self::Misc(cause) => write!(f, "other cause {cause:?}"),
        }
    }
}

impl Aper for Cause {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(match from.choice(5)? {
            0 => Self::RadioNetwork(Aper::read(from)?),
            1 => Self::Transport(Aper::read(from)?),
            2 => Self::Nas(Aper::read(from)?),
            3 => Self::Protocol(Aper::read(from)?),
            4 => Self::Misc(Aper::read(from)?),
            _ => return Err(Unreadable::Malformed),
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let mut choose = |alternative| to.index(alternative, 6, false);
        match self {
            Self::RadioNetwork(cause) => {
                choose(0);
                cause.write(to)
            }
            Self::Transport(cause) => {
                choose(1);
                cause.write(to)
            }
            Self::Nas(cause) => {
                choose(2);
                cause.write(to)
            }
            Self::Protocol(cause) => {
                choose(3);
                cause.write(to)
            }
            Self::Misc(cause) => {
                choose(4);
                cause.write(to)
            }
        }
    }
}

enumerated! {
    /// Causes in the radio network layer.
    #[derive(Serialize, Deserialize)]
    pub CauseRadioNetwork {
        /// Unspecified.
        Unspecified,
        /// The timer `TXnRELOCoverall` expired.
        TxnRelocOverallExpiry,
        /// Successful handover.
        SuccessfulHandover,
        /// Release due to NG-RAN generated reason.
        ReleaseDueToNgranGeneratedReason,
        /// Release due to 5GC generated reason.
        ReleaseDueTo5gcGeneratedReason,
        /// Handover cancelled.
        HandoverCancelled,
        /// Partial handover.
        PartialHandover,
        /// Handover failure in target 5GC NG-RAN node or target system.
        HoFailureInTarget5gcNgranNodeOrTargetSystem,
        /// Handover target not allowed.
        HoTargetNotAllowed,
        /// The timer `TNGRELOCoverall` expired.
        TngRelocOverallExpiry,
        /// The timer `TNGRELOCprep` expired.
        TngRelocPrepExpiry,
        /// Cell not available.
        CellNotAvailable,
        /// Unknown target identifier.
        UnknownTargetId,
        /// No radio resources available in target cell.
        NoRadioResourcesAvailableInTargetCell,
        /// Unknown local UE NGAP identifier.
        UnknownLocalUeNgapId,
        /// Inconsistent remote UE NGAP identifier.
        InconsistentRemoteUeNgapId,
        /// Handover desirable for radio reason.
        HandoverDesirableForRadioReason,
        /// Time critical handover.
        TimeCriticalHandover,
        /// Resource optimisation handover.
        ResourceOptimisationHandover,
        /// Reduce load in serving cell.
        ReduceLoadInServingCell,
        /// User inactivity.
        UserInactivity,
        /// Radio connection with UE lost.
        RadioConnectionWithUeLost,
        /// Radio resources not available.
        RadioResourcesNotAvailable,
        /// Invalid quality of service combination.
        InvalidQosCombination,
        /// Failure in radio interface procedure.
        FailureInRadioInterfaceProcedure,
        /// Interaction with other procedure.
        InteractionWithOtherProcedure,
        /// Unknown PDU session identifier.
        UnknownPduSessionId,
        /// Unknown quality of service flow identifier.
        UnknownQosFlowId,
        /// Multiple PDU session identifier instances.
        MultiplePduSessionIdInstances,
        /// Multiple quality of service flow identifier instances.
        MultipleQosFlowIdInstances,
        /// Encryption and or integrity protection algorithms not supported.
        EncryptionAndOrIntegrityProtectionAlgorithmsNotSupported,
        /// NG intra system handover triggered.
        NgIntraSystemHandoverTriggered,
        /// NG inter system handover triggered.
        NgInterSystemHandoverTriggered,
        /// Xn handover triggered.
        XnHandoverTriggered,
        /// Not supported 5QI value.
        NotSupported5qiValue,
        /// UE context transfer.
        UeContextTransfer,
        /// IMS voice EPS fallback or RAT fallback triggered.
        ImsVoiceEpsFallbackOrRatFallbackTriggered,
        /// User plane integrity protection not possible.
        UpIntegrityProtectionNotPossible,
        /// User plane confidentiality protection not possible.
        UpConfidentialityProtectionNotPossible,
        /// Slice not supported.
        SliceNotSupported,
        /// UE in RRC inactive state not reachable.
        UeInRrcInactiveStateNotReachable,
        /// Redirection.
        Redirection,
        /// Resources not available for the slice.
        ResourcesNotAvailableForTheSlice,
        /// UE max integrity protected data rate reason.
        UeMaxIntegrityProtectedDataRateReason,
        /// Release due to core network detected mobility.
        ReleaseDueToCnDetectedMobility,
        ...,
        /// N26 interface not available.
        N26InterfaceNotAvailable,
        /// Release due to pre emption.
        ReleaseDueToPreEmption,
        /// Multiple location reporting reference identifier instances.
        MultipleLocationReportingReferenceIdInstances,
        /// RSN not available for the user plane.
        RsnNotAvailableForTheUp,
        /// NPN access denied.
        NpnAccessDenied,
        /// CAG only access denied.
        CagOnlyAccessDenied,
        /// Insufficient UE capabilities.
        InsufficientUeCapabilities,
        /// `RedCap` UE not supported.
        RedcapUeNotSupported,
        /// Unknown MBS session identifier.
        UnknownMbsSessionId,
        /// Indicated MBS session area information not served by the gNB.
        IndicatedMbsSessionAreaInformationNotServedByTheGnb,
        /// Inconsistent slice info for the session.
        InconsistentSliceInfoForTheSession,
        /// Misaligned association for multicast unicast.
        MisalignedAssociationForMulticastUnicast
    }
}

enumerated! {
    /// Causes in the transport layer.
    #[derive(Serialize, Deserialize)]
    pub CauseTransport {
        /// Transport resource unavailable.
        TransportResourceUnavailable,
        /// Unspecified.
        Unspecified,
        ...
    }
}

enumerated! {
    /// Causes in the NAS layer.
    #[derive(Serialize, Deserialize)]
    pub CauseNas {
        /// Normal release.
        NormalRelease,
        /// Authentication failure.
        AuthenticationFailure,
        /// Deregister.
        Deregister,
        /// Unspecified.
        Unspecified,
        ...,
        /// UE not in PLMN serving area.
        UeNotInPlmnServingArea
    }
}

enumerated! {
    /// Causes in the protocol itself.
    #[derive(Serialize, Deserialize)]
    pub CauseProtocol {
        /// Transfer syntax error.
        TransferSyntaxError,
        /// Abstract syntax error reject.
        AbstractSyntaxErrorReject,
        /// Abstract syntax error ignore and notify.
        AbstractSyntaxErrorIgnoreAndNotify,
        /// Message not compatible with receiver state.
        MessageNotCompatibleWithReceiverState,
        /// Semantic error.
        SemanticError,
        /// Abstract syntax error falsely constructed message.
        AbstractSyntaxErrorFalselyConstructedMessage,
        /// Unspecified.
        Unspecified,
        ...
    }
}

enumerated! {
    /// Causes that fit nowhere else.
    #[derive(Serialize, Deserialize)]
    pub CauseMisc {
        /// Control processing overload.
        ControlProcessingOverload,
        /// Not enough user plane processing resources.
        NotEnoughUserPlaneProcessingResources,
        /// Hardware failure.
        HardwareFailure,
        /// Operation and maintenance intervention.
        OmIntervention,
        /// Unknown PLMN or SNPN.
        UnknownPlmnOrSnpn,
        /// Unspecified.
        Unspecified,
        ...
    }
}
