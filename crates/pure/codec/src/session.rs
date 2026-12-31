//! What describes a data session, whichever protocol says it: what kind it is, how
//! much it may send, and how its traffic is treated.
//!
//! [`nas::sm`](crate::nas::sm), [`ngap`](crate::ngap) and [`sbi`](crate::sbi) use
//! these types, so that the SMF can pass a value from one to the other.

use alloc::{
    borrow::ToOwned,
    boxed::Box,
    format,
    string::{String, ToString},
};
use core::{fmt, net::Ipv4Addr, num::NonZeroU64};

use rusty_core_types::Snssai;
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

/// The most that all flows of a phone in one slice may use together (UE-Slice-MBR, TS 23.501 §5.7.2.6). Unlike
/// [`Ambr`] elsewhere, that includes the flows with a guaranteed rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SliceRate {
    /// The slice.
    pub slice: Snssai,
    /// The most in each direction.
    pub most: Ambr,
}

/// The highest rates of a phone in those of its slices that have one. It is never empty.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SliceRates(pub(crate) Box<[SliceRate]>);

impl SliceRates {
    /// The most of them that fit into one message to a gNB (TS 38.413 §9.3.1.231, TS 38.423 §9.2.3.167).
    pub(crate) const MOST: usize = 8;

    /// `None` if there are none.
    #[must_use]
    pub fn new(rates: impl IntoIterator<Item = SliceRate>) -> Option<Self> {
        let rates: Box<[_]> = rates.into_iter().collect();
        (!rates.is_empty()).then_some(Self(rates))
    }

    /// All of them.
    pub fn iter(&self) -> impl Iterator<Item = &SliceRate> {
        self.0.iter()
    }

    /// Those for a gNB. If they don't all fit into one message, it is those of these slices, and as many of the
    /// others as there is room for.
    #[must_use]
    pub fn for_gnb(&self, allowed: &[Snssai]) -> Option<Self> {
        let is_allowed = |rate: &&SliceRate| allowed.contains(&rate.slice);
        let others = self.iter().filter(|rate| !is_allowed(rate));
        let all = self.iter().filter(is_allowed).chain(others);
        Self::new(all.copied().take(Self::MOST))
    }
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

impl FlowRates {
    /// Whether these guarantee at least as much as the others, in both directions.
    #[must_use]
    pub fn guarantee(self, others: Self) -> bool {
        self.guaranteed_downlink >= others.guaranteed_downlink
            && self.guaranteed_uplink >= others.guaranteed_uplink
    }
}

/// Says which packets of a session with IPv4 belong together, for example those of one app: all of
/// the values that are there have to fit, in both directions. That is what the filters of 3GPP have in
/// common, which are text for the UPF and octets for the phone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PacketsOf {
    /// The protocol, such as 17 for UDP.
    pub protocol: Option<u8>,
    /// The address of the host.
    pub remote: Option<Ipv4Addr>,
    /// The port of the host. Only for a protocol with ports.
    pub remote_port: Option<u16>,
    /// The port of the phone. The same holds for it.
    pub phone_port: Option<u16>,
}

impl PacketsOf {
    /// The description of these packets on their way to the phone, as an `IPFilterRule` (TS 29.212
    /// §5.4.2). It holds for the other direction too, with both ends swapped.
    #[must_use]
    pub fn description(&self) -> String {
        let protocol = self.protocol.map(|protocol| protocol.to_string());
        let protocol = protocol.unwrap_or_else(|| "ip".to_owned());
        let remote = self.remote.map(|remote| remote.to_string());
        let remote = remote.unwrap_or_else(|| "any".to_owned());
        let port = |port: Option<u16>| port.map_or_default(|port| format!(" {port}"));
        let (from, to) = (port(self.remote_port), port(self.phone_port));
        format!("permit out {protocol} from {remote}{from} to assigned{to}")
    }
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

