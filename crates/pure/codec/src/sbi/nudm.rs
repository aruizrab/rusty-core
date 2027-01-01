//! What the UDM offers (TS 29.503):
//!
//! - `Nudm_UEAuthentication` (§5.4), with which the AUSF gets what it needs to
//!   authenticate a phone, with 5G-AKA or with EAP-AKA'.
//! - `Nudm_UEContextManagement` (§5.3), with which an AMF says that it serves a
//!   phone, and an SMF that it serves a data session.
//! - `Nudm_SubscriberDataManagement` (§5.2), with which it learns what the phone
//!   may do, and the SMF which data sessions it may have.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_crypto::key::{CkPrime, IkPrime, KAusf, Res, ResStar, exposed};
use rusty_core_node::HideKeys;
use rusty_core_types::{Dnn, Guami, PduSessionId, Plmn, ServingNetworkName, Snssai, Supi};
use serde::{Deserialize, Serialize};

use super::{
    Challenge, Operation, RecoveryTime, Request, Response, ResponseTo, Resynchronization,
    SupiOrSuci,
};
use crate::session::{Ambr, Arp, FiveQi, PriorityLevel, SessionType, SliceRates, SscMode};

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
    /// Says that an AMF does not serve a phone any more.
    DeregisterAmf(Request<DeregisterAmf>),
    /// Answers [`Message::DeregisterAmf`].
    DeregisterAmfResponse(ResponseTo<DeregisterAmf>),
    /// Says that the sender serves a session.
    RegisterSmf(Request<RegisterSmf>),
    /// Answers [`Message::RegisterSmf`].
    RegisterSmfResponse(ResponseTo<RegisterSmf>),
    /// Says that the sender does not serve a session any more.
    DeregisterSmf(Request<DeregisterSmf>),
    /// Answers [`Message::DeregisterSmf`].
    DeregisterSmfResponse(ResponseTo<DeregisterSmf>),
    /// Asks what a phone may do.
    GetAccessData(Request<GetAccessData>),
    /// Answers [`Message::GetAccessData`].
    GetAccessDataResponse(ResponseTo<GetAccessData>),
    /// Asks which sessions a phone may have with a data network.
    GetSessionData(Request<GetSessionData>),
    /// Answers [`Message::GetSessionData`].
    GetSessionDataResponse(ResponseTo<GetSessionData>),
}

tells_overload! {
    answers: GenerateAuthDataResponse ConfirmAuthResponse RegisterAmfResponse DeregisterAmfResponse RegisterSmfResponse DeregisterSmfResponse GetAccessDataResponse GetSessionDataResponse;
    others: GenerateAuthData ConfirmAuth RegisterAmf DeregisterAmf RegisterSmf DeregisterSmf GetAccessData GetSessionData;
}

