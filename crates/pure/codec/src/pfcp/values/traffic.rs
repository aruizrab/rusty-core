//! What packets look like, and limits for them (TS 29.244 §8.2).

use alloc::{borrow::ToOwned, string::String, vec::Vec};
use core::time::Duration;

use oxirush_pfcp as wire;
use rusty_core_types::Qfi;
use serde::{Deserialize, Serialize};

use super::first;
use crate::{
    gtpu::PagingPolicyIndicator,
    pfcp::{
        EncodeError,
        element::{Element, Fault, Notes, Value},
    },
};

/// Packets of one service (TS 29.244 §8.2.5). At least one field is needed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SdfFilter {
    /// Addresses, protocol and ports as an IP filter rule, such as
    /// `permit out ip from any to assigned`.
    pub flow_description: Option<String>,
    /// Type of service or traffic class, and its mask.
    pub traffic_class: Option<u16>,
    /// Security parameter index of `IPsec`.
    pub security_parameter_index: Option<u32>,
    /// Flow label of IPv6, a number of 20 bits.
    pub flow_label: Option<u32>,
    /// Number of the filter, so that another rule can refer to it.
    pub id: Option<u32>,
}

impl Value for SdfFilter {
    type Wire = wire::SdfFilter;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        let flow_description = match &wire.flow_description {
            Some(text) => Some(core::str::from_utf8(&text.0).ok()?.to_owned()),
            None => None,
        };
        let filter = Self {
            flow_description,
            traffic_class: wire.tos_traffic_class,
            security_parameter_index: wire.security_parameter_index,
            flow_label: wire.flow_label.map(|label| label.0 & 0xF_FFFF),
            id: wire.sdf_filter_id,
        };
        (filter != Self::default()).then_some(filter)
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        if *self == Self::default() || self.flow_label.is_some_and(|label| label > 0xF_FFFF) {
            return None;
        }
        let text = self.flow_description.as_ref();
        Some(wire::SdfFilter {
            fd: text.is_some(),
            ttc: self.traffic_class.is_some(),
            spi: self.security_parameter_index.is_some(),
            fl: self.flow_label.is_some(),
            bid: self.id.is_some(),
            flow_description: text.map(|text| wire::TextLv16(text.as_bytes().into())),
            tos_traffic_class: self.traffic_class,
            security_parameter_index: self.security_parameter_index,
            flow_label: self.flow_label.map(wire::U24),
            sdf_filter_id: self.id,
            ..Default::default()
        })
    }
}

/// Whether packets may pass, for each direction (TS 29.244 §8.2.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GateStatus {
    /// Whether packets from the phone may pass.
    pub uplink_open: bool,
    /// Whether packets to the phone may pass.
    pub downlink_open: bool,
}

impl Element for GateStatus {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let [octet] = first(octets, notes)?;
        let (uplink, downlink) = (octet >> 2 & 3, octet & 3);
        // 0 is open, and every other number closed.
        let gates = Self {
            uplink_open: uplink == 0,
            downlink_open: downlink == 0,
        };
        if gates.octet() != octet {
            notes.incomplete();
        }
        Ok(gates)
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        to.push(self.octet());
        Ok(())
    }
}

impl GateStatus {
    fn octet(self) -> u8 {
        u8::from(!self.uplink_open) << 2 | u8::from(!self.downlink_open)
    }
}

/// Limits of a bit rate in kilobits per second, numbers of 40 bits (TS 29.244 §8.2.8
/// and §8.2.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BitRates {
    /// For packets from the phone.
    pub uplink: u64,
    /// For packets to the phone.
    pub downlink: u64,
}

impl Element for BitRates {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let octets: [u8; 10] = first(octets, notes)?;
        let (uplink, downlink) = octets.split_at(5);
        let number = |octets: &[u8]| octets.iter().fold(0, |n, octet| n << 8 | u64::from(*octet));
        Ok(Self {
            uplink: number(uplink),
            downlink: number(downlink),
        })
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        for rate in [self.uplink, self.downlink] {
            let [0, 0, 0, octets @ ..] = rate.to_be_bytes() else {
                return Err(EncodeError::Invalid("value"));
            };
            to.extend(octets);
        }
        Ok(())
    }
}

impl Element for Qfi {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let [octet] = first(octets, notes)?;
        if octet > 63 {
            notes.incomplete();
        }
        Self::new(octet & 0x3F).map_err(|_| Fault::Value)
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        to.push(self.get());
        Ok(())
    }
}

impl Element for PagingPolicyIndicator {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let [octet] = first(octets, notes)?;
        if octet > 7 {
            notes.incomplete();
        }
        Self::new(octet & 7).ok_or(Fault::Value)
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        to.push(self.get());
        Ok(())
    }
}

