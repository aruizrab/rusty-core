//! What nodes tell each other about the flow of a packet (TS 38.415 §5.5).

use alloc::vec::Vec;

use rusty_core_types::Qfi;

use super::{EncodeError, take};

/// Which way to page for a packet (TS 38.415 §5.5.3.7), from 0 to 7.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(try_from = "u8", into = "u8")]
pub struct PagingPolicyIndicator(u8);

impl TryFrom<u8> for PagingPolicyIndicator {
    type Error = &'static str;

    fn try_from(number: u8) -> Result<Self, Self::Error> {
        Self::new(number).ok_or("a paging policy indicator is from 0 to 7")
    }
}

impl From<PagingPolicyIndicator> for u8 {
    fn from(indicator: PagingPolicyIndicator) -> Self {
        indicator.0
    }
}

impl PagingPolicyIndicator {
    /// `None` if the number is above 7.
    #[must_use]
    pub const fn new(number: u8) -> Option<Self> {
        if number > 7 {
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

/// The PDU Session Container, an extension header (TS 29.281 §5.2.2.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PduSessionContainer {
    /// Of a packet on its way to the phone.
    Downlink(Downlink),
    /// Of a packet that comes from the phone.
    Uplink(Uplink),
}

/// About a packet on its way to the phone (TS 38.415 §5.5.2.1). Times are 64-bit
/// timestamps as in NTP (IETF RFC 5905 §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Downlink {
    /// The flow.
    pub qfi: Qfi,
    /// Whether the phone derives rules for the other direction from the packet.
    pub reflective: bool,
    /// Which way to page for the packet.
    pub paging_policy: Option<PagingPolicyIndicator>,
    /// When the packet was sent, to measure delays.
    pub sent: Option<u64>,
    /// Number of the packet in its flow, of 24 bits.
    pub sequence: Option<u32>,
    /// Number of the packet in its flow of a multicast session.
    pub multicast_sequence: Option<u32>,
}

/// About a packet that comes from the phone (TS 38.415 §5.5.2.2). Delays are in
/// milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Uplink {
    /// The flow.
    pub qfi: Qfi,
    /// Times that the receiver measures delays with.
    pub times: Option<Times>,
    /// Delay between the radio and the phone, to the phone.
    pub downlink_delay: Option<u32>,
    /// Delay between the radio and the phone, from the phone.
    pub uplink_delay: Option<u32>,
    /// Number of the packet in its flow, of 24 bits.
    pub sequence: Option<u32>,
    /// Delay between the radio and the nodes behind it.
    pub network_delay: Option<u32>,
    /// Whether the uplink delay includes the time in the phone.
    pub includes_phone: Option<bool>,
}

/// Times to measure delays with, as 64-bit timestamps of NTP (IETF RFC 5905 §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Times {
    /// When the downlink packet was sent that this one answers.
    pub downlink_sent: u64,
    /// When that packet was received.
    pub downlink_received: u64,
    /// When this packet was sent.
    pub uplink_sent: u64,
}

