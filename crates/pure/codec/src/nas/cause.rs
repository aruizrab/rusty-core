/// Defines the causes, so that each number stands in one place.
macro_rules! causes {
    ($($(#[$doc:meta])* $name:ident = $code:literal,)*) => {
        /// Why something was refused (TS 24.501 §9.11.3.2).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum GmmCause {
            $($(#[$doc])* $name = $code,)*
        }

        impl GmmCause {
            /// Every cause.
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            /// The number on the wire.
            #[must_use]
            pub const fn code(self) -> u8 {
                self as u8
            }

            /// The cause with this number. A receiver takes a number that it does
            /// not know for [`ProtocolErrorUnspecified`](Self::ProtocolErrorUnspecified).
            #[must_use]
            pub const fn from_code(code: u8) -> Self {
                match code {
                    $($code => Self::$name,)*
                    _ => Self::ProtocolErrorUnspecified,
                }
            }
        }
    };
}

causes! {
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