/// A single flag in the lowest bit.
impl Element for bool {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let [octet] = first(octets, notes)?;
        if octet > 1 {
            notes.incomplete();
        }
        Ok(octet & 1 == 1)
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        to.push((*self).into());
        Ok(())
    }
}

/// A time as a number of units (TS 29.244 §8.2.29 and §8.2.78).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum Timer {
    /// Up to 31 times 2 seconds.
    TwoSeconds(u8),
    /// Up to 31 minutes.
    Minutes(u8),
    /// Up to 31 times 10 minutes.
    TenMinutes(u8),
    /// Up to 31 hours.
    Hours(u8),
    /// Up to 31 times 10 hours.
    TenHours(u8),
    /// Without an end.
    Infinite,
}

impl Element for Timer {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let [octet] = first(octets, notes)?;
        let count = octet & 0x1F;
        let timer = match octet >> 5 {
            0 => Self::TwoSeconds(count),
            2 => Self::TenMinutes(count),
            3 => Self::Hours(count),
            4 => Self::TenHours(count),
            7 => Self::Infinite,
            // Units without a meaning count as minutes.
            _ => Self::Minutes(count),
        };
        if timer.octet() != Some(octet) {
            notes.incomplete();
        }
        Ok(timer)
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        to.push(self.octet().ok_or(EncodeError::Invalid("value"))?);
        Ok(())
    }
}

impl Timer {
    /// The shortest that lasts at least this long.
    #[must_use]
    pub fn at_least(time: Duration) -> Self {
        let seconds = time.as_secs();
        let seconds = seconds.saturating_add(u64::from(time.subsec_nanos() > 0));
        // The number has five bits.
        let count = |unit| {
            let count = u8::try_from(seconds.div_ceil(unit)).ok();
            count.filter(|&count| count < 32)
        };
        let short = count(2).map(Self::TwoSeconds);
        let short = short.or_else(|| count(60).map(Self::Minutes));
        let long = || count(600).map(Self::TenMinutes);
        let longer = || count(3600).map(Self::Hours);
        let longest = || count(36_000).map(Self::TenHours);
        let timer = short.or_else(long).or_else(longer).or_else(longest);
        timer.unwrap_or(Self::Infinite)
    }

    /// `None` if it has no end.
    #[must_use]
    pub fn duration(self) -> Option<Duration> {
        let (unit, count) = match self {
            Self::TwoSeconds(count) => (2, count),
            Self::Minutes(count) => (60, count),
            Self::TenMinutes(count) => (600, count),
            Self::Hours(count) => (3600, count),
            Self::TenHours(count) => (36_000, count),
            Self::Infinite => return None,
        };
        Some(Duration::from_secs(unit * u64::from(count)))
    }

    fn octet(self) -> Option<u8> {
        let (unit, count) = match self {
            Self::TwoSeconds(count) => (0, count),
            Self::Minutes(count) => (1, count),
            Self::TenMinutes(count) => (2, count),
            Self::Hours(count) => (3, count),
            Self::TenHours(count) => (4, count),
            Self::Infinite => (7, 0),
        };
        (count < 32).then_some(unit << 5 | count)
    }
}

/// A differentiated services code point, 0 to 63. PFCP sends it as the upper bits of a
/// ToS/Traffic Class octet with the mask 0xFC (TS 29.244 §8.2.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dscp(pub u8);

impl Value for Dscp {
    type Wire = wire::TransportLevelMarking;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        let [traffic_class, mask] = wire.value.to_be_bytes();
        (mask == 0xFC).then_some(Self(traffic_class >> 2))
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        let value = u16::from_be_bytes([self.0 << 2, 0xFC]);
        (self.0 < 64).then_some(Self::Wire {
            value,
            extra: wire::Octets::default(),
        })
    }
}

/// The first packet that arrived for a phone without a connection
/// (TS 29.244 §8.2.27).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct DownlinkDataServiceInformation {
    /// Code point for differentiated services in the packet, from 0 to 63. It can
    /// decide how to page for it.
    pub code_point: Option<u8>,
    /// Flow of the packet.
    pub qfi: Option<Qfi>,
}

impl Value for DownlinkDataServiceInformation {
    type Wire = wire::DownlinkDataServiceInformation;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        Some(Self {
            code_point: wire
                .paging_policy_indication
                .as_ref()
                .map(|bits| bits.value.0),
            qfi: match &wire.qfi {
                Some(bits) => Some(Qfi::new(bits.value.0).ok()?),
                None => None,
            },
        })
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        if self.code_point.is_some_and(|point| point > 63) {
            return None;
        }
        let field = |number| wire::SixBits {
            value: wire::Number(number),
            spare: 0,
        };
        Some(wire::DownlinkDataServiceInformation {
            ppi: self.code_point.is_some(),
            qfii: self.qfi.is_some(),
            paging_policy_indication: self.code_point.map(field),
            qfi: self.qfi.map(|qfi| field(qfi.get())),
            ..Default::default()
        })
    }
}
