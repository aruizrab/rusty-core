//! Why something was refused or released (TS 38.423 §9.2.3.2).

use core::fmt;

use oxirush_aper::Writer;
use serde::{Deserialize, Serialize};

use crate::ngap::{
    CauseProtocol, CauseTransport,
    aper::{Aper, Decoder, Read, Unreadable, Write, enumerated},
};

/// The reason for an event (TS 38.423 §9.2.3.2).
///
/// The causes of the transport layer and of the protocol are the same as in NGAP.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Cause {
    /// Radio network layer.
    RadioNetwork(CauseRadioNetwork),
    /// Transport layer.
    Transport(CauseTransport),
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
            Self::Protocol(cause) => write!(f, "protocol cause {cause:?}"),
            Self::Misc(cause) => write!(f, "other cause {cause:?}"),
        }
    }
}

impl Aper for Cause {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(match from.choice(4)? {
            0 => Self::RadioNetwork(Aper::read(from)?),
            1 => Self::Transport(Aper::read(from)?),
            2 => Self::Protocol(Aper::read(from)?),
            3 => Self::Misc(Aper::read(from)?),
            _ => return Err(Unreadable::Malformed),
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let mut choose = |alternative| to.index(alternative, 5, false);
        match self {
            Self::RadioNetwork(cause) => {
                choose(0);
                cause.write(to)
            }
            Self::Transport(cause) => {
                choose(1);
                cause.write(to)
            }
            Self::Protocol(cause) => {
                choose(2);
                cause.write(to)
            }
            Self::Misc(cause) => {
                choose(3);
                cause.write(to)
            }
        }
    }
}

enumerated! {
    /// Causes in the radio network layer.
    #[derive(Serialize, Deserialize)]
    pub CauseRadioNetwork {
        /// Cell not available.
        CellNotAvailable,
        /// Handover desirable for radio reasons.
        HandoverDesirableForRadioReasons,
        /// Handover target not allowed.
        HandoverTargetNotAllowed,
        /// Invalid AMF Set ID.
        InvalidAmfSetId,
        /// No radio resources available in target cell.
        NoRadioResourcesAvailableInTargetCell,
        /// Partial handover.
        PartialHandover,
        /// Reduce load in serving cell.
        ReduceLoadInServingCell,
        /// Resource optimisation handover.
        ResourceOptimisationHandover,
        /// Time critical handover.
        TimeCriticalHandover,
        /// The timer `TXnRELOCoverall` expired.
        TxnRelocOverallExpiry,
        /// The timer `TXnRELOCprep` expired.
        TxnRelocPrepExpiry,
        /// Unknown GUAMI.
        UnknownGuami,
        /// The receiver does not know the number that it is said to have given the phone.
        UnknownLocalUeId,
        /// The number that the sender gave the phone was another one before.
        InconsistentRemoteUeId,
        /// Encryption and or integrity protection algorithms not supported.
        EncryptionAndOrIntegrityProtectionAlgorithmsNotSupported,
        /// Not used.
        NotUsed1,
        /// A session is named twice.
        MultiplePduSessionIdInstances,
        /// Unknown PDU session ID.
        UnknownPduSessionId,
        /// Unknown flow.
        UnknownQosFlowId,
        /// A flow is named twice.
        MultipleQosFlowIdInstances,
        /// Switch off ongoing.
        SwitchOffOngoing,
        /// 5QI not supported.
        NotSupported5qiValue,
        /// The timer `TXnDCoverall` expired.
        TxnDcOverallExpiry,
        /// The timer `TXnDCprep` expired.
        TxnDcPrepExpiry,
        /// Action desirable for radio reasons.
        ActionDesirableForRadioReasons,
        /// Reduce load.
        ReduceLoad,
        /// Resource optimisation.
        ResourceOptimisation,
        /// Time critical action.
        TimeCriticalAction,
        /// Target not allowed.
        TargetNotAllowed,
        /// No radio resources available.
        NoRadioResourcesAvailable,
        /// Invalid combination of flow parameters.
        InvalidQosCombination,
        /// Encryption algorithms not supported.
        EncryptionAlgorithmsNotSupported,
        /// Procedure cancelled.
        ProcedureCancelled,
        /// Radio resource management.
        RrmPurpose,
        /// Improve user bit rate.
        ImproveUserBitRate,
        /// User inactivity.
        UserInactivity,
        /// Radio connection with UE lost.
        RadioConnectionWithUeLost,
        /// Failure in the radio interface procedure.
        FailureInTheRadioInterfaceProcedure,
        /// Bearer option not supported.
        BearerOptionNotSupported,
        /// UP integrity protection not possible.
        UpIntegrityProtectionNotPossible,
        /// UP confidentiality protection not possible.
        UpConfidentialityProtectionNotPossible,
        /// Resources not available for the slice(s).
        ResourcesNotAvailableForTheSlices,
        /// UE max IP data rate reason.
        UeMaxIpDataRateReason,
        /// CP integrity protection failure.
        CpIntegrityProtectionFailure,
        /// UP integrity protection failure.
        UpIntegrityProtectionFailure,
        /// Slice not supported by NG RAN.
        SliceNotSupportedByNgRan,
        /// MN mobility.
        MnMobility,
        /// SN mobility.
        SnMobility,
        /// Count reaches max value.
        CountReachesMaxValue,
        /// The number that the old gNB gave the phone is not known.
        UnknownOldUeId,
        /// PDCP Overload.
        PdcpOverload,
        /// DRB id not available.
        DrbIdNotAvailable,
        /// Unspecified.
        Unspecified,
        ...,
        /// UE context id not known.
        UeContextIdNotKnown,
        /// Non relocation of context.
        NonRelocationOfContext,
        /// CHO-CPC resources to be changed.
        ChoCpcResourcesToBeChanged,
        /// RSN not available for the user plane.
        RsnNotAvailableForTheUp,
        /// NPN access denied.
        NpnAccessDenied,
        /// Report characteristics empty.
        ReportCharacteristicsEmpty,
        /// Existing measurement ID.
        ExistingMeasurementId,
        /// Measurement temporarily not available.
        MeasurementTemporarilyNotAvailable,
        /// Measurement not supported for the object.
        MeasurementNotSupportedForTheObject,
        /// UE power saving.
        UePowerSaving,
        /// Unknown NG RAN node2 Measurement ID.
        UnknownNgRanNode2MeasurementId,
        /// Insufficient UE capabilities.
        InsufficientUeCapabilities,
        /// Normal release.
        NormalRelease,
        /// Value out of allowed range.
        ValueOutOfAllowedRange,
        /// SCG activation deactivation failure.
        ScgActivationDeactivationFailure,
        /// SCG deactivation failure due to data transmission.
        ScgDeactivationFailureDueToDataTransmission,
    }
}

enumerated! {
    /// Causes that fit nowhere else.
    #[derive(Serialize, Deserialize)]
    pub CauseMisc {
        /// Control processing overload.
        ControlProcessingOverload,
        /// Hardware failure.
        HardwareFailure,
        /// Operation and maintenance intervention.
        OmIntervention,
        /// Not enough user plane processing resources.
        NotEnoughUserPlaneProcessingResources,
        /// Unspecified.
        Unspecified,
        ...
    }
}
