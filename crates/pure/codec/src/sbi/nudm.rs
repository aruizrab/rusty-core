//! `Nudm_UEAuthentication`, with which the AUSF gets what it needs to
//! authenticate a phone (TS 29.503 §5.4). Only 5G-AKA is supported, so no type
//! names the method.

use core::time::Duration;

use rusty_core_crypto::key::{KAusf, ResStar, exposed};
use rusty_core_types::{ServingNetworkName, Supi};
use serde::{Deserialize, Serialize};

use super::{Challenge, Operation, Request, ResponseTo, SupiOrSuci};

/// A message of this service, in either direction.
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