/// Fields that are there if a flag says so.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn field<const N: usize>(&mut self) -> Option<[u8; N]> {
        take(&mut self.0).copied()
    }

    /// `None` if the octets end too early, and `Some(None)` without the flag.
    #[expect(clippy::option_option, reason = "the outer one is an error")]
    fn when<T>(
        &mut self,
        flag: bool,
        read: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Option<Option<T>> {
        if flag {
            read(self).map(Some)
        } else {
            Some(None)
        }
    }

    fn u24(&mut self) -> Option<u32> {
        let [a, b, c] = self.field()?;
        Some(u32::from_be_bytes([0, a, b, c]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.field().map(u32::from_be_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.field().map(u64::from_be_bytes)
    }
}

/// The octets of a number of 24 bits.
fn u24(number: u32) -> Result<[u8; 3], EncodeError> {
    match number.to_be_bytes() {
        [0, octets @ ..] => Ok(octets),
        _ => Err(EncodeError::Sequence),
    }
}

impl PduSessionContainer {
    /// Type of the extension header (TS 29.281 §5.2.1).
    pub const TYPE: u8 = 0x85;

    /// The flow.
    #[must_use]
    pub const fn qfi(&self) -> Qfi {
        match self {
            Self::Downlink(downlink) => downlink.qfi,
            Self::Uplink(uplink) => uplink.qfi,
        }
    }

    /// Reads the content of the extension header. `None` if it is cut off, or of a type
    /// that is neither of the two. Spare bits, padding and fields of later releases are
    /// ignored (TS 38.415 §5.5.3.2 and §5.5.3.5).
    pub(super) fn decode(content: &[u8]) -> Option<Self> {
        let mut fields = Fields(content);
        let [flags, flow] = fields.field()?;
        let qfi = Qfi::new(flow & 0x3F).ok()?;
        Some(match flags >> 4 {
            0 => Self::Downlink(Downlink {
                qfi,
                reflective: flow & 0x40 != 0,
                paging_policy: fields
                    .when(flow & 0x80 != 0, Fields::field)?
                    .map(|[octet]| PagingPolicyIndicator(octet >> 5)),
                sent: fields.when(flags & 8 != 0, Fields::u64)?,
                sequence: fields.when(flags & 4 != 0, Fields::u24)?,
                multicast_sequence: fields.when(flags & 2 != 0, Fields::u32)?,
            }),
            1 => Self::Uplink(Uplink {
                qfi,
                times: fields.when(flags & 8 != 0, |fields| {
                    Some(Times {
                        downlink_sent: fields.u64()?,
                        downlink_received: fields.u64()?,
                        uplink_sent: fields.u64()?,
                    })
                })?,
                downlink_delay: fields.when(flags & 4 != 0, Fields::u32)?,
                uplink_delay: fields.when(flags & 2 != 0, Fields::u32)?,
                sequence: fields.when(flags & 1 != 0, Fields::u24)?,
                network_delay: fields.when(flow & 0x80 != 0, Fields::u32)?,
                includes_phone: fields.when(flow & 0x40 != 0, new_fields)?.flatten(),
            }),
            _ => return None,
        })
    }

    /// Writes the content of the extension header, padded to the length that it needs.
    pub(super) fn encode(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        let start = to.len();
        match self {
            Self::Downlink(downlink) => downlink.encode(to)?,
            Self::Uplink(uplink) => uplink.encode(to)?,
        }
        // Two more octets of the extension header make it a multiple of 4.
        let length = (to.len() - start + 2).next_multiple_of(4) - 2;
        to.resize(start + length, 0);
        Ok(())
    }
}

/// Reads the fields that Release 17 added. A chain of flags says which there are
/// (TS 38.415 annex A).
#[expect(clippy::option_option, reason = "the outer one is an error")]
fn new_fields(fields: &mut Fields<'_>) -> Option<Option<bool>> {
    let [flags] = fields.field()?;
    let mut last = flags;
    while last & 0x80 != 0 {
        [last] = fields.field()?;
    }
    fields.when(flags & 1 != 0, |fields| {
        let [octet] = fields.field()?;
        Some(octet & 1 != 0)
    })
}

impl Downlink {
    /// Only the flow, without anything optional.
    #[must_use]
    pub const fn new(qfi: Qfi) -> Self {
        Self {
            qfi,
            reflective: false,
            paging_policy: None,
            sent: None,
            sequence: None,
            multicast_sequence: None,
        }
    }

    fn encode(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        to.push(
            u8::from(self.sent.is_some()) << 3
                | u8::from(self.sequence.is_some()) << 2
                | u8::from(self.multicast_sequence.is_some()) << 1,
        );
        to.push(
            u8::from(self.paging_policy.is_some()) << 7
                | u8::from(self.reflective) << 6
                | self.qfi.get(),
        );
        to.extend(self.paging_policy.map(|policy| policy.0 << 5));
        to.extend(self.sent.map(u64::to_be_bytes).iter().flatten());
        to.extend(self.sequence.map(u24).transpose()?.iter().flatten());
        to.extend(
            self.multicast_sequence
                .map(u32::to_be_bytes)
                .iter()
                .flatten(),
        );
        Ok(())
    }
}

impl Uplink {
    /// Only the flow, without anything optional.
    #[must_use]
    pub const fn new(qfi: Qfi) -> Self {
        Self {
            qfi,
            times: None,
            downlink_delay: None,
            uplink_delay: None,
            sequence: None,
            network_delay: None,
            includes_phone: None,
        }
    }

    fn encode(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        to.push(
            1 << 4
                | u8::from(self.times.is_some()) << 3
                | u8::from(self.downlink_delay.is_some()) << 2
                | u8::from(self.uplink_delay.is_some()) << 1
                | u8::from(self.sequence.is_some()),
        );
        to.push(
            u8::from(self.network_delay.is_some()) << 7
                | u8::from(self.includes_phone.is_some()) << 6
                | self.qfi.get(),
        );
        if let Some(times) = self.times {
            for time in [
                times.downlink_sent,
                times.downlink_received,
                times.uplink_sent,
            ] {
                to.extend(time.to_be_bytes());
            }
        }
        for delay in [self.downlink_delay, self.uplink_delay].iter().flatten() {
            to.extend(delay.to_be_bytes());
        }
        to.extend(self.sequence.map(u24).transpose()?.iter().flatten());
        to.extend(self.network_delay.map(u32::to_be_bytes).iter().flatten());
        if let Some(includes_phone) = self.includes_phone {
            // The flag for the only new field, and the field.
            to.extend([1, includes_phone.into()]);
        }
        Ok(())
    }
}
