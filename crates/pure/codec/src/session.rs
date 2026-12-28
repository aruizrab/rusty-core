//! What describes a data session, whichever protocol says it: what kind it is, how
//! much it may send, and how its traffic is treated.
//!
//! [`nas::sm`](crate::nas::sm), [`ngap`](crate::ngap) and [`sbi`](crate::sbi) use
//! these types, so that the SMF can pass a value from one to the other.

use core::{fmt, num::NonZeroU64};

use serde::{Deserialize, Serialize};

/// What a data session carries (TS 24.501 §9.11.4.11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SessionType {
    /// IPv4 packets.
    Ipv4,
    /// IPv6 packets.
    Ipv6,
    /// Packets of both.
    Ipv4v6,
    /// Ethernet frames.
    Ethernet,
    /// Data that the network does not look into.
    Unstructured,
}

/// What happens to a data session when the phone moves far away
/// (TS 23.501 §5.6.9.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SscMode {
    /// 1: the session and its address stay.
    Mode1,
    /// 2: the network may release the session and ask for a new one.
    Mode2,
    /// 3: the network may ask for a new session before it releases the old one.
    Mode3,
}

/// A rate in bits per second, at most 4 Tbit/s, which is the most that NGAP
/// can say (TS 38.413 §9.3.1.4).
///
/// It holds one more than the rate, so that an `Option` of it takes no more memory. There is one for
/// each phone.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct BitRate(NonZeroU64);

impl fmt::Debug for BitRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("BitRate").field(&self.get()).finish()
    }
}

impl BitRate {
    /// The highest rate.
    pub const MAX: Self = Self(NonZeroU64::MIN.saturating_add(4_000_000_000_000));

    /// A rate in bits per second, or `None` if it is above [`Self::MAX`].
    #[must_use]
    pub const fn new(bits_per_second: u64) -> Option<Self> {
        if bits_per_second > Self::MAX.get() {
            return None;
        }
        Some(Self(NonZeroU64::MIN.saturating_add(bits_per_second)))
    }

    /// The rate in bits per second.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get() - 1
    }
}

/// The value does not fit the type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidValue {
    pub(crate) expected: &'static str,
}

impl InvalidValue {
    pub(crate) const fn expected(what: &'static str) -> Self {
        Self { expected: what }
    }
}

impl core::fmt::Display for InvalidValue {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "expected {}", self.expected)
    }
}

impl core::error::Error for InvalidValue {}

impl TryFrom<u64> for BitRate {
    type Error = InvalidValue;

    fn try_from(bits_per_second: u64) -> Result<Self, InvalidValue> {
        Self::new(bits_per_second).ok_or(InvalidValue {
            expected: "at most 4000000000000 bits per second",
        })
    }
}

impl From<BitRate> for u64 {
    fn from(rate: BitRate) -> Self {
        rate.get()
    }
}

/// The most that the flows without a guaranteed rate may use together, in each
/// direction. A session has one, and so has a phone (TS 38.413 §9.3.1.102, §9.3.1.58).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Ambr {
    /// To the phone.
    pub downlink: BitRate,
    /// From the phone.
    pub uplink: BitRate,
}

/// What a flow with a guaranteed rate may send, in each direction (TS 23.501 §5.7.2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FlowRates {
    /// What the network promises to the phone, if there is that much to send.
    pub guaranteed_downlink: BitRate,
    /// The same from the phone.
    pub guaranteed_uplink: BitRate,
    /// The most that the flow may carry to the phone.
    pub maximum_downlink: BitRate,
    /// The same from the phone.
    pub maximum_uplink: BitRate,
}

/// Number that stands for how traffic is treated, from 1 to 254
/// (TS 38.413 §9.3.1.28). NAS reserves 0 and 255 (TS 24.501 §9.11.4.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct FiveQi(u8);

impl FiveQi {
    /// The number, or `None` if it is 0 or 255.
    #[must_use]
    pub const fn new(number: u8) -> Option<Self> {
        if number == 0 || number == 255 {
            return None;
        }
        Some(Self(number))
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    /// Whether flows with this number have a guaranteed rate, also those that are
    /// critical about delay (TS 23.501 table 5.7.4-1). Always `false` for a number that
    /// is not in the table, because only the operator knows what it stands for.
    #[must_use]
    pub const fn has_guaranteed_rate(self) -> bool {
        matches!(self.0, 1..=4 | 65..=67 | 71..=76 | 82..=90)
    }

    /// Whether flows with this number never have a guaranteed rate (same table). `false` for a
    /// number that is not in the table: such a flow has a guaranteed rate if it comes with one.
    #[must_use]
    pub const fn has_no_guaranteed_rate(self) -> bool {
        matches!(self.0, 5..=10 | 69 | 70 | 79 | 80)
    }
}

impl TryFrom<u8> for FiveQi {
    type Error = InvalidValue;

    fn try_from(number: u8) -> Result<Self, InvalidValue> {
        Self::new(number).ok_or(InvalidValue {
            expected: "a 5QI from 1 to 254",
        })
    }
}

impl From<FiveQi> for u8 {
    fn from(five_qi: FiveQi) -> Self {
        five_qi.0
    }
}

/// Which flow gets resources when there are not enough, ARP
/// (TS 38.413 §9.3.1.19).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Arp {
    /// How important the flow is.
    pub priority: ArpPriority,
    /// Whether it may take resources from less important flows.
    pub may_preempt: bool,
    /// Whether more important flows may take its resources.
    pub preemptable: bool,
}

/// Importance of a flow, from 1, the highest, to 15.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct ArpPriority(u8);

impl ArpPriority {
    /// The level, or `None` if it is not from 1 to 15.
    #[must_use]
    pub const fn new(level: u8) -> Option<Self> {
        if level == 0 || level > 15 {
            return None;
        }
        Some(Self(level))
    }

    /// The level.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for ArpPriority {
    type Error = InvalidValue;

    fn try_from(level: u8) -> Result<Self, InvalidValue> {
        Self::new(level).ok_or(InvalidValue {
            expected: "a priority from 1 to 15",
        })
    }
}

impl From<ArpPriority> for u8 {
    fn from(priority: ArpPriority) -> Self {
        priority.0
    }
}
