//! `N5g-eir_EquipmentIdentityCheck`, with which the AMF asks the equipment identity register
//! whether a device may use the network (TS 29.511 §5.2).

use rusty_core_node::HideKeys;
use rusty_core_types::{Imeisv, Supi};
use serde::{Deserialize, Serialize};

use super::{Operation, Request, Response, ResponseTo};

/// A message of this service, in either direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Asks about a device.
    CheckEquipmentIdentity(Request<CheckEquipmentIdentity>),
    /// Answers [`Message::CheckEquipmentIdentity`].
    CheckEquipmentIdentityResponse(ResponseTo<CheckEquipmentIdentity>),
}

tells_overload! {
    answers: CheckEquipmentIdentityResponse;
    others: CheckEquipmentIdentity;
}

impl HideKeys for Message {
    /// These messages carry no keys.
    fn without_keys(&self) -> Self {
        // Without `..`, so that a new field has to be considered here.
        match self {
            Self::CheckEquipmentIdentity(Request {
                id: _,
                operation: CheckEquipmentIdentity { pei: _, supi: _ },
            })
            | Self::CheckEquipmentIdentityResponse(Response {
                id: _,
                overload: _,
                result: Ok(EquipmentStatus::Permitted | EquipmentStatus::Prohibited) | Err(_),
            }) => self.clone(),
        }
    }
}

/// Asks whether a subscriber may use a device: `GET /equipment-status` (TS 29.511 §5.2.2.2.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckEquipmentIdentity {
    /// The device.
    pub pei: Imeisv,
    /// The subscriber who uses it.
    pub supi: Supi,
}

impl Operation for CheckEquipmentIdentity {
    type Output = EquipmentStatus;
    type Error = Error;
}

/// What the register says about a device, `EquipmentStatus` (TS 29.511 §6.1.4.3.3). It has no
/// value here for devices that are only watched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EquipmentStatus {
    /// `WHITELISTED`: it may be used.
    Permitted,
    /// `BLACKLISTED`: it may not be used, for example because it was stolen.
    Prohibited,
}

/// Why the register gives no answer. The one here knows about every device, so it always does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {}
