//! What the AMF asks the network slice selection function (TS 29.531):
//! `Nnssf_NSSelection` for the slices of a phone, and `Nnssf_NSSAIAvailability` for those
//! that there are in each tracking area.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_node::HideKeys;
use rusty_core_types::{AmfSet, Snssai, Tai};
use serde::{Deserialize, Serialize};

use super::{Operation, Request, RequestId, Response, ResponseTo, SubscribedSlices};

/// A message of these services, in either direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Asks which slices a phone gets.
    SelectSlices(Request<SelectSlices>),
    /// Answers [`Message::SelectSlices`].
    SelectSlicesResponse(ResponseTo<SelectSlices>),
    /// Says which slices an AMF supports.
    UpdateAvailability(Request<UpdateAvailability>),
    /// Answers [`Message::UpdateAvailability`].
    UpdateAvailabilityResponse(ResponseTo<UpdateAvailability>),
    /// Says that an AMF supports nothing any more.
    DeleteAvailability(Request<DeleteAvailability>),
    /// Answers [`Message::DeleteAvailability`].
    DeleteAvailabilityResponse(ResponseTo<DeleteAvailability>),
    /// Asks to be told when that changes.
    Subscribe(Request<Subscribe>),
    /// Answers [`Message::Subscribe`].
    SubscribeResponse(ResponseTo<Subscribe>),
    /// Tells an AMF that it changed.
    Notify(Request<Notify>),
    /// Answers [`Message::Notify`].
    NotifyResponse(ResponseTo<Notify>),
}

tells_overload! {
    answers: SelectSlicesResponse UpdateAvailabilityResponse DeleteAvailabilityResponse SubscribeResponse NotifyResponse;
    others: SelectSlices UpdateAvailability DeleteAvailability Subscribe Notify;
}

impl HideKeys for Message {
    /// These messages carry no keys.
    fn without_keys(&self) -> Self {
        // Without `..`, so that a new field has to be considered here.
        match self {
            Self::SelectSlices(Request {
                id: _,
                operation:
                    SelectSlices {
                        requested: _,
                        subscribed: _,
                        area: _,
                    },
            })
            | Self::SelectSlicesResponse(Response {
                id: _,
                overload: _,
                result:
                    Ok(SelectedSlices {
                        allowed: _,
                        not_in_network: _,
                        not_in_area: _,
                        amf_set: _,
                    })
                    | Err(_),
            })
            | Self::UpdateAvailability(Request {
                id: _,
                operation:
                    UpdateAvailability {
                        amf_set: _,
                        supported: _,
                        originated: _,
                    },
            })
            | Self::UpdateAvailabilityResponse(Response {
                id: _,
                overload: _,
                result: Ok(_) | Err(_),
            })
            | Self::DeleteAvailability(Request {
                id: _,
                operation: DeleteAvailability { originated: _ },
            })
            | Self::DeleteAvailabilityResponse(Response {
                id: _,
                overload: _,
                result: Ok(()) | Err(_),
            })
            | Self::Subscribe(Request {
                id: _,
                operation:
                    Subscribe {
                        areas: _,
                        originated: _,
                    },
            })
            | Self::SubscribeResponse(Response {
                id: _,
                overload: _,
                result: Ok(_) | Err(_),
            })
            | Self::Notify(Request {
                id: _,
                operation:
                    Notify {
                        subscription: _,
                        authorized: _,
                    },
            })
            | Self::NotifyResponse(Response {
                id: _,
                overload: _,
                result: Ok(()) | Err(_),
            }) => self.clone(),
        }
    }
}

/// Asks which slices a phone gets when it registers: `GET /network-slice-information` with
/// `SliceInfoForRegistration` (TS 29.531 §5.2.2.2.2 and §6.1.6.2.10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectSlices {
    /// Those that the phone asks for.
    pub requested: Vec<Snssai>,
    /// Those that it may use, with the ones that it gets by default.
    pub subscribed: SubscribedSlices,
    /// Where it is.
    pub area: Tai,
}

impl Operation for SelectSlices {
    type Output = SelectedSlices;
    type Error = Error;
}

