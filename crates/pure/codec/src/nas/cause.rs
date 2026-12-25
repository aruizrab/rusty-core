use serde::{Deserialize, Serialize};

/// Defines a set of causes, so that each number stands in one place.
macro_rules! causes {
    ($(#[$set_doc:meta])* $set:ident {
        $($(#[$doc:meta])* $name:ident = $code:literal,)*
    }) => {
        $(#[$set_doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[non_exhaustive]
        pub enum $set {
            $($(#[$doc])* $name = $code,)*
        }

        impl $set {
            /// Every cause.
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            /// The number on the wire.
            #[must_use]
            pub const fn code(self) -> u8 {
                self as u8
            }

            const fn known(code: u8) -> Option<Self> {
                match code {
                    $($code => Some(Self::$name),)*
                    _ => None,
                }
            }
        }
    };
}

impl GmmCause {
    /// The cause with this number. A receiver takes a number that it does not know
    /// for [`ProtocolErrorUnspecified`](Self::ProtocolErrorUnspecified).
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match Self::known(code) {
            Some(cause) => cause,
            None => Self::ProtocolErrorUnspecified,
        }
    }
}

causes! {
/// Why something was refused (TS 24.501 §9.11.3.2).
GmmCause {
    /// Illegal UE.
    IllegalUe = 3,
    /// PEI not accepted.
    PeiNotAccepted = 5,
    /// Illegal ME.
    IllegalMe = 6,
    /// 5GS services not allowed.
    ServicesNotAllowed = 7,
    /// UE identity cannot be derived by the network.
    UeIdentityCannotBeDerived = 9,
    /// Implicitly deregistered.
    ImplicitlyDeregistered = 10,
    /// PLMN not allowed.
    PlmnNotAllowed = 11,
    /// Tracking area not allowed.
    TrackingAreaNotAllowed = 12,
    /// Roaming not allowed in this tracking area.
    RoamingNotAllowed = 13,
    /// No suitable cells in tracking area.
    NoSuitableCells = 15,
    /// MAC failure.
    MacFailure = 20,
    /// Synchronization failure.
    SynchronizationFailure = 21,
    /// Congestion.
    Congestion = 22,
    /// UE security capabilities mismatch.
    UeSecurityCapabilitiesMismatch = 23,
    /// Security mode rejected, unspecified.
    SecurityModeRejectedUnspecified = 24,
    /// Non-5G authentication unacceptable.
    Non5gAuthenticationUnacceptable = 26,
    /// N1 mode not allowed.
    N1ModeNotAllowed = 27,
    /// Restricted service area.
    RestrictedServiceArea = 28,
    /// Redirection to EPC required.
    RedirectionToEpcRequired = 31,
    /// IAB-node operation not authorized.
    IabNodeNotAuthorized = 36,
    /// LADN not available.
    LadnNotAvailable = 43,
    /// No network slices available.
    NoNetworkSlicesAvailable = 62,
    /// Maximum number of PDU sessions reached.
    TooManyPduSessions = 65,
    /// Insufficient resources for specific slice and DNN.
    InsufficientSliceAndDnnResources = 67,
    /// Insufficient resources for specific slice.
    InsufficientSliceResources = 69,
    /// ngKSI already in use.
    NgksiAlreadyInUse = 71,
    /// Non-3GPP access to 5GCN not allowed.
    Non3gppAccessNotAllowed = 72,
    /// Serving network not authorized.
    ServingNetworkNotAuthorized = 73,
    /// Temporarily not authorized for this SNPN.
    TemporarilyNotAuthorizedForSnpn = 74,
    /// Permanently not authorized for this SNPN.
    PermanentlyNotAuthorizedForSnpn = 75,
    /// Not authorized for this CAG or authorized for CAG cells only.
    NotAuthorizedForCag = 76,
    /// Wireline access area not allowed.
    WirelineAccessAreaNotAllowed = 77,
    /// PLMN not allowed to operate at the present UE location.
    PlmnNotAllowedAtLocation = 78,
    /// UAS services not allowed.
    UasServicesNotAllowed = 79,
    /// Disaster roaming for the determined PLMN with disaster condition not allowed.
    DisasterRoamingNotAllowed = 80,
    /// Payload was not forwarded.
    PayloadWasNotForwarded = 90,
    /// DNN not supported or not subscribed in the slice.
    DnnNotSupportedInSlice = 91,
    /// Insufficient user-plane resources for the PDU session.
    InsufficientUserPlaneResources = 92,
    /// Onboarding services terminated.
    OnboardingServicesTerminated = 93,
    /// Semantically incorrect message.
    SemanticallyIncorrectMessage = 95,
    /// Invalid mandatory information.
    InvalidMandatoryInformation = 96,
    /// Message type non-existent or not implemented.
    MessageTypeNotImplemented = 97,
    /// Message type not compatible with the protocol state.
    MessageTypeNotCompatible = 98,
    /// Information element non-existent or not implemented.
    InformationElementNotImplemented = 99,
    /// Conditional IE error.
    ConditionalIeError = 100,
    /// Message not compatible with the protocol state.
    MessageNotCompatible = 101,
    /// Protocol error, unspecified.
    ProtocolErrorUnspecified = 111,
}
}

impl SmCause {
    /// The cause with this number, as a phone reads it. It takes a number that it
    /// does not know for
    /// [`RequestRejectedUnspecified`](Self::RequestRejectedUnspecified).
    #[must_use]
    pub const fn from_code_for_phone(code: u8) -> Self {
        match Self::known(code) {
            Some(cause) => cause,
            None => Self::RequestRejectedUnspecified,
        }
    }

    /// The cause with this number, as the network reads it. It takes a number that
    /// it does not know for
    /// [`ProtocolErrorUnspecified`](Self::ProtocolErrorUnspecified).
    #[must_use]
    pub const fn from_code_for_network(code: u8) -> Self {
        match Self::known(code) {
            Some(cause) => cause,
            None => Self::ProtocolErrorUnspecified,
        }
    }
}

causes! {
/// Why something about a data session was refused or ended (TS 24.501 §9.11.4.2).
SmCause {
    /// Operator determined barring.
    OperatorDeterminedBarring = 8,
    /// Insufficient resources.
    InsufficientResources = 26,
    /// Missing or unknown DNN.
    MissingOrUnknownDnn = 27,
    /// Unknown PDU session type.
    UnknownPduSessionType = 28,
    /// User authentication or authorization failed.
    UserAuthenticationOrAuthorizationFailed = 29,
    /// Request rejected, unspecified.
    RequestRejectedUnspecified = 31,
    /// Service option not supported.
    ServiceOptionNotSupported = 32,
    /// Requested service option not subscribed.
    RequestedServiceOptionNotSubscribed = 33,
    /// PTI already in use.
    PtiAlreadyInUse = 35,
    /// Regular deactivation.
    RegularDeactivation = 36,
    /// 5GS `QoS` not accepted.
    QosNotAccepted = 37,
    /// Network failure.
    NetworkFailure = 38,
    /// Reactivation requested.
    ReactivationRequested = 39,
    /// Semantic error in the TFT operation.
    SemanticTftError = 41,
    /// Syntactical error in the TFT operation.
    SyntacticalTftError = 42,
    /// Invalid PDU session identity.
    InvalidSessionIdentity = 43,
    /// Semantic errors in packet filter(s).
    SemanticPacketFilterError = 44,
    /// Syntactical error in packet filter(s).
    SyntacticalPacketFilterError = 45,
    /// Out of LADN service area.
    OutOfLadnServiceArea = 46,
    /// PTI mismatch.
    PtiMismatch = 47,
    /// PDU session type IPv4 only allowed.
    OnlyIpv4Allowed = 50,
    /// PDU session type IPv6 only allowed.
    OnlyIpv6Allowed = 51,
    /// PDU session does not exist.
    SessionDoesNotExist = 54,
    /// PDU session type `IPv4v6` only allowed.
    OnlyIpv4v6Allowed = 57,
    /// PDU session type Unstructured only allowed.
    OnlyUnstructuredAllowed = 58,
    /// Unsupported 5QI value.
    Unsupported5QiValue = 59,
    /// PDU session type Ethernet only allowed.
    OnlyEthernetAllowed = 61,
    /// Insufficient resources for specific slice and DNN.
    InsufficientSliceAndDnnResources = 67,
    /// Not supported SSC mode.
    NotSupportedSscMode = 68,
    /// Insufficient resources for specific slice.
    InsufficientSliceResources = 69,
    /// Missing or unknown DNN in a slice.
    MissingOrUnknownDnnInSlice = 70,
    /// Invalid PTI value.
    InvalidPtiValue = 81,
    /// Maximum data rate per UE for user-plane integrity protection is too low.
    IntegrityRateTooLow = 82,
    /// Semantic error in the `QoS` operation.
    SemanticQosError = 83,
    /// Syntactical error in the `QoS` operation.
    SyntacticalQosError = 84,
    /// Invalid mapped EPS bearer identity.
    InvalidMappedEpsBearerIdentity = 85,
    /// UAS services not allowed.
    UasServicesNotAllowed = 86,
    /// Semantically incorrect message.
    SemanticallyIncorrectMessage = 95,
    /// Invalid mandatory information.
    InvalidMandatoryInformation = 96,
    /// Message type non-existent or not implemented.
    MessageTypeNotImplemented = 97,
    /// Message type not compatible with the protocol state.
    MessageTypeNotCompatible = 98,
    /// Information element non-existent or not implemented.
    InformationElementNotImplemented = 99,
    /// Conditional IE error.
    ConditionalIeError = 100,
    /// Message not compatible with the protocol state.
    MessageNotCompatible = 101,
    /// Protocol error, unspecified.
    ProtocolErrorUnspecified = 111,
}
}
