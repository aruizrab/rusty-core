//! Faults that a run injects on purpose.

use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Name, as_nanos};

/// Something that goes wrong on purpose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Fault {
    /// When it happens, or begins, as time since the start of the run.
    #[serde(serialize_with = "as_nanos")]
    pub at: Duration,
    /// What goes wrong.
    #[serde(rename = "do")]
    pub kind: FaultKind,
}

/// What a fault does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind {
    /// It strikes messages between nodes.
    Messages(MessageFault),
    /// A core function or gNB loses its state and starts again.
    Restart(Name),
    /// The N2 association of this gNB is lost.
    Disconnect(Name),
}

/// A fault that strikes messages.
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
    /// When it stops striking, as time since the start of the run.
    #[serde(serialize_with = "as_nanos")]
    pub until: Duration,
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
    /// Between a gNB and the UPF.
    N3,
    /// Between two gNBs.
    Xn,
    /// Between the SMF and the UPF.
    N4,
    /// Between the UPF and the data network.
    N6,
    /// Between the AMF, AUSF, UDM, SMF, NSSF and PCF.
    Sbi,
}

/// The name of the NSSF, which is only there if the network has one.
pub(crate) const NSSF: &str = "nssf";
/// The name of the PCF, which is only there if the network has one.
pub(crate) const PCF: &str = "pcf";
/// The names of the nodes that every run has, besides those in the file.
pub(crate) const FUNCTIONS: [&str; 5] = ["amf", "ausf", "udm", "smf", "upf"];
pub(crate) const DATA_NETWORK: &str = "internet";
/// It sends the steps, and is no function either.
pub(crate) const TIMELINE: &str = "timeline";