    /// The default priority level of this number (same table), or the last one of all if it is not in the
    /// table.
    #[must_use]
    pub const fn priority_level(self) -> PriorityLevel {
        PriorityLevel(match self.0 {
            1 | 66 => 20,
            2 => 40,
            3 => 30,
            4 => 50,
            5 => 10,
            6 => 60,
            7 => 70,
            8 => 80,
            9 | 10 => 90,
            65 => 7,
            67 => 15,
            69 => 5,
            70 => 55,
            71..=74 | 76 => 56,
            79 => 65,
            80 => 68,
            82 => 19,
            83 => 22,
            84 => 24,
            85 => 21,
            86 => 18,
            87..=90 => 25,
            _ => 127,
        })
    }
}

/// Which flow goes first when there is not enough for all, from 1, the first, to 127 (TS 23.501 §5.7.3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct PriorityLevel(u8);

impl PriorityLevel {
    /// The level, or `None` if it is not from 1 to 127.
    #[must_use]
    pub const fn new(level: u8) -> Option<Self> {
        if level == 0 || level > 127 {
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

impl TryFrom<u8> for PriorityLevel {
    type Error = InvalidValue;

    fn try_from(level: u8) -> Result<Self, InvalidValue> {
        Self::new(level).ok_or(InvalidValue {
            expected: "a priority level from 1 to 127",
        })
    }
}

impl From<PriorityLevel> for u8 {
    fn from(level: PriorityLevel) -> Self {
        level.0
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

/// Whether the radio has to protect the packets of a data session in one way (TS 23.501 §5.10.3).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Protection {
    /// It has to. A gNB that cannot do it refuses the session.
    #[default]
    Required,
    /// It should. A gNB that cannot do it says so.
    Preferred,
    /// It must not.
    NotNeeded,
}

/// How fast a phone can check the integrity of its packets, in one direction (TS 38.413
/// §9.3.1.103).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CheckedRate {
    /// 64 kbit/s.
    Kbps64,
    /// As fast as it can send or receive.
    #[default]
    Full,
}

/// [`CheckedRate`] in both directions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CheckedRates {
    /// From the phone.
    pub uplink: CheckedRate,
    /// To the phone.
    pub downlink: CheckedRate,
}

/// How the packets of a data session have to be protected on the radio. By default, in both ways.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrafficProtection {
    /// Whether nobody can change them.
    pub integrity: Protection,
    /// Whether nobody can read them.
    pub ciphering: Protection,
}

/// What the SMF tells a gNB about the protection of a data session (TS 33.501 §6.6.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SecurityPolicy {
    /// What it wants.
    pub wanted: TrafficProtection,
    /// How fast the phone can check that nobody changed its packets. The SMF says it unless nobody
    /// has to.
    pub rates: Option<CheckedRates>,
}

/// How a gNB protects the packets of a data session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Protected {
    /// Whether nobody can change them.
    pub integrity: bool,
    /// Whether nobody can read them.
    pub ciphering: bool,
}

impl TrafficProtection {
    /// Whether a gNB that protects the packets like this may serve the session: nothing that is
    /// [`Protection::Required`] is missing.
    #[must_use]
    pub const fn accepts(self, protected: Protected) -> bool {
        (protected.integrity || !matches!(self.integrity, Protection::Required))
            && (protected.ciphering || !matches!(self.ciphering, Protection::Required))
    }

    /// Whether nothing that is [`Protection::Preferred`] is missing either.
    #[must_use]
    pub const fn is_fulfilled_by(self, protected: Protected) -> bool {
        (protected.integrity || matches!(self.integrity, Protection::NotNeeded))
            && (protected.ciphering || matches!(self.ciphering, Protection::NotNeeded))
    }

    /// Whether something is [`Protection::Preferred`], so that a gNB has to say what it does (TS 38.413
    /// §8.2.1.2).
    #[must_use]
    pub const fn asks_for_report(self) -> bool {
        matches!(self.integrity, Protection::Preferred)
            || matches!(self.ciphering, Protection::Preferred)
    }
}
