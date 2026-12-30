//! The information elements of the messages (TS 24.501 §9.11.4).

use core::net::Ipv4Addr;

use oxirush_nas::nas_5gs as wire;
use serde::{Deserialize, Serialize};

use super::{EncodeError, Fault};
use crate::{
    nas::{Timer, convert::same},
    session::{Ambr, BitRate, InvalidValue, SessionType, SscMode},
};

/// Tells apart the procedures that a phone starts, from 1 to 254
/// (TS 24.007 §11.2.3.1a).
///
/// Where a message has an `Option` of it, `None` is the number 0, which says that
/// the network started the procedure. 255 is reserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Transaction(u8);

impl Transaction {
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
}

impl TryFrom<u8> for Transaction {
    type Error = InvalidValue;

    fn try_from(number: u8) -> Result<Self, InvalidValue> {
        Self::new(number).ok_or(InvalidValue::expected("a transaction from 1 to 254"))
    }
}

impl From<Transaction> for u8 {
    fn from(transaction: Transaction) -> Self {
        transaction.0
    }
}

/// How fast a phone can check the integrity of user traffic, in one direction
/// (TS 24.501 §9.11.4.7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IntegrityRate {
    /// 64 kbit/s. A receiver also takes any unknown value for this one.
    Kbps64,
    /// The value that the specification calls NULL.
    Null,
    /// As fast as it can send or receive.
    #[default]
    Full,
}

same!(IntegrityRate, wire::MaxDataRate, rate_to_wire, rate_from_wire:
    Kbps64 = Kbps64, Null = Null, Full = FullRate);

/// How fast a phone can check the integrity of user traffic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct IntegrityRates {
    /// From the phone.
    pub uplink: IntegrityRate,
    /// To the phone.
    pub downlink: IntegrityRate,
}

pub(super) fn rates_from_wire(rates: wire::IntegrityProtectionMaximumDataRate) -> IntegrityRates {
    let rate = |rate: Option<wire::MaxDataRate>| {
        (rate.and_then(rate_from_wire)).unwrap_or(IntegrityRate::Kbps64)
    };
    IntegrityRates {
        uplink: rate(rates.ul()),
        downlink: rate(rates.dl()),
    }
}

pub(super) fn rates_to_wire(rates: IntegrityRates) -> wire::IntegrityProtectionMaximumDataRate {
    wire::IntegrityProtectionMaximumDataRate::from_rates(
        rate_to_wire(rates.uplink),
        rate_to_wire(rates.downlink),
    )
}

same!(SessionType, wire::PduSessionTypeValue, session_type_value, session_type:
    Ipv4 = Ipv4, Ipv6 = Ipv6, Ipv4v6 = Ipv4v6, Ethernet = Ethernet,
    Unstructured = Unstructured);

/// Reads a type. Of the values that are not in use, some stand for another one and
/// the rest is `None`.
pub(super) fn session_type_from_wire(value: wire::PduSessionType) -> Option<SessionType> {
    session_type(value.session_type().effective())
}

pub(super) fn session_type_to_wire(value: SessionType) -> wire::PduSessionType {
    wire::PduSessionType::from_session_type(session_type_value(value))
}

same!(SscMode, wire::SscModeValue, ssc_mode_value, ssc_mode:
    Mode1 = Ssc1, Mode2 = Ssc2, Mode3 = Ssc3);

/// Reads a mode, with values that are not in use as in [`session_type_from_wire`].
pub(super) fn ssc_mode_from_wire(value: wire::SscMode) -> Option<SscMode> {
    ssc_mode(value.mode().effective())
}

pub(super) fn ssc_mode_to_wire(value: SscMode) -> wire::SscMode {
    wire::SscMode::from_mode(ssc_mode_value(value))
}

/// The modes that a subscription allows, for a phone that asked for another one
/// (TS 24.501 §9.11.4.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SscModes {
    /// Whether it allows [`SscMode::Mode1`].
    pub mode_1: bool,
    /// Whether it allows [`SscMode::Mode2`].
    pub mode_2: bool,
    /// Whether it allows [`SscMode::Mode3`].
    pub mode_3: bool,
}

