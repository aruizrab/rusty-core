//! Answers to requests (TS 29.244 §8.2.1).

use alloc::vec::Vec;

use serde::Serialize;

use super::{
    EncodeError,
    element::{Element, Fault, Notes},
};

/// Defines the causes, so that each number stands in one place.
macro_rules! causes {
    ($($(#[$doc:meta])* $name:ident = $code:literal,)*) => {
        /// Whether a request was accepted, and why not (TS 29.244 §8.2.1).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
        #[non_exhaustive]
        pub enum Cause {
            $($(#[$doc])* $name = $code,)*
        }

        impl Cause {
            /// Every cause.
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            /// The cause with this number, as a receiver reads it: an unknown one says
            /// only whether the request was accepted. 0 is not a cause.
            #[must_use]
            pub const fn from_code(code: u8) -> Option<Self> {
                Some(match code {
                    0 => return None,
                    $($code => Self::$name,)*
                    ..=63 => Self::RequestAccepted,
                    _ => Self::RequestRejected,
                })
            }
        }
    };
}

causes! {
    /// Request accepted.
    RequestAccepted = 1,
    /// Accepted, and more usage reports follow.
    MoreUsageReportToSend = 2,
    /// Accepted for some of the rules.
    RequestPartiallyAccepted = 3,
    /// Rejected without a reason.
    RequestRejected = 64,
    /// The session does not exist.
    SessionContextNotFound = 65,
    /// A mandatory element is missing.
    MandatoryIeMissing = 66,
    /// A conditional element is missing.
    ConditionalIeMissing = 67,
    /// A length is wrong.
    InvalidLength = 68,
    /// The value of a mandatory element is wrong.
    MandatoryIeIncorrect = 69,
    /// The forwarding policy is unknown.
    InvalidForwardingPolicy = 70,
    /// The wrong side chose the tunnel.
    InvalidFTeidAllocationOption = 71,
    /// The peers have no association.
    NoEstablishedPfcpAssociation = 72,
    /// A rule cannot be stored or applied.
    RuleCreationModificationFailure = 73,
    /// Congestion.
    PfcpEntityInCongestion = 74,
    /// No resources.
    NoResourcesAvailable = 75,
    /// The service is not supported.
    ServiceNotSupported = 76,
    /// System failure.
    SystemFailure = 77,
    /// Another node has to be asked.
    RedirectionRequested = 78,
    /// There are no more addresses for phones.
    AllDynamicAddressesAreOccupied = 79,
    /// The predefined rule is unknown.
    UnknownPredefinedRule = 80,
    /// The application is unknown.
    UnknownApplicationId = 81,
    /// An L2TP tunnel cannot be established.
    L2tpTunnelEstablishmentFailure = 82,
    /// An L2TP session cannot be established.
    L2tpSessionEstablishmentFailure = 83,
    /// An L2TP tunnel was released.
    L2tpTunnelRelease = 84,
    /// An L2TP session was released.
    L2tpSessionRelease = 85,
    /// A session cannot be restored with what it needs.
    PfcpSessionRestorationFailure = 86,
}

impl Cause {
    /// The number on the wire.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// Whether the request was accepted, at least in part.
    #[must_use]
    pub const fn is_accepted(self) -> bool {
        self.code() < 64
    }
}

impl Element for Cause {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let [code, later @ ..] = octets else {
            return Err(Fault::Value);
        };
        let cause = Self::from_code(*code).ok_or(Fault::Value)?;
        if cause.code() != *code || !later.is_empty() {
            notes.incomplete();
        }
        Ok(cause)
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        to.push(self.code());
        Ok(())
    }
}
