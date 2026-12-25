//! Amounts of traffic, and reports about them (TS 29.244 §8.2).

use alloc::vec::Vec;

use serde::Serialize;

use super::first;
use crate::pfcp::{
    EncodeError,
    element::{Element, Fault, Notes},
};

/// Amounts of traffic (TS 29.244 §8.2.13 and §8.2.50). At least one field is needed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct Volume {
    /// Both directions together.
    pub total: Option<u64>,
    /// From the phone.
    pub uplink: Option<u64>,
    /// To the phone.
    pub downlink: Option<u64>,
}

impl Volume {
    const fn parts(self) -> [Option<u64>; 3] {
        [self.total, self.uplink, self.downlink]
    }
}

/// Reads a set of flags, and a number for each flag.
fn amounts<const N: usize>(octets: &[u8], notes: &mut Notes) -> Result<[Option<u64>; N], Fault> {
    let (flags, mut rest) = octets.split_first().ok_or(Fault::Value)?;
    let mut amounts = [None; N];
    for (bit, amount) in amounts.iter_mut().enumerate() {
        if flags >> bit & 1 == 1 {
            let (octets, after) = rest.split_first_chunk().ok_or(Fault::Value)?;
            *amount = Some(u64::from_be_bytes(*octets));
            rest = after;
        }
    }
    if flags >> N != 0 || !rest.is_empty() {
        notes.incomplete();
    }
    if amounts == [None; N] {
        return Err(Fault::Value);
    }
    Ok(amounts)
}

fn write_amounts<const N: usize>(
    amounts: [Option<u64>; N],
    to: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let bits = amounts.iter().enumerate();
    let flags = bits.fold(0, |flags, (bit, amount)| {
        flags | u8::from(amount.is_some()) << bit
    });
    if flags == 0 {
        return Err(EncodeError::Invalid("value"));
    }
    to.push(flags);
    for amount in amounts.into_iter().flatten() {
        to.extend(amount.to_be_bytes());
    }
    Ok(())
}

impl Element for Volume {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let [total, uplink, downlink] = amounts(octets, notes)?;
        Ok(Self {
            total,
            uplink,
            downlink,
        })
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        write_amounts(self.parts(), to)
    }
}

/// Traffic that was counted (TS 29.244 §8.2.44). At least one number is needed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct VolumeMeasurement {
    /// Counted in octets.
    pub octets: Volume,
    /// Counted in packets.
    pub packets: Volume,
}

impl Element for VolumeMeasurement {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let [total, uplink, downlink, packets @ ..] = amounts::<6>(octets, notes)?;
        Ok(Self {
            octets: Volume {
                total,
                uplink,
                downlink,
            },
            packets: Volume {
                total: packets[0],
                uplink: packets[1],
                downlink: packets[2],
            },
        })
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        let mut amounts = [None; 6];
        amounts[..3].copy_from_slice(&self.octets.parts());
        amounts[3..].copy_from_slice(&self.packets.parts());
        write_amounts(amounts, to)
    }
}

/// How many usage reports follow in other messages (TS 29.244 §8.2.91).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum AdditionalReports {
    /// So many, up to 32,767.
    Number(u16),
    /// Some.
    Unknown,
}

impl Element for AdditionalReports {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let number = u16::from_be_bytes(first(octets, notes)?);
        // The number does not count when the flag is set.
        if number & 1 << 15 == 0 {
            return Ok(Self::Number(number));
        }
        if number != 1 << 15 {
            notes.incomplete();
        }
        Ok(Self::Unknown)
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        let number = match self {
            Self::Number(number) if *number < 1 << 15 => *number,
            Self::Number(_) => return Err(EncodeError::Invalid("value")),
            Self::Unknown => 1 << 15,
        };
        number.write(to)
    }
}
