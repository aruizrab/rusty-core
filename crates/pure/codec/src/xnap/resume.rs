//! What gNBs tell each other when a phone that rested comes back at another gNB than its last one, or has
//! to be called there (TS 38.423 §8.2.4 to §8.2.6).

use alloc::vec::Vec;

use oxirush_aper::Writer;
use rusty_core_types::{PduSessionId, Plmn};

use super::{
    Forwarding, UeContext,
    elements::{SLICE_RATES, read_radio_key, write_radio_key},
};
use crate::{
    ngap::{
        CellIdentity, Criticality,
        aper::{
            Aper, Decoder, Read, Unreadable, Write, begin_sequence, write_bits, write_extension,
            write_list,
        },
        elements::message_list,
        session::MAX_SESSIONS,
    },
    rrc::InactiveRnti,
};

/// `maxnoofCellsinRNA`.
const MAX_CELLS: usize = 32;
/// The largest physical identity of a cell (TS 38.423 §9.2.2.10).
const MAX_PCI: u64 = 1007;

/// Reads the first alternative of a CHOICE of which this crate has no other, and which has `known` of
/// them.
fn only_first(from: &mut Decoder<'_>, known: u64) -> Read<()> {
    match from.choice(known)? {
        0 => Ok(()),
        _ => Err(Unreadable::NotUnderstood),
    }
}

impl Aper for InactiveRnti {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let bits = from.bits(Self::BITS)?;
        Self::try_from(bits).map_err(|_| Unreadable::Malformed)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        write_bits(self.get(), Self::BITS, to)
    }
}

/// A phone that rested and wants to come back (`UEContextIDforRRCResume`, TS 38.423 §9.2.3.40). One that
/// lost its connection, and those with an identity of 24 bits, are not implemented and count as not
/// understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RestedPhone {
    /// With which it comes.
    pub identity: InactiveRnti,
    /// Its identity on the radio of the new gNB.
    pub c_rnti: u16,
    /// The physical identity of the new cell, at most 1007.
    pub pci: u16,
}

impl Aper for RestedPhone {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let narrow = |value| u16::try_from(value).map_err(|_| Unreadable::Malformed);
        only_first(from, 2)?;
        from.sequence(|from, []| {
            only_first(from, 2)?;
            let identity = Aper::read(from)?;
            let c_rnti = narrow(from.bits(16)?)?;
            only_first(from, 2)?;
            let pci = narrow(from.reader.unsigned(0, MAX_PCI, true)?)?;
            Ok(Self {
                identity,
                c_rnti,
                pci,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 3, false);
        begin_sequence(to, []);
        to.index(0, 3, false);
        self.identity.write(to)?;
        write_bits(self.c_rnti.into(), 16, to)?;
        to.index(0, 3, false);
        Ok(to.unsigned(self.pci.into(), 0, MAX_PCI, true)?)
    }
}

/// What the phone shows to prove who it is (`MAC-I`), see [`resume_code`](crate::rrc::resume_code).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResumeCode(pub [u8; 2]);

impl Aper for ResumeCode {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let bits = u16::try_from(from.bits(16)?).map_err(|_| Unreadable::Malformed)?;
        Ok(Self(bits.to_be_bytes()))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        write_bits(u16::from_be_bytes(self.0).into(), 16, to)
    }
}

/// A cell of 5G (TS 38.423 §9.2.2.9). One of 4G counts as not understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnyCell(pub CellIdentity);

impl Aper for AnyCell {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        only_first(from, 2)?;
        Aper::read(from).map(Self)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 3, false);
        self.0.write(to)
    }
}

/// The same as in a handover, in another order (TS 38.423 §9.2.1.13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestedContext(pub UeContext);

impl Aper for RestedContext {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let fields = |from: &mut Decoder<'_>, [has_restrictions, has_frequency]: [bool; 2]| {
            let amf_ue_id = Aper::read(from)?;
            from.choice(1)?;
            let amf_address = Aper::read(from)?;
            let super::Algorithms(security_capabilities) = Aper::read(from)?;
            let (key, chaining_count) = read_radio_key(from)?;
            let ambr = Aper::read(from)?;
            let sessions = from.list(MAX_SESSIONS)?;
            let rrc = Aper::read(from)?;
            if has_restrictions {
                return Err(Unreadable::NotUnderstood);
            }
            if has_frequency {
                from.reader.unsigned(1, 256, false)?;
            }
            Ok(UeContext {
                amf_ue_id,
                amf_address,
                security_capabilities,
                key,
                chaining_count,
                ambr,
                sessions,
                rrc,
                slice_rates: None,
            })
        };
        let (context, slice_rates) = from.sequence_with_extension(SLICE_RATES, fields)?;
        Ok(Self(UeContext {
            slice_rates,
            ..context
        }))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let Self(context) = self;
        for is_present in [false, false, false, context.slice_rates.is_some()] {
            to.bit(is_present);
        }
        context.amf_ue_id.write(to)?;
        to.index(0, 2, false);
        context.amf_address.write(to)?;
        super::Algorithms(context.security_capabilities).write(to)?;
        write_radio_key(&context.key, context.chaining_count, to)?;
        context.ambr.write(to)?;
        write_list(&context.sessions, MAX_SESSIONS, to)?;
        context.rrc.write(to)?;
        match &context.slice_rates {
            Some(rates) => write_extension(SLICE_RATES, Criticality::Ignore, rates, to),
            None => Ok(()),
        }
    }
}

/// Where the new gNB wants the packets that still wait at the old one, for one session
/// (`XnUAddressInfoperPDUSession-Item`, TS 38.423 §9.1.1.11).
///
/// Bearers that end at the second gNB of a phone are not implemented, and count as not understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressForSession {
    /// The session.
    pub session: PduSessionId,
    /// Which packets, and where to.
    pub forwarding: Option<Forwarding>,
}

impl Aper for AddressForSession {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_forwarding, has_bearers]| {
            let session = Aper::read(from)?;
            let forwarding = from.optional(has_forwarding)?;
            if has_bearers {
                return Err(Unreadable::NotUnderstood);
            }
            Ok(Self {
                session,
                forwarding,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.forwarding.is_some(), false]);
        self.session.write(to)?;
        self.forwarding.iter().try_for_each(|it| it.write(to))
    }
}

message_list! {
    AddressForSession, MAX_SESSIONS;
}

/// The phone that a gNB looks for (TS 38.423 §9.2.3.43).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CalledPhone(pub InactiveRnti);

impl Aper for CalledPhone {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        only_first(from, 1)?;
        Aper::read(from).map(Self)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 2, false);
        self.0.write(to)
    }
}

/// The cells in which a phone rests (TS 38.423 §9.2.3.38). An area that is named by parts of tracking
/// areas is not implemented and counts as not understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalledArea {
    /// Their network.
    pub plmn: Plmn,
    /// The cells, 1 to 32.
    pub cells: Vec<CellIdentity>,
}

impl CalledArea {
    /// The most cells that it can have.
    pub const MAX_CELLS: usize = MAX_CELLS;
}

impl Aper for CalledArea {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let plmn = Aper::read(from)?;
            only_first(from, 2)?;
            let cells = from.list(MAX_CELLS)?.into_iter();
            Ok(Self {
                plmn,
                cells: cells.map(|AnyCell(cell)| cell).collect(),
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.plmn.write(to)?;
        to.index(0, 3, false);
        let cells: Vec<_> = self.cells.iter().copied().map(AnyCell).collect();
        write_list(&cells, MAX_CELLS, to)
    }
}
