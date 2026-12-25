//! `Nausf_UEAuthentication`, with which the AMF authenticates a phone (TS 29.509
//! §5.2). Only 5G-AKA is supported, so no type names the method.

use rusty_core_crypto::key::{HresStar, KSeaf, ResStar, exposed};
use rusty_core_node::HideKeys;
use rusty_core_types::{ServingNetworkName, Supi};
use serde::{Deserialize, Serialize};

use super::{Challenge, Operation, Request, Response, ResponseTo, Resynchronization, SupiOrSuci};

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

impl HideKeys for Message {
    /// Also hides RES* and HXRES*, with which a phone proves who it is.
    fn without_keys(&self) -> Self {
        let mut copy = self.clone();
        // Without `..`, so that a new field has to be considered here.
        match &mut copy {
            Self::AuthenticateResponse(Response {
                id: _,
                result:
                    Ok(Authentication {
                        context: _,
                        challenge: _,
                        hxres_star,
                    }),
            }) => *hxres_star = HresStar::left_out(),
            Self::Confirm(Request {
                id: _,
                operation:
                    Confirm {
                        context: _,
                        answer: Answer::ResStar(res_star),
                    },
            }) => *res_star = ResStar::left_out(),
            Self::ConfirmResponse(Response {
                id: _,
                result: Ok(Confirmation::Success { k_seaf, supi: _ }),
            }) => *k_seaf = KSeaf::left_out(),
            Self::Authenticate(Request {
                id: _,
                operation:
                    Authenticate {
                        identity: _,
                        serving_network: _,
                        resynchronization: _,
                    },
            })
            | Self::AuthenticateResponse(Response {
                id: _,
                result: Err(_),
            })
            | Self::Confirm(Request {
                id: _,
                operation:
                    Confirm {
                        context: _,
                        answer: Answer::None,
                    },
            })
            | Self::ConfirmResponse(Response {
                id: _,
                result: Ok(Confirmation::Failure) | Err(_),
            }) => {}
        }
        copy
    }
}

/// Asks for a challenge: `POST /ue-authentications` with `AuthenticationInfo`
/// (TS 29.509 §6.1.6.2.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Authenticate {
    /// Who the phone says it is.
    pub identity: SupiOrSuci,
    /// The network that the phone wants to use.
    pub serving_network: ServingNetworkName,
    /// Set if the phone found that the sequence number of the last challenge does not
    /// fit (TS 33.501 §6.1.3.3.2).
    pub resynchronization: Option<Resynchronization>,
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
    /// `UNSUPPORTED_PROTECTION_SCHEME`: the home network does not know how the SUCI is
    /// protected.
    UnsupportedProtectionScheme,
    /// `INVALID_HN_PUBLIC_KEY_IDENTIFIER`: the home network has no such key for the scheme
    /// of the SUCI.
    InvalidPublicKeyId,
    /// `INVALID_SCHEME_OUTPUT`: the SUCI cannot be decrypted, whatever the reason.
    InvalidSchemeOutput,
    /// `AV_GENERATION_PROBLEM`: the UDM could not make a challenge.
    AvGenerationProblem,
    /// `UPSTREAM_SERVER_ERROR`: the UDM did not answer.
    UpstreamServerError,
    /// `CONTEXT_NOT_FOUND`: there is no such authentication, or no longer.
    ContextNotFound,
}
