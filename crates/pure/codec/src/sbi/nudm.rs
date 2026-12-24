//! What the UDM offers (TS 29.503):
//!
//! - `Nudm_UEAuthentication` (§5.4), with which the AUSF gets what it needs to
//!   authenticate a phone. Only 5G-AKA is supported, so no type names the method.
//! - `Nudm_UEContextManagement` (§5.3), with which an AMF says that it serves a
//!   phone.
//! - `Nudm_SubscriberDataManagement` (§5.2), with which it learns what the phone
//!   may do.

use core::time::Duration;

use rusty_core_crypto::key::{KAusf, ResStar, exposed};
use rusty_core_node::HideKeys;
use rusty_core_types::{Guami, ServingNetworkName, Supi};
use serde::{Deserialize, Serialize};

use super::{Challenge, Operation, Request, Response, ResponseTo, Resynchronization, SupiOrSuci};

pub use super::slices::{InvalidSlices, SubscribedSlices};

/// A message of these services, in either direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Asks for authentication data.
    GenerateAuthData(Request<GenerateAuthData>),
    /// Answers [`Message::GenerateAuthData`].
    GenerateAuthDataResponse(ResponseTo<GenerateAuthData>),
    /// Reports how an authentication ended.
    ConfirmAuth(Request<AuthEvent>),
    /// Answers [`Message::ConfirmAuth`].
    ConfirmAuthResponse(ResponseTo<AuthEvent>),
    /// Says which AMF serves a phone.
    RegisterAmf(Request<RegisterAmf>),
    /// Answers [`Message::RegisterAmf`].
    RegisterAmfResponse(ResponseTo<RegisterAmf>),
    /// Asks what a phone may do.
    GetAccessData(Request<GetAccessData>),
    /// Answers [`Message::GetAccessData`].
    GetAccessDataResponse(ResponseTo<GetAccessData>),
}

impl HideKeys for Message {
    /// Also hides XRES*, the answer that proves who a phone is.
    fn without_keys(&self) -> Self {
        let mut copy = self.clone();
        // Without `..`, so that a new field has to be considered here.
        match &mut copy {
            Self::GenerateAuthDataResponse(Response {
                id: _,
                result:
                    Ok(AuthData {
                        vector:
                            HomeVector {
                                challenge: _,
                                xres_star,
                                k_ausf,
                            },
                        supi: _,
                    }),
            }) => {
                *xres_star = ResStar::left_out();
                *k_ausf = KAusf::left_out();
            }
            Self::GenerateAuthData(Request {
                id: _,
                operation:
                    GenerateAuthData {
                        identity: _,
                        serving_network: _,
                        resynchronization: _,
                    },
            })
            | Self::GenerateAuthDataResponse(Response {
                id: _,
                result: Err(_),
            })
            | Self::ConfirmAuth(Request {
                id: _,
                operation:
                    AuthEvent {
                        supi: _,
                        serving_network: _,
                        success: _,
                        time: _,
                    },
            })
            | Self::ConfirmAuthResponse(Response {
                id: _,
                result: Ok(()) | Err(_),
            })
            | Self::RegisterAmf(Request {
                id: _,
                operation: RegisterAmf { supi: _, guami: _ },
            })
            | Self::RegisterAmfResponse(Response {
                id: _,
                result: Ok(()) | Err(_),
            })
            | Self::GetAccessData(Request {
                id: _,
                operation: GetAccessData { supi: _ },
            })
            | Self::GetAccessDataResponse(Response {
                id: _,
                result: Ok(AccessData { slices: _ }) | Err(_),
            }) => {}
        }
        copy
    }
}

/// Asks for authentication data:
/// `POST /{supiOrSuci}/security-information/generate-auth-data` with
/// `AuthenticationInfoRequest` (TS 29.503 §6.3.6.2.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerateAuthData {
    /// Who the phone says it is.
    pub identity: SupiOrSuci,
    /// The network to which the vector will be bound.
    pub serving_network: ServingNetworkName,
    /// Set if the phone found that the sequence number of the last challenge does not
    /// fit (TS 33.501 §6.1.3.3.2).
    pub resynchronization: Option<Resynchronization>,
}

impl Operation for GenerateAuthData {
    type Output = AuthData;
    type Error = Error;
}

/// `AuthenticationInfoResult` (TS 29.503 §6.3.6.2.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthData {
    /// The vector.
    pub vector: HomeVector,
    /// Who the phone is, if the request had a SUCI.
    pub supi: Option<Supi>,
}

/// The 5G home environment authentication vector, `Av5GHeAka`. It must not leave
/// the home network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeVector {
    /// What the phone has to answer.
    pub challenge: Challenge,
    /// XRES*, the right answer.
    #[serde(with = "exposed")]
    pub xres_star: ResStar,
    /// The key that the phone and the home network then share.
    #[serde(with = "exposed")]
    pub k_ausf: KAusf,
}

/// Reports how an authentication ended: `POST /{supi}/auth-events` with
/// `AuthEvent` (TS 29.503 §6.3.6.2.7). The UDM keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthEvent {
    /// The phone.
    pub supi: Supi,
    /// The network that the phone wanted to use.
    pub serving_network: ServingNetworkName,
    /// Whether the phone proved who it is.
    pub success: bool,
    /// When, counted from the start of the run.
    pub time: Duration,
}

impl Operation for AuthEvent {
    type Output = ();
    type Error = Error;
}

/// Says which AMF serves a phone: `PUT /{ueId}/registrations/amf-3gpp-access` with
/// `Amf3GppAccessRegistration` (TS 29.503 §6.2.6.2.2). It replaces the AMF that the
/// UDM knew. The type of radio is always NR, so it is not said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterAmf {
    /// The phone.
    pub supi: Supi,
    /// The identity of the AMF.
    pub guami: Guami,
}

impl Operation for RegisterAmf {
    type Output = ();
    type Error = Error;
}

/// Asks what a phone may do: `GET /{supi}/am-data` (TS 29.503 §5.2.2.2.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetAccessData {
    /// The phone.
    pub supi: Supi,
}

impl Operation for GetAccessData {
    type Output = AccessData;
    type Error = Error;
}

/// What a phone may do, `AccessAndMobilitySubscriptionData` (TS 29.503
/// §6.1.6.2.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessData {
    /// The slices that it may use.
    pub slices: SubscribedSlices,
}

/// Why the UDM refuses, from TS 29.503 §6.3.7.3 and TS 29.500 §5.2.7.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {
    /// `USER_NOT_FOUND`
    UserNotFound,
    /// `UNSUPPORTED_PROTECTION_SCHEME`: the SUCI cannot be read.
    UnsupportedProtectionScheme,
    /// `SYSTEM_FAILURE`: for example, the sequence numbers ran out.
    SystemFailure,
}
