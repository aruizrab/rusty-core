//! What a gNB needs to let a phone rest while the core takes it for connected, and how it reports
//! that (TS 38.413 §9.3.1.15, §9.3.1.91 and §9.3.1.92).

use alloc::vec::Vec;
use core::time::Duration;

use oxirush_aper::Writer;
use rusty_core_types::{STmsi, Tai};
use serde::{Deserialize, Serialize};

use super::{
    PagingDrx,
    aper::{
        Aper, Decoder, Read, Unreadable, Unwritable, Write, begin_sequence, enumerated, write_bits,
        write_list,
    },
};

/// `maxnoofTAIforInactive` (TS 38.413 §9.4.7).
const MAX_AREAS: usize = 16;

/// What the AMF says about a phone, so that the gNB can decide whether the phone may rest and where
/// it finds it then (TS 38.413 §9.3.1.15).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InactiveAssistance {
    /// Tells when the phone listens for pages.
    pub index: IdentityIndex,
    /// How often the phone listens, if it has a value of its own.
    pub drx: Option<PagingDrx>,
    /// How often the phone has to tell the core that it is there.
    pub periodic_update: PeriodicUpdate,
    /// The tracking areas in which it is registered, 1 to 16.
    pub areas: Vec<Tai>,
}

impl Aper for InactiveAssistance {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_drx, is_mico, has_behavior]| {
            // A phone that nobody can call may not rest, and neither thing is implemented.
            if is_mico || has_behavior {
                return Err(Unreadable::NotUnderstood);
            }
            let index = Aper::read(from)?;
            let drx = from.optional(has_drx)?;
            let periodic_update = Aper::read(from)?;
            let areas = from.list::<Area>(MAX_AREAS)?;
            Ok(Self {
                index,
                drx,
                periodic_update,
                areas: areas.into_iter().map(|Area(area)| area).collect(),
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.drx.is_some(), false, false]);
        self.index.write(to)?;
        if let Some(drx) = self.drx {
            drx.write(to)?;
        }
        self.periodic_update.write(to)?;
        let areas: Vec<_> = self.areas.iter().copied().map(Area).collect();
        write_list(&areas, MAX_AREAS, to)
    }
}

/// An item of the list, which has a sequence of its own around the area.
struct Area(Tai);

impl Aper for Area {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| Aper::read(from).map(Self))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.write(to)
    }
}

/// The last 10 bits of the temporary identity of a phone (TS 38.413 §9.3.3.23, TS 38.304 §7.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct IdentityIndex(u16);

impl IdentityIndex {
    const BITS: usize = 10;

    /// The number.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl From<STmsi> for IdentityIndex {
    fn from(identity: STmsi) -> Self {
        let [.., high, low] = identity.tmsi().0.to_be_bytes();
        Self(u16::from_be_bytes([high & 0b11, low]))
    }
}

impl Aper for IdentityIndex {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.choice(1)?;
        let index = u16::try_from(from.bits(Self::BITS)?);
        index.map(Self).map_err(|_| Unreadable::Malformed)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 2, false);
        write_bits(self.0.into(), Self::BITS, to)
    }
}

/// How often a phone tells the core that it is there (TS 38.413 §9.3.3.24).
///
/// Only up to 31 times one of the units can be encoded, like the timer in the messages to phones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeriodicUpdate {
    /// After so many seconds.
    Seconds(u32),
    /// Never.
    Never,
}

/// The seconds of each unit, from the shortest one, with its number.
const UNITS: [(u32, u64); 6] = [
    (2, 0b011),
    (30, 0b100),
    (60, 0b101),
    (600, 0b000),
    (3600, 0b001),
    (36_000, 0b010),
];
/// Another number for the unit of an hour, which receivers have to know.
const ALSO_HOURS: u64 = 0b110;
const DEACTIVATED: u64 = 0b111;
/// How many bits have the number of units.
const COUNT_BITS: u32 = 5;

/// The longest time that can be encoded.
const LONGEST: u32 = 31 * 36_000;

