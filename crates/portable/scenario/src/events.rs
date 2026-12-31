//! What a step can wait for: rows of the event tables, as far as this version can write them.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    Name,
    faults::{EIR, NSACF, NSSF, PCF},
};

/// An event, in the words of the event tables. What is absent can be anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EventPattern {
    /// What happens.
    pub kind: SeenKind,
    /// What the message or report is called.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The node that it happens to: a name in the scenario, or a group that has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<Name>,
    /// The other node of a message, in the same way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer: Option<Name>,
    /// Where a message is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<EventInterface>,
}

/// The kinds of events for which a step can wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SeenKind {
    /// The node sends a message.
    Sent,
    /// A message arrives at the node.
    Received,
    /// The node says that its state changed, or that something went wrong.
    Reported,
}

/// Where a message is, as the event tables call it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventInterface {
    /// Between a phone and its gNB, for the AMF.
    N1,
    /// Between a phone and its gNB, everything else.
    Radio,
    /// Between a gNB and the AMF.
    N2,
    /// Between a gNB and a UPF.
    N3,
    /// Between the SMF and a UPF.
    N4,
    /// Between a UPF and a data network.
    N6,
    /// Between two gNBs.
    Xn,
    /// With the service of the AMF.
    Namf,
    /// With the service of the AUSF.
    Nausf,
    /// With the service of the equipment identity register.
    Neir,
    /// With the service of the NSACF.
    Nnsacf,
    /// With the service of the NSSF.
    Nnssf,
    /// With the service of the PCF.
    Npcf,
    /// With the service of the SMF.
    Nsmf,
    /// With the service of the UDM.
    Nudm,
    /// From the timeline to whoever has to do something.
    Command,
}

impl EventInterface {
    /// As the event tables call it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::N1 => "n1",
            Self::Radio => "radio",
            Self::N2 => "n2",
            Self::N3 => "n3",
            Self::N4 => "n4",
            Self::N6 => "n6",
            Self::Xn => "xn",
            Self::Namf => "namf",
            Self::Nausf => "nausf",
            Self::Neir => "neir",
            Self::Nnsacf => "nnsacf",
            Self::Nnssf => "nnssf",
            Self::Npcf => "npcf",
            Self::Nsmf => "nsmf",
            Self::Nudm => "nudm",
            Self::Command => "command",
        }
    }
}

impl fmt::Display for EventInterface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The kinds of nodes, as far as events and interfaces tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A phone.
    Phone,
    /// A gNB.
    Gnb,
    /// A UPF.
    Upf,
    /// A server in a data network.
    Server,
    /// The only one with this name.
    Other(&'static str),
}

/// Messages that one kind of node sends to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exchange {
    /// Where they are.
    pub interface: EventInterface,
    /// Who sends them.
    pub from: Kind,
    /// Who gets them.
    pub to: Kind,
    /// What they are called. Empty if the event tables show no name.
    pub names: &'static [&'static str],
}

/// What a kind of node reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reports {
    /// The node.
    pub node: Kind,
    /// What its reports are called.
    pub names: &'static [&'static str],
}

const AMF: Kind = Kind::Other("amf");
const AUSF: Kind = Kind::Other("ausf");
const UDM: Kind = Kind::Other("udm");
const SMF: Kind = Kind::Other("smf");
const THE_NSSF: Kind = Kind::Other(NSSF);
const THE_PCF: Kind = Kind::Other(PCF);
const THE_EIR: Kind = Kind::Other(EIR);
const THE_NSACF: Kind = Kind::Other(NSACF);

/// What the recording calls the one who tells the others what to do.
pub(crate) const TIMELINE: &str = "timeline";
const THE_TIMELINE: Kind = Kind::Other(TIMELINE);

/// What a cell gives back to its sender, because the phone has left. Nobody sends it, it only arrives.
pub(crate) const NOT_SENT: &str = "NotSent";

