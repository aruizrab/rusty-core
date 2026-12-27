//! What the phones of a group send and receive.

use std::time::Duration;

use rusty_core_codec::{load::Burst, push::Push};
use rusty_core_types::PduSessionId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};

use crate::as_nanos;

/// A kind of device. Each has traffic of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Device {
    /// Mostly receives: about every 20 seconds, at random times, it sends 20 packets of 100
    /// octets and gets 100 of 1358.
    Smartphone,
    /// Rarely sends, and little: about once a minute, at random times, one packet of 100
    /// octets, and gets one of 60.
    Sensor,
    /// Sends video all the time: every second, it sends 100 packets of 1358 octets and gets 5
    /// of 60.
    Camera,
}

/// The traffic of a group: each phone sends bursts of packets, and may get some back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct GroupTraffic {
    /// Time from one burst of a phone to its next, on average if the times are random.
    #[serde(serialize_with = "as_nanos")]
    pub every: Duration,
    /// How regular the bursts are.
    pub timing: Timing,
    /// What a phone sends in a burst.
    pub uplink: Burst,
    /// What it gets back for each burst.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downlink: Option<Burst>,
    /// The chance in percent of each phone to send and get every packet. For the others, one
    /// message stands for each burst.
    pub real_percent: u8,
}

/// What the host sends to each phone of a group on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct GroupPush {
    /// The bursts, and how often they come.
    #[serde(serialize_with = "in_nanos")]
    pub push: Push,
    /// How regular they are.
    pub timing: Timing,
    /// The chance in percent of each phone to get every packet. For the others, one message
    /// stands for each burst.
    pub real_percent: u8,
}

/// What one phone tells a host to send on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct PushOrder {
    /// The data session to use.
    pub session: PduSessionId,
    /// The bursts, and how often they come.
    #[serde(serialize_with = "in_nanos")]
    pub push: Push,
    /// Decides the times if they are random.
    pub random: Option<u64>,
    /// Whether every packet is sent. Otherwise, one message stands for each burst.
    pub real: bool,
    /// Virtual time from which the host sends nothing.
    #[serde(serialize_with = "as_nanos")]
    pub until: Duration,
}

/// How regular bursts are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Timing {
    /// Each one after a random time, from zero up to twice `every`.
    #[default]
    Random,
    /// Always the time `every` apart.
    Steady,
}

/// What one phone exchanges with a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Traffic {
    /// The data session to use.
    pub session: PduSessionId,
    /// Time from one burst to the next, on average if the times are random.
    #[serde(serialize_with = "as_nanos")]
    pub every: Duration,
    /// How regular the bursts are.
    pub timing: Timing,
    /// What the phone sends in a burst.
    pub uplink: Burst,
    /// What it gets back for each burst.
    pub downlink: Option<Burst>,
    /// Whether every packet is sent. Otherwise, one message stands for each burst.
    pub real: bool,
    /// Virtual time from which the phone sends nothing.
    #[serde(serialize_with = "as_nanos")]
    pub until: Duration,
}

impl Device {
    /// What such a device sends if the file does not say it. These are simple examples of our
    /// own, not measurements.
    pub(crate) const fn traffic(self) -> GroupTraffic {
        let (every, timing, uplink, downlink) = match self {
            Self::Smartphone => (20, Timing::Random, burst(20, 100), burst(100, 1358)),
            Self::Sensor => (60, Timing::Random, burst(1, 100), burst(1, 60)),
            Self::Camera => (1, Timing::Steady, burst(100, 1358), burst(5, 60)),
        };
        GroupTraffic {
            every: Duration::from_secs(every),
            timing,
            uplink,
            downlink: Some(downlink),
            real_percent: 100,
        }
    }
}

fn in_nanos<S: Serializer>(push: &Push, serializer: S) -> Result<S::Ok, S::Error> {
    (push.burst(), push.every().as_nanos()).serialize(serializer)
}

const fn burst(packets: u16, octets: u16) -> Burst {
    match Burst::new(packets, octets) {
        Ok(burst) => burst,
        Err(_) => panic!("the numbers are within the limits"),
    }
}
