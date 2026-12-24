//! `Nausf_UEAuthentication`, with which the AMF authenticates a phone (TS 29.509
//! §5.2). Only 5G-AKA is supported, so no type names the method.

use rusty_core_crypto::key::{HresStar, KSeaf, ResStar, exposed};
use rusty_core_types::{ServingNetworkName, Supi};
use serde::{Deserialize, Serialize};

use super::{Challenge, Operation, Request, ResponseTo, SupiOrSuci};

/// A message of this service, in either direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Starts an authentication.
    Authenticate(Request<Authenticate>),
    /// Answers [`Message::Authenticate`].
    AuthenticateResponse(ResponseTo<Authenticate>),
    /// Ends an authentication.
    Confirm(Request<Confirm>),
    /// Answers [`Message::Confirm`].
    ConfirmResponse(ResponseTo<Confirm>),
}

/// Asks for a challenge: `POST /ue-authentications` with `AuthenticationInfo`
/// (TS 29.509 §6.1.6.2.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Authenticate {
    /// Who the phone says it is.
    pub identity: SupiOrSuci,
    /// The network that the phone wants to use.
    pub serving_network: ServingNetworkName,
}

impl Operation for Authenticate {
    type Output = Authentication;
    type Error = Error;
}

/// An authentication that waits for the answer of the phone,
/// `UEAuthenticationCtx` (TS 29.509 §6.1.6.2.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Authentication {
    /// Names it in [`Confirm`].
    pub context: AuthCtxId,
    /// What the phone has to answer.
    pub challenge: Challenge,
    /// HXRES*, with which the serving network checks the answer first.
    #[serde(with = "exposed")]
    pub hxres_star: HresStar,
}

/// Identifies an authentication within an AUSF, `authCtxId`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AuthCtxId(pub u64);

/// Hands over the phone's answer:
/// `PUT /ue-authentications/{authCtxId}/5g-aka-confirmation`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirm {
    /// The authentication.
    pub context: AuthCtxId,
    /// What came back from the phone.
    pub answer: Answer,
}

impl Operation for Confirm {
    type Output = Confirmation;
    type Error = Error;
}

/// What came back from the phone, `ConfirmationData` (TS 29.509 §6.1.6.2.6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    /// RES*.
    ResStar(#[serde(with = "exposed")] ResStar),
    /// The serving network has no valid answer: the phone did not answer, refused
    /// the challenge, or gave an answer that does not match HXRES* (§5.2.2.2.2).
    None,
}

/// The verdict of the home network, `ConfirmationDataResponse` (TS 29.509
/// §6.1.6.2.8).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Confirmation {
    /// The phone is genuine.
    Success {
        /// The key from which the serving network derives all others.
        #[serde(with = "exposed")]
        k_seaf: KSeaf,
        /// Who the phone is, if the request had a SUCI (TS 33.501 §6.1.3.2).
        supi: Option<Supi>,
    },
    /// It is not, or did not prove it.
    Failure,
}

/// Why the AUSF refuses, from TS 29.509 §6.1.7.3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {
    /// `SERVING_NETWORK_NOT_AUTHORIZED`
    ServingNetworkNotAuthorized,
    /// `USER_NOT_FOUND`
    UserNotFound,
    /// `UNSUPPORTED_PROTECTION_SCHEME`: the SUCI cannot be read.
    UnsupportedProtectionScheme,
    /// `AV_GENERATION_PROBLEM`: the UDM could not make a challenge.
    AvGenerationProblem,
    /// `UPSTREAM_SERVER_ERROR`: the UDM did not answer.
    UpstreamServerError,
    /// `CONTEXT_NOT_FOUND`: there is no such authentication, or no longer.
    ContextNotFound,
}