/// The messages of GTP-U.
const IN_TUNNELS: &[&str] = &[
    "Data",
    "EchoRequest",
    "EchoResponse",
    "EndMarker",
    "ErrorIndication",
    "SupportedExtensionHeaders",
];

/// The NAS messages that are only sent with encryption, so that nobody sees their names (TS 24.501
/// §4.4.5).
pub(crate) const ENCRYPTED: &[&str] = &[
    "ConfigurationUpdateCommand",
    "ConfigurationUpdateComplete",
    "DlNasTransport",
    "NetworkDeregistrationRequest",
    "RegistrationAccept",
    "RegistrationComplete",
    "SecurityModeComplete",
    "ServiceAccept",
    "UlNasTransport",
];

const fn exchange(
    interface: EventInterface,
    from: Kind,
    to: Kind,
    names: &'static [&'static str],
) -> Exchange {
    Exchange {
        interface,
        from,
        to,
        names,
    }
}

/// Every message that has a row in the event tables. The names are in alphabetical order.
pub const EXCHANGES: &[Exchange] = &[
    exchange(
        EventInterface::N1,
        Kind::Phone,
        Kind::Gnb,
        &[
            "AuthenticationFailure",
            "AuthenticationResponse",
            "DeregistrationAccept",
            "DeregistrationRequest",
            "GmmStatus",
            "IdentityResponse",
            "NetworkDeregistrationAccept",
            "RegistrationRequest",
            "SecurityModeReject",
            "ServiceRequest",
        ],
    ),
    exchange(
        EventInterface::N1,
        Kind::Gnb,
        Kind::Phone,
        &[
            "AuthenticationReject",
            "AuthenticationRequest",
            "DeregistrationAccept",
            "GmmStatus",
            "IdentityRequest",
            "RegistrationReject",
            "SecurityModeCommand",
            "ServiceReject",
        ],
    ),
    exchange(
        EventInterface::Radio,
        Kind::Phone,
        Kind::Gnb,
        &[
            "Arrive",
            "Data",
            "HearsBetter",
            "HearsSecond",
            "Listen",
            "ListenForCall",
            "LostSecond",
            NOT_SENT,
            "Release",
            "Resume",
            "Silence",
            "StopListening",
            "StopListeningForCall",
            "UsesSecond",
        ],
    ),
    exchange(
        EventInterface::Radio,
        Kind::Gnb,
        Kind::Phone,
        &[
            "Arrived",
            "CallResting",
            "CannotResume",
            "Data",
            "HandOver",
            "Heard",
            "LeaveSecond",
            "NewKey",
            "NoConnection",
            NOT_SENT,
            "Page",
            "Reject",
            "Release",
            "Rest",
            "Resumed",
            "SecondServes",
            "SessionReady",
            "SessionReleased",
            "Signal",
            "Silence",
            "UseSecond",
        ],
    ),
    exchange(
        EventInterface::N2,
        Kind::Gnb,
        AMF,
        &[
            "ErrorIndication",
            "HandoverCancel",
            "HandoverFailure",
            "HandoverNotify",
            "HandoverRequestAcknowledge",
            "HandoverRequired",
            "InitialContextSetupFailure",
            "InitialContextSetupResponse",
            "InitialUeMessage",
            "N2Lost",
            "NasNonDeliveryIndication",
            "NgReset",
            "NgResetAcknowledge",
            "NgSetupRequest",
            "PathSwitchRequest",
            "PduSessionResourceModifyIndication",
            "PduSessionResourceModifyResponse",
            "PduSessionResourceNotify",
            "PduSessionResourceReleaseResponse",
            "PduSessionResourceSetupResponse",
            "RrcInactiveTransitionReport",
            "UeContextModificationFailure",
            "UeContextModificationResponse",
            "UeContextReleaseComplete",
            "UeContextReleaseRequest",
            "UplinkNasTransport",
            "UplinkRanStatusTransfer",
        ],
    ),
    exchange(
        EventInterface::N2,
        AMF,
        Kind::Gnb,
        &[
            "DownlinkNasTransport",
            "DownlinkRanStatusTransfer",
            "ErrorIndication",
            "HandoverCancelAcknowledge",
            "HandoverCommand",
            "HandoverPreparationFailure",
            "HandoverRequest",
            "InitialContextSetupRequest",
            "N2Lost",
            "NgReset",
            "NgResetAcknowledge",
            "NgSetupFailure",
            "NgSetupResponse",
            "Paging",
            "PathSwitchRequestAcknowledge",
            "PathSwitchRequestFailure",
            "PduSessionResourceModifyConfirm",
            "PduSessionResourceModifyRequest",
            "PduSessionResourceReleaseCommand",
            "PduSessionResourceSetupRequest",
            "UeContextModificationRequest",
            "UeContextReleaseCommand",
        ],
    ),
    exchange(
        EventInterface::Xn,
        Kind::Gnb,
        Kind::Gnb,
        &[
            "ActivityNotification",
            "Data",
            "EchoRequest",
            "EchoResponse",
            "EndMarker",
            "ErrorIndication",
            "HandoverCancel",
            "HandoverPreparationFailure",
            "HandoverRequest",
            "HandoverRequestAcknowledge",
            "RanPaging",
            "RetrieveUeContextFailure",
            "RetrieveUeContextRequest",
            "RetrieveUeContextResponse",
            "SNodeAdditionRequest",
            "SNodeAdditionRequestAcknowledge",
            "SNodeAdditionRequestReject",
            "SNodeChangeConfirm",
            "SNodeChangeRefuse",
            "SNodeChangeRequired",
            "SNodeModificationConfirm",
            "SNodeModificationRefuse",
            "SNodeModificationRequest",
            "SNodeModificationRequestAcknowledge",
            "SNodeModificationRequestReject",
            "SNodeModificationRequired",
            "SNodeReconfigurationComplete",
            "SNodeReleaseConfirm",
            "SNodeReleaseRequest",
            "SNodeReleaseRequestAcknowledge",
            "SNodeReleaseRequired",
            "SupportedExtensionHeaders",
            "UeContextRelease",
            "XnSetupFailure",
            "XnSetupRequest",
            "XnSetupResponse",
            "XnUAddressIndication",
        ],
    ),
    exchange(EventInterface::N3, Kind::Gnb, Kind::Upf, IN_TUNNELS),
    exchange(EventInterface::N3, Kind::Upf, Kind::Gnb, IN_TUNNELS),
    exchange(
        EventInterface::N4,
        SMF,
        Kind::Upf,
        &[
            "AssociationReleaseRequest",
            "AssociationReleaseResponse",
            "AssociationSetupRequest",
            "AssociationSetupResponse",
            "AssociationUpdateRequest",
            "AssociationUpdateResponse",
            "HeartbeatRequest",
            "HeartbeatResponse",
            "NodeReportResponse",
            "SessionDeletionRequest",
            "SessionEstablishmentRequest",
            "SessionModificationRequest",
            "SessionReportResponse",
            "VersionNotSupportedResponse",
        ],
    ),
    exchange(
        EventInterface::N4,
        Kind::Upf,
        SMF,
        &[
            "AssociationReleaseRequest",
            "AssociationReleaseResponse",
            "AssociationSetupRequest",
            "AssociationSetupResponse",
            "AssociationUpdateRequest",
            "AssociationUpdateResponse",
            "HeartbeatRequest",
            "HeartbeatResponse",
            "NodeReportRequest",
            "SessionDeletionResponse",
            "SessionEstablishmentResponse",
            "SessionModificationResponse",
            "SessionReportRequest",
            "VersionNotSupportedResponse",
        ],
    ),
    exchange(EventInterface::N6, Kind::Upf, Kind::Server, &[]),
    exchange(EventInterface::N6, Kind::Server, Kind::Upf, &[]),
    exchange(EventInterface::Namf, SMF, AMF, &["N1N2MessageTransfer"]),
    exchange(
        EventInterface::Namf,
        AMF,
        SMF,
        &["N1N2MessageTransferResponse"],
    ),
    exchange(EventInterface::Namf, AMF, SMF, &["NotifyTransferFailure"]),
    exchange(
        EventInterface::Namf,
        SMF,
        AMF,
        &["NotifyTransferFailureResponse"],
    ),
    exchange(
        EventInterface::Nausf,
        AMF,
        AUSF,
        &["Authenticate", "Confirm", "ContinueEap"],
    ),
    exchange(
        EventInterface::Nausf,
        AUSF,
        AMF,
        &[
            "AuthenticateResponse",
            "ConfirmResponse",
            "ContinueEapResponse",
        ],
    ),
    exchange(
        EventInterface::Nnssf,
        AMF,
        THE_NSSF,
        &[
            "DeleteAvailability",
            "SelectSlices",
            "Subscribe",
            "UpdateAvailability",
        ],
    ),
    exchange(
        EventInterface::Nnssf,
        THE_NSSF,
        AMF,
        &[
            "DeleteAvailabilityResponse",
            "SelectSlicesResponse",
            "SubscribeResponse",
            "UpdateAvailabilityResponse",
        ],
    ),
    exchange(EventInterface::Nnssf, THE_NSSF, AMF, &["Notify"]),
    exchange(
        EventInterface::Neir,
        AMF,
        THE_EIR,
        &["CheckEquipmentIdentity"],
    ),
    exchange(
        EventInterface::Neir,
        THE_EIR,
        AMF,
        &["CheckEquipmentIdentityResponse"],
    ),
    exchange(EventInterface::Nnssf, AMF, THE_NSSF, &["NotifyResponse"]),
    exchange(EventInterface::Nnsacf, AMF, THE_NSACF, &["UpdatePhones"]),
    exchange(
        EventInterface::Nnsacf,
        THE_NSACF,
        AMF,
        &["UpdatePhonesResponse"],
    ),
    exchange(EventInterface::Nnsacf, SMF, THE_NSACF, &["UpdateSessions"]),
    exchange(
        EventInterface::Nnsacf,
        THE_NSACF,
        SMF,
        &["UpdateSessionsResponse"],
    ),
    exchange(
        EventInterface::Npcf,
        SMF,
        THE_PCF,
        &["CreateSmPolicy", "DeleteSmPolicy", "UpdateSmPolicy"],
    ),
    exchange(
        EventInterface::Npcf,
        THE_PCF,
        SMF,
        &[
            "CreateSmPolicyResponse",
            "DeleteSmPolicyResponse",
            "UpdateSmPolicyResponse",
        ],
    ),
    exchange(EventInterface::Npcf, THE_PCF, SMF, &["UpdateNotify"]),
    exchange(
        EventInterface::Npcf,
        SMF,
        THE_PCF,
        &["UpdateNotifyResponse"],
    ),
    exchange(
        EventInterface::Npcf,
        AMF,
        THE_PCF,
        &["CreateAmPolicy", "DeleteAmPolicy"],
    ),
    exchange(
        EventInterface::Npcf,
        THE_PCF,
        AMF,
        &["CreateAmPolicyResponse", "DeleteAmPolicyResponse"],
    ),
    exchange(EventInterface::Npcf, THE_PCF, AMF, &["UpdateAmPolicy"]),
    exchange(
        EventInterface::Npcf,
        AMF,
        THE_PCF,
        &["UpdateAmPolicyResponse"],
    ),
    exchange(
        EventInterface::Nsmf,
        AMF,
        SMF,
        &["CreateSmContext", "ReleaseSmContext", "UpdateSmContext"],
    ),
    exchange(
        EventInterface::Nsmf,
        SMF,
        AMF,
        &[
            "CreateSmContextResponse",
            "ReleaseSmContextResponse",
            "UpdateSmContextResponse",
        ],
    ),
    exchange(EventInterface::Nsmf, SMF, AMF, &["NotifySmContextStatus"]),
    exchange(
        EventInterface::Nsmf,
        AMF,
        SMF,
        &["NotifySmContextStatusResponse"],
    ),
    exchange(
        EventInterface::Nudm,
        AUSF,
        UDM,
        &["ConfirmAuth", "GenerateAuthData"],
    ),
    exchange(
        EventInterface::Nudm,
        UDM,
        AUSF,
        &["ConfirmAuthResponse", "GenerateAuthDataResponse"],
    ),
    exchange(
        EventInterface::Nudm,
        AMF,
        UDM,
        &["DeregisterAmf", "GetAccessData", "RegisterAmf"],
    ),
    exchange(
        EventInterface::Nudm,
        UDM,
        AMF,
        &[
            "DeregisterAmfResponse",
            "GetAccessDataResponse",
            "RegisterAmfResponse",
        ],
    ),
    exchange(
        EventInterface::Nudm,
        SMF,
        UDM,
        &["DeregisterSmf", "GetSessionData", "RegisterSmf"],
    ),
    exchange(
        EventInterface::Nudm,
        UDM,
        SMF,
        &[
            "DeregisterSmfResponse",
            "GetSessionDataResponse",
            "RegisterSmfResponse",
        ],
    ),
    exchange(
        EventInterface::Command,
        THE_TIMELINE,
        Kind::Phone,
        &[
            "CloseSession",
            "Deregister",
            "Misbehave",
            "Move",
            "OpenSession",
            "Ping",
            "Register",
            "StopWanting",
            "SwitchOff",
            "Vanish",
        ],
    ),
    exchange(EventInterface::Command, THE_TIMELINE, AMF, &["Deregister"]),
    exchange(
        EventInterface::Command,
        THE_TIMELINE,
        SMF,
        &["ReleaseSession"],
    ),
    exchange(
        EventInterface::Command,
        THE_TIMELINE,
        THE_NSSF,
        &["Restore", "Withdraw"],
    ),
    exchange(
        EventInterface::Command,
        THE_TIMELINE,
        THE_PCF,
        &[
            "AddAllowance",
            "AddData",
            "Change",
            "EndLimit",
            "LimitPhones",
            "RenewData",
            "Revert",
            "SetFlows",
            "UseUpData",
        ],
    ),
    exchange(
        EventInterface::Command,
        THE_TIMELINE,
        Kind::Gnb,
        &[
            "AddNeighbor",
            "AddSecond",
            "Carry",
            "HandOver",
            "MoveSessions",
            "ReleaseSecond",
            "ReplaceSecond",
            "TakePhones",
        ],
    ),
];