pub(super) fn ssc_modes_from_wire(modes: wire::AllowedSscMode) -> SscModes {
    SscModes {
        mode_1: modes.ssc1(),
        mode_2: modes.ssc2(),
        mode_3: modes.ssc3(),
    }
}

pub(super) fn ssc_modes_to_wire(modes: SscModes) -> wire::AllowedSscMode {
    wire::AllowedSscMode::from_modes(modes.mode_1, modes.mode_2, modes.mode_3)
}

/// The address of a phone in a data session (TS 24.501 §9.11.4.10).
///
/// Of an IPv6 address it only has the lower half, from which the phone makes a
/// link-local address. The upper half comes later, in a router advertisement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PduAddress {
    /// An IPv4 address.
    V4(Ipv4Addr),
    /// The interface identifier of an IPv6 address.
    V6([u8; 8]),
    /// Both.
    V4v6(Ipv4Addr, [u8; 8]),
}

pub(super) fn address_from_wire(address: &wire::PduAddress) -> Option<PduAddress> {
    let v4 = address.ipv4().map(Ipv4Addr::from);
    let v6 = address.ipv6_interface_id();
    match address.address_type()? {
        wire::PduAddressTypeValue::Ipv4 => v4.map(PduAddress::V4),
        wire::PduAddressTypeValue::Ipv6 => v6.map(PduAddress::V6),
        wire::PduAddressTypeValue::Ipv4v6 => Some(PduAddress::V4v6(v4?, v6?)),
        _ => None,
    }
}

pub(super) fn address_to_wire(address: PduAddress) -> wire::PduAddress {
    match address {
        PduAddress::V4(v4) => wire::PduAddress::from_ipv4(v4.octets()),
        PduAddress::V6(v6) => wire::PduAddress::from_ipv6_iid(v6),
        PduAddress::V4v6(v4, v6) => wire::PduAddress::from_ipv4v6(v6, v4.octets()),
    }
}

/// Reads a rate, of which `None` says that it does not even fit in 64 bits. NAS can say much more
/// than [`BitRate::MAX`], which then stands for it.
pub(super) fn rate_from_kbps(kbps: Option<u64>) -> BitRate {
    (kbps.and_then(|kbps| kbps.checked_mul(1000)))
        .and_then(BitRate::new)
        .unwrap_or(BitRate::MAX)
}

/// `None` if NAS cannot say the rate, because it is no multiple of 1 kbit/s.
pub(super) const fn rate_to_kbps(rate: BitRate) -> Option<u64> {
    let rate = rate.get();
    if rate.is_multiple_of(1000) {
        Some(rate / 1000)
    } else {
        None
    }
}

/// Reads the rates of a session.
pub(super) fn ambr_from_wire(ambr: &wire::SessionAmbr) -> Result<Ambr, Fault> {
    if ambr.value.len() < 6 {
        return Err(Fault::InvalidMandatory);
    }
    Ok(Ambr {
        downlink: rate_from_kbps(ambr.downlink_kbps()),
        uplink: rate_from_kbps(ambr.uplink_kbps()),
    })
}

pub(super) fn ambr_to_wire(ambr: Ambr) -> Result<wire::SessionAmbr, EncodeError> {
    (rate_to_kbps(ambr.downlink).zip(rate_to_kbps(ambr.uplink)))
        .and_then(|(down, up)| wire::SessionAmbr::from_kbps(down, up).ok())
        .ok_or(EncodeError::Invalid("ambr"))
}

/// Reads how long a phone waits before it tries again. The unit of 320 hours, which
/// this timer does not have (TS 24.008 table 10.5.163a), counts as absent.
pub(in crate::nas) fn back_off_from_wire(timer: &wire::GprsTimer3) -> Option<Timer> {
    if timer.is_deactivated() {
        return Some(Timer::Deactivated);
    }
    timer.to_seconds().map(Timer::Seconds)
}

pub(in crate::nas) fn back_off_to_wire(timer: Timer) -> Result<wire::GprsTimer3, EncodeError> {
    match timer {
        Timer::Deactivated => Ok(wire::GprsTimer3::deactivated()),
        Timer::Seconds(seconds) => {
            wire::GprsTimer3::from_seconds(seconds).map_err(|_| EncodeError::Invalid("back_off"))
        }
    }
}