/// The slices of a phone, `AuthorizedNetworkSliceInfo` (TS 29.531 §6.1.6.2.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedSlices {
    /// The allowed NSSAI, sorted: at least one, or the answer is
    /// [`Error::SnssaiNotSupported`].
    pub allowed: Vec<Snssai>,
    /// `rejectedNssaiInPlmn`: those that the phone asked for and that it may not use in the
    /// whole network.
    pub not_in_network: Vec<Snssai>,
    /// `rejectedNssaiInTa`: those that it asked for and that there are not where it is.
    pub not_in_area: Vec<Snssai>,
    /// `targetAmfSet`: the AMFs that serve all these slices there, if the function knows any.
    pub amf_set: Option<AmfSet>,
}

/// The slices of one tracking area, `SupportedNssaiAvailabilityData` or
/// `AuthorizedNssaiAvailabilityData` (TS 29.531 §6.2.6.2.3 and §6.2.6.2.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaSlices {
    /// The area.
    pub area: Tai,
    /// Its slices, sorted.
    pub slices: Vec<Snssai>,
}

/// Says which slices the sender and its gNBs support in each tracking area:
/// `PUT /nssai-availability/{nfId}` with `NssaiAvailabilityInfo` (TS 29.531 §5.3.2.2 and
/// §6.2.6.2.2). It replaces what the sender said before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAvailability {
    /// The set that the AMF belongs to.
    pub amf_set: AmfSet,
    /// The areas, each with at least one slice.
    pub supported: Vec<AreaSlices>,
    /// When it asked, counted from the start of the run, so that a late request does not replace a
    /// newer one. The specification has this only for sessions, see
    /// [`CreateSmPolicy`](super::npcf::CreateSmPolicy::originated).
    pub originated: Duration,
}

impl Operation for UpdateAvailability {
    /// Those slices that may be used now, `AuthorizedNssaiAvailabilityInfo`. An area without
    /// any is absent.
    type Output = Vec<AreaSlices>;
    type Error = Error;
}

/// Has the function forget what the sender said with [`UpdateAvailability`]:
/// `DELETE /nssai-availability/{nfId}` (TS 29.531 §5.3.2.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteAvailability {
    /// As in [`UpdateAvailability`].
    pub originated: Duration,
}

impl Operation for DeleteAvailability {
    type Output = ();
    type Error = Error;
}

/// Asks to be told when the slices of these areas change: `POST
/// /nssai-availability/subscriptions` with `NssfEventSubscriptionCreateData` (TS 29.531
/// §5.3.2.3 and §6.2.6.2.8).
///
/// A function has one subscription here, so another one replaces it, for which the
/// specification has a `PATCH`. Its `subscriptionId` is the number of the request, so that a notice
/// makes sense also if it overtakes the answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscribe {
    /// The areas.
    pub areas: Vec<Tai>,
    /// As in [`UpdateAvailability`].
    pub originated: Duration,
}

impl Operation for Subscribe {
    /// The slices that may be used there now. An area without any is absent.
    type Output = Vec<AreaSlices>;
    type Error = Error;
}

/// Says which slices may be used now in the areas of a subscription: `POST
/// {nfNssaiAvailabilityUri}` with `NssfEventNotification` (TS 29.531 §5.3.2.5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notify {
    /// `subscriptionId`: the number of the [`Subscribe`] request that this follows from (§6.2.6.2.10).
    pub subscription: RequestId,
    /// All of them, not only those that changed. An area without any is absent.
    pub authorized: Vec<AreaSlices>,
}

impl Operation for Notify {
    type Output = ();
    type Error = Error;
}

/// Why the function refuses, from TS 29.531 §6.1.7.3 and §6.2.7.3, and TS 29.500 §5.2.7.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {
    /// `SNSSAI_NOT_SUPPORTED`: there is no slice for the phone, or an AMF named one that the network
    /// does not have.
    SnssaiNotSupported,
    /// `MANDATORY_IE_INCORRECT`: for example, an area of another network.
    MandatoryIeIncorrect,
    /// `RESOURCE_NOT_FOUND`: there is nothing to delete.
    ResourceNotFound,
    /// The function knows a newer request of the sender. The specification has this error only for
    /// sessions, as [`npcf::Error::LateOverlappingRequest`](super::npcf::Error::LateOverlappingRequest).
    LateOverlappingRequest,
}