/// Every report that has a row in the event tables. The names are in alphabetical order.
pub const REPORTS: &[Reports] = &[
    Reports {
        node: AMF,
        names: &[
            "Authenticated",
            "BetterServedBy",
            "Deregistered",
            "DeviceChecked",
            "DeviceNotChecked",
            "GnbAccepted",
            "GnbLost",
            "GnbRefused",
            "GnbReset",
            "HandedOver",
            "HandoverFailed",
            "HandoverStarted",
            "HandoverUnderWay",
            "Ignored",
            "LimitChanged",
            "LimitNotChanged",
            "NasNotSent",
            "NoPolicy",
            "NotForwarded",
            "NotReached",
            "NotRegistered",
            "NotRepeated",
            "NotSent",
            "NothingToDeregister",
            "NssfSilent",
            "Paged",
            "PathNotSwitched",
            "PathSwitched",
            "PeerRestarted",
            "PhoneConnected",
            "PhoneReleased",
            "PhoneSilent",
            "PhoneTurnedAway",
            "Recognized",
            "Registered",
            "RegisteredPhones",
            "RegistrationAccepted",
            "RegistrationRequested",
            "ReportedByGnb",
            "Rests",
            "RestsNoMore",
            "ServiceAccepted",
            "ServiceFailed",
            "ServiceRefused",
            "ServiceRequested",
            "SessionGivenUp",
            "SessionReleased",
            "SlicesAvailable",
            "SlicesChanged",
            "SlicesFull",
            "SlicesNotConfirmed",
            "SlicesNotCounted",
            "SmfSilent",
            "StillRegistered",
            "TransferRefused",
            "UnexpectedNas",
            "Unreadable",
            "UnreadableNas",
            "WrongCapabilities",
            "WrongPhone",
        ],
    },
    Reports {
        node: AUSF,
        names: &[
            "Abandoned",
            "Authenticated",
            "ChallengeSent",
            "Ignored",
            "NotAuthenticated",
            "NotRecorded",
            "Refused",
        ],
    },
    Reports {
        node: UDM,
        names: &[
            "AmfDeregistered",
            "AmfRegistered",
            "ChallengeMade",
            "Ignored",
            "PeerRestarted",
            "Refused",
            "ResultRecorded",
            "Resynchronized",
            "SmfDeregistered",
            "SmfRegistered",
        ],
    },
    Reports {
        node: SMF,
        names: &[
            "Associated",
            "AssociationLost",
            "AssociationRefused",
            "AssociationReleased",
            "CannotProtect",
            "DataSessionChanged",
            "DataSessionNotChanged",
            "DataSessionNotCounted",
            "DataSessionOpened",
            "DataSessionQuiet",
            "DataSessionRefused",
            "DataSessionReleased",
            "DataSessionWaits",
            "DataUsed",
            "GuaranteeChanged",
            "Ignored",
            "LessProtected",
            "NoUpf",
            "NodeReport",
            "NotAssociated",
            "NotForwarded",
            "NotSent",
            "NothingToRelease",
            "PeerRestarted",
            "Refused",
            "SessionDeleted",
            "SessionEstablished",
            "SessionLost",
            "SessionModified",
            "SessionRefused",
            "SessionReport",
            "Unreadable",
            "UpfChosen",
            "WrongProtection",
        ],
    },
    Reports {
        node: Kind::Upf,
        names: &[
            "Associated",
            "AssociationEnded",
            "Buffered",
            "Dropped",
            "Ignored",
            "NotReported",
            "NotSent",
            "Refused",
            "SessionDeleted",
            "SessionEstablished",
            "SessionInactive",
            "SessionModified",
            "TunnelLost",
            "Unreadable",
            "UnreadableTunnelPacket",
        ],
    },
    Reports {
        node: THE_NSSF,
        names: &[
            "AvailabilityDeleted",
            "AvailabilityUpdated",
            "Ignored",
            "Refused",
            "SliceRestored",
            "SliceWithdrawn",
        ],
    },
    Reports {
        node: THE_EIR,
        names: &["Checked", "Ignored"],
    },
    Reports {
        node: THE_NSACF,
        names: &["Admitted", "Full", "Ignored", "Left", "PeerRestarted"],
    },
    Reports {
        node: THE_PCF,
        names: &[
            "AmfRefused",
            "ChangeRefused",
            "ChangeUnanswered",
            "DataAdded",
            "DataTaken",
            "DataUsedUp",
            "FlowsChanged",
            "Ignored",
            "LimitEnded",
            "LimitRefused",
            "LimitUnanswered",
            "PeerRestarted",
            "PeriodBegan",
            "PhonesLimited",
            "PolicyChanged",
            "PolicyReverted",
            "Refused",
        ],
    },
    Reports {
        node: Kind::Server,
        names: &[
            "Dropped",
            "PingAnswered",
            "TrafficOrdered",
            "TrafficReceived",
            "TrafficSent",
            "Unexpected",
        ],
    },
    Reports {
        node: Kind::Gnb,
        names: &[
            "AmfLost",
            "ArrivalRefused",
            "CommandIgnored",
            "Dropped",
            "FlowEnded",
            "FlowRefused",
            "Free",
            "Full",
            "GuestArrived",
            "GuestChanged",
            "GuestExpected",
            "GuestLeft",
            "GuestNotChanged",
            "GuestNotTaken",
            "HandoverFailed",
            "HandoverNotStarted",
            "HandoverRequested",
            "PacketDropped",
            "PathMoved",
            "PathNotMoved",
            "PathSwitched",
            "PhoneArrived",
            "PhoneConnected",
            "PhoneContextSetUp",
            "PhoneExpected",
            "PhoneLimited",
            "PhoneNotArrived",
            "PhoneNotResumed",
            "PhoneNotTaken",
            "PhonePaged",
            "PhoneRejected",
            "PhoneReleased",
            "PhoneRests",
            "PhoneResumed",
            "PhoneSentAway",
            "PhoneStillRests",
            "ProtectionChanged",
            "RateKeptAgain",
            "RateNotKept",
            "ReleaseNotAnswered",
            "ReportedByAmf",
            "ReportedByGnb",
            "Reset",
            "RestingPhoneCalled",
            "RestingPhoneGone",
            "RestingPhoneWanted",
            "SecondGnbAdded",
            "SecondGnbChanged",
            "SecondGnbNotAdded",
            "SecondGnbNotAnswered",
            "SecondGnbNotChanged",
            "SecondGnbReleased",
            "SecondGnbRequested",
            "SessionModified",
            "SessionNotModified",
            "SessionNotSetUp",
            "SessionReleased",
            "SessionSetUp",
            "SetupComplete",
            "SetupNotAnswered",
            "SetupRefused",
            "TunnelEnded",
            "TunnelLost",
            "TunnelNotEnded",
            "Undecodable",
            "Unexpected",
            "UnreadableTunnelPacket",
            "Unsendable",
            "WrongPhone",
            "XnNotAnswered",
            "XnNotSetUp",
            "XnRefused",
            "XnSetUp",
            "XnUndecodable",
        ],
    },
    Reports {
        node: Kind::Phone,
        names: &[
            "BurstNotSent",
            "BurstSent",
            "CameBack",
            "CellFound",
            "ChallengeRefused",
            "CoreIsBusy",
            "Deregistered",
            "Disconnected",
            "Dropped",
            "EapChallengeRefused",
            "HandedOver",
            "LostSecondGnb",
            "Measured",
            "Misbehaves",
            "Moves",
            "NetworkAuthenticated",
            "NoCell",
            "NoRoom",
            "NotArrived",
            "NotHeard",
            "NotMoved",
            "NotResumed",
            "NotSent",
            "NothingToLeave",
            "NothingToReplay",
            "PacketDropped",
            "Paged",
            "PingAnswered",
            "PingNotAnswered",
            "PingNotSent",
            "RadioLinkFailed",
            "Registered",
            "RegistrationFailed",
            "RegistrationUpdateFailed",
            "RegistrationUpdated",
            "ReportedByCore",
            "ReportedBySmf",
            "Rests",
            "Resumed",
            "Secured",
            "SecurityRefused",
            "ServiceAccepted",
            "ServiceRejected",
            "SessionChanged",
            "SessionClosed",
            "SessionNotChanged",
            "SessionNotClosed",
            "SessionNotOpened",
            "SessionOpened",
            "SlicesChanged",
            "SlicesRefused",
            "TrafficOrdered",
            "TrafficReceived",
            "TrafficRepeated",
            "TrafficTooLate",
            "Undecodable",
            "UndecodableSession",
            "Unexpected",
            "Untrusted",
            "UsesSecondGnb",
            "Vanished",
            "WillOpenAgain",
            "WillRetry",
        ],
    },
];