impl HideKeys for Message {
    /// Also hides XRES* and XRES, the answers that prove who a phone is.
    #[expect(clippy::too_many_lines, reason = "a table with one entry per message")]
    fn without_keys(&self) -> Self {
        let mut copy = self.clone();
        // Without `..`, so that a new field has to be considered here.
        match &mut copy {
            Self::GenerateAuthDataResponse(Response {
                id: _,
                overload: _,
                result:
                    Ok(AuthData {
                        vector:
                            Vector::FiveGAka(HomeVector {
                                challenge: _,
                                xres_star,
                                k_ausf,
                            }),
                        supi: _,
                    }),
            }) => {
                *xres_star = ResStar::left_out();
                *k_ausf = KAusf::left_out();
            }
            Self::GenerateAuthDataResponse(Response {
                id: _,
                overload: _,
                result:
                    Ok(AuthData {
                        vector:
                            Vector::EapAkaPrime(EapVector {
                                challenge: _,
                                xres,
                                ck_prime,
                                ik_prime,
                            }),
                        supi: _,
                    }),
            }) => {
                *xres = Res::left_out();
                *ck_prime = CkPrime::left_out();
                *ik_prime = IkPrime::left_out();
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
                overload: _,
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
                overload: _,
                result: Ok(()) | Err(_),
            })
            | Self::RegisterAmf(Request {
                id: _,
                operation:
                    RegisterAmf {
                        supi: _,
                        guami: _,
                        recovery_time: _,
                    },
            })
            | Self::RegisterAmfResponse(Response {
                id: _,
                overload: _,
                result: Ok(()) | Err(_),
            })
            | Self::DeregisterAmf(Request {
                id: _,
                operation:
                    DeregisterAmf {
                        supi: _,
                        guami: _,
                        recovery_time: _,
                    },
            })
            | Self::DeregisterAmfResponse(Response {
                id: _,
                overload: _,
                result: Ok(()) | Err(_),
            })
            | Self::RegisterSmf(Request {
                id: _,
                operation:
                    RegisterSmf {
                        supi: _,
                        session: _,
                        slice: _,
                        dnn: _,
                        plmn: _,
                        recovery_time: _,
                    },
            })
            | Self::RegisterSmfResponse(Response {
                id: _,
                overload: _,
                result: Ok(()) | Err(_),
            })
            | Self::DeregisterSmf(Request {
                id: _,
                operation:
                    DeregisterSmf {
                        supi: _,
                        session: _,
                        recovery_time: _,
                    },
            })
            | Self::DeregisterSmfResponse(Response {
                id: _,
                overload: _,
                result: Ok(()) | Err(_),
            })
            | Self::GetAccessData(Request {
                id: _,
                operation: GetAccessData { supi: _ },
            })
            | Self::GetAccessDataResponse(Response {
                id: _,
                overload: _,
                result:
                    Ok(AccessData {
                        slices: _,
                        ue_ambr: _,
                        slice_rates: _,
                    })
                    | Err(_),
            })
            | Self::GetSessionData(Request {
                id: _,
                operation:
                    GetSessionData {
                        supi: _,
                        slice: _,
                        dnn: _,
                    },
            })
            | Self::GetSessionDataResponse(Response {
                id: _,
                overload: _,
                result:
                    Ok(SessionData {
                        types: _,
                        ssc_modes: _,
                        default_qos: _,
                        ambr: _,
                    })
                    | Err(_),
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
    pub vector: Vector,
    /// Who the phone is, if the request had a SUCI.
    pub supi: Option<Supi>,
}

/// What authenticates a phone once. Its kind says which method the home network chose
/// (TS 33.501 §6.1.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Vector {
    /// For 5G-AKA.
    FiveGAka(HomeVector),
    /// For EAP-AKA'.
    EapAkaPrime(EapVector),
}

/// The transformed authentication vector AV', `AvEapAkaPrime` (TS 29.503 §6.3.6.2.4). It must
/// not leave the home network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EapVector {
    /// What the phone has to answer.
    pub challenge: Challenge,
    /// XRES, the right answer.
    #[serde(with = "exposed")]
    pub xres: Res,
    /// CK', which the phone derives too.
    #[serde(with = "exposed")]
    pub ck_prime: CkPrime,
    /// IK', which the phone derives too.
    #[serde(with = "exposed")]
    pub ik_prime: IkPrime,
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
    /// When the AMF started.
    pub recovery_time: RecoveryTime,
}

impl Operation for RegisterAmf {
    type Output = ();
    type Error = Error;
}

/// Says that an AMF does not serve a phone any more:
/// `PATCH /{ueId}/registrations/amf-3gpp-access` with
/// `Amf3GppAccessRegistrationModification` (TS 29.503 §6.2.6.2.7). Its purge flag is
/// always set, because an AMF changes nothing else, so it is not said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeregisterAmf {
    /// The phone.
    pub supi: Supi,
    /// The identity of the AMF.
    pub guami: Guami,
    /// When the AMF started. The specification has it in the header `3gpp-Sbi-Binding`.
    pub recovery_time: RecoveryTime,
}

impl Operation for DeregisterAmf {
    type Output = ();
    /// [`Error::ContextNotFound`] if no AMF serves the phone, and
    /// [`Error::InvalidGuami`] if another one does.
    type Error = Error;
}

/// Says that the sender serves a session:
/// `PUT /{ueId}/registrations/smf-registrations/{pduSessionId}` with `SmfRegistration`
/// (TS 29.503 §6.2.6.2.4). It replaces what the UDM knew about that session.
///
/// The SMF that is replaced is not told, because the callback address with which it could
/// ask for that is optional and not here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterSmf {
    /// The phone.
    pub supi: Supi,
    /// The session.
    pub session: PduSessionId,
    /// Its slice.
    pub slice: Snssai,
    /// Its data network.
    pub dnn: Dnn,
    /// The network of the SMF.
    pub plmn: Plmn,
    /// When the SMF started.
    pub recovery_time: RecoveryTime,
}

