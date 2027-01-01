//! What steps can do to messages between nodes.

use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Name, as_nanos};

/// What a step does to messages from its beginning to its end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct MessageFault {
    /// What happens to each message.
    pub effect: MessageEffect,
    /// The interface that it is on.
    pub interface: FaultInterface,
    /// The node that sends the message. Any if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Name>,
    /// The node that should get it. Any if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Name>,
    /// The node at one end, whether it sends the message or should get it. Any if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<Name>,
    /// The chance of each message, in percent.
    pub chance: u8,
    /// How many messages it lets pass that it would strike otherwise, before it strikes the first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip: Option<u32>,
    /// The most messages that it strikes. All if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

/// What a fault does to a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageEffect {
    /// It does not arrive.
    Drop,
    /// It arrives this much later.
    Delay(#[serde(serialize_with = "as_nanos")] Duration),
    /// A random part of it is different when it arrives.
    Change,
    /// It arrives twice, the second time this much later.
    Duplicate(#[serde(serialize_with = "as_nanos")] Duration),
}

/// Where a fault strikes messages.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum FaultInterface {
    /// Between a phone and its gNB: signaling, packets, and the connection itself.
    Radio,
    /// Between a gNB and the AMF.
    N2,
    /// Between a gNB and a UPF.
    N3,
    /// Between two gNBs.
    Xn,
    /// Between the SMF and a UPF.
    N4,
    /// Between a UPF and a server in the data network.
    N6,
    /// Between the AMF, AUSF, UDM, SMF, NSSF, PCF and 5G-EIR.
    Sbi,
}

/// The name of the NSSF, which is only there if the network has one.
pub(crate) const NSSF: &str = "nssf";
/// The name of the PCF, which is only there if the network has one.
pub(crate) const PCF: &str = "pcf";
/// The name of the equipment identity register, which is only there if the network has one.
pub(crate) const EIR: &str = "eir";
/// The names of the functions that every run has once.
pub(crate) const FUNCTIONS: [&str; 4] = ["amf", "ausf", "udm", "smf"];
/// The name of the UPF if the file lists none.
pub(crate) const UPF: &str = "upf";
/// The server that every run has, in the center of the data network.
pub(crate) const DATA_NETWORK: &str = "internet";