impl PeriodicUpdate {
    /// This time, or the longest one that can be encoded. Phones can be told longer ones (TS 24.008
    /// §10.5.7.4a).
    #[must_use]
    pub fn at_most(every: Duration) -> Self {
        let seconds = u32::try_from(every.as_secs()).unwrap_or(LONGEST);
        Self::Seconds(seconds.min(LONGEST))
    }
}

impl Aper for PeriodicUpdate {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let octet = from.bits(8)?;
        let count = octet & ((1 << COUNT_BITS) - 1);
        let unit = match octet >> COUNT_BITS {
            DEACTIVATED => return Ok(Self::Never),
            ALSO_HOURS => 3600,
            number => {
                let unit = UNITS.iter().find(|(_, it)| *it == number);
                unit.ok_or(Unreadable::Malformed)?.0
            }
        };
        let count = u32::try_from(count).map_err(|_| Unreadable::Malformed)?;
        Ok(Self::Seconds(count * unit))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let octet = match self {
            Self::Never => DEACTIVATED << COUNT_BITS,
            Self::Seconds(seconds) => {
                let fits = |(unit, _): &&(u32, u64)| {
                    seconds.is_multiple_of(*unit) && seconds / unit < 1 << COUNT_BITS
                };
                let (unit, number) = UNITS.iter().find(fits).ok_or(Unwritable)?;
                number << COUNT_BITS | u64::from(seconds / unit)
            }
        };
        write_bits(octet, 8, to)
    }
}

enumerated! {
    /// Whether the gNB tells the AMF when a phone starts and stops to rest (TS 38.413 §9.3.1.91).
    #[derive(Serialize, Deserialize)]
    pub InactiveReports {
        /// Each time.
        Each,
        /// Only once, when the phone does not rest.
        OnceConnected,
        /// Not any more.
        Stop,
        ...
    }
}

enumerated! {
    /// Whether a phone rests (TS 38.413 §9.3.1.92).
    #[derive(Serialize, Deserialize)]
    pub RrcState {
        /// It rests.
        Inactive,
        /// It does not.
        Connected,
        ...
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn encoded(value: &impl Aper) -> Option<Vec<u8>> {
        let mut octets = Vec::new();
        value.write(&mut Writer::new(&mut octets)).ok()?;
        Some(octets)
    }

    /// TS 38.413 §9.3.3.24.
    #[test]
    fn a_time_takes_the_shortest_unit_that_fits() {
        for (seconds, octet) in [
            (0, Some(0b011_00000)),
            (62, Some(0b011_11111)),
            (90, Some(0b100_00011)),
            (1860, Some(0b101_11111)),
            (3240, None),
            (3600, Some(0b000_00110)),
            (39_600, Some(0b001_01011)),
            (1_116_000, Some(0b010_11111)),
        ] {
            let every = PeriodicUpdate::Seconds(seconds);
            let expected = octet.map(|octet| vec![octet]);
            assert_eq!(encoded(&every), expected, "{seconds}");
            if let Some(octets) = expected {
                assert_eq!(Decoder::whole(&octets), Ok((every, vec![])));
            }
        }
        for (octet, expected) in [
            (0b110_00010, PeriodicUpdate::Seconds(7200)),
            (0b111_00001, PeriodicUpdate::Never),
        ] {
            assert_eq!(Decoder::whole(&[octet]), Ok((expected, vec![])));
        }
    }

    /// Each stands for something about the phone that a gNB would have to respect.
    #[test]
    fn what_is_not_implemented_is_not_understood() {
        let assistance = InactiveAssistance {
            index: IdentityIndex(5),
            drx: None,
            periodic_update: PeriodicUpdate::Never,
            areas: vec!["999-70-000001".parse().unwrap()],
        };
        let octets = encoded(&assistance).unwrap();
        assert_eq!(Decoder::whole(&octets), Ok((assistance, vec![])));
        // The bits after the one for extensions and that for the DRX cycle.
        for bit in [0x20, 0x10] {
            let mut other = octets.clone();
            other[0] |= bit;
            let read = Decoder::whole::<InactiveAssistance>(&other);
            assert_eq!(read, Err(Unreadable::NotUnderstood));
        }
    }
}