impl Operation for RegisterSmf {
    type Output = ();
    type Error = Error;
}

/// Says that the sender does not serve a session any more:
/// `DELETE /{ueId}/registrations/smf-registrations/{pduSessionId}`
/// (TS 29.503 §5.3.2.4.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeregisterSmf {
    /// The phone.
    pub supi: Supi,
    /// The session.
    pub session: PduSessionId,
    /// When the SMF started. The specification has it in the header `3gpp-Sbi-Binding`.
    pub recovery_time: RecoveryTime,
}

impl Operation for DeregisterSmf {
    type Output = ();
    /// [`Error::ContextNotFound`] if the sender is not registered for the session.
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
    /// `subscribedUeAmbr`: the most that all its sessions may use together, if there is such a
    /// limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ue_ambr: Option<Ambr>,
    /// `subscribedUeSliceMbr` of its slices (§6.1.6.2.38): the most that all its sessions in one slice may use
    /// together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_rates: Option<SliceRates>,
}

/// Asks which sessions a phone may have with one data network in one slice:
/// `GET /{supi}/sm-data?single-nssai={slice}&dnn={dnn}` (TS 29.503 §6.1.3.8.3.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSessionData {
    /// The phone.
    pub supi: Supi,
    /// The slice.
    pub slice: Snssai,
    /// The data network.
    pub dnn: Dnn,
}

impl Operation for GetSessionData {
    type Output = SessionData;
    /// [`Error::DataNotFound`] if the phone may not use the data network there.
    type Error = Error;
}

/// The `DnnConfiguration` (TS 29.503 §6.1.6.2.9) of the data network that was asked
/// for. The specification puts it in a map, in which it would be the only one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionData {
    /// The types of session (§6.1.6.2.11).
    pub types: Allowed<SessionType>,
    /// The modes of session and service continuity (§6.1.6.2.12).
    pub ssc_modes: Allowed<SscMode>,
    /// How the first flow of a session is treated, if not after local policy.
    pub default_qos: Option<DefaultQos>,
    /// The most that a session may use, if not after local policy.
    pub ambr: Option<Ambr>,
}

/// Values that a subscription allows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowed<T> {
    /// The one for a phone that does not say what it wants.
    pub default: T,
    /// Others that the phone may ask for.
    pub other: Vec<T>,
}

impl<T: PartialEq> Allowed<T> {
    /// Whether the phone may have this value.
    #[must_use]
    pub fn contains(&self, value: &T) -> bool {
        self.default == *value || self.other.contains(value)
    }
}

/// How the first flow of a session is treated, `SubscribedDefaultQos`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DefaultQos {
    /// The number that stands for the treatment.
    pub five_qi: FiveQi,
    /// Whether it goes first when there are not enough resources.
    pub arp: Arp,
    /// `priorityLevel`: which flow is sent first, if it is not [what the 5QI says](FiveQi::priority_level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<PriorityLevel>,
}

/// Why the UDM refuses, from TS 29.503 §6.1.7.3, §6.2.7.3 and §6.3.7.3, and TS 29.500
/// §5.2.7.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {
    /// `USER_NOT_FOUND`
    UserNotFound,
    /// `DATA_NOT_FOUND`: the subscription does not have what was asked for.
    DataNotFound,
    /// `DNN_NOT_ALLOWED`: the phone may not use the data network of the session.
    DnnNotAllowed,
    /// `CONTEXT_NOT_FOUND`: nothing is registered that could be removed.
    ContextNotFound,
    /// `INVALID_GUAMI`: another AMF serves the phone.
    InvalidGuami,
    /// `UNSUPPORTED_PROTECTION_SCHEME`: the home network does not know how the SUCI is
    /// protected.
    UnsupportedProtectionScheme,
    /// `INVALID_HN_PUBLIC_KEY_IDENTIFIER`: the home network has no such key for the scheme
    /// of the SUCI.
    InvalidPublicKeyId,
    /// `INVALID_SCHEME_OUTPUT`: the SUCI cannot be decrypted, whatever the reason.
    InvalidSchemeOutput,
    /// `SYSTEM_FAILURE`: for example, the sequence numbers ran out.
    SystemFailure,
}
