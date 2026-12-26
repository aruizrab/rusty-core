//! What the messages about a path switch carry (TS 38.413 §8.4.4): a phone moved from one gNB to
//! another without the AMF, which learns it afterwards.

use alloc::vec::Vec;

use oxirush_aper::Writer;
use rusty_core_types::Qfi;

use super::{
    Cause, Tunnel,
    aper::{Aper, Decoder, Read, Unreadable, Write, begin_sequence},
    handover::{read_flag, read_listed_flows, write_listed_flows},
};

/// The new gNB has a session (TS 38.413 §9.3.4.8).
///
/// Decoding drops whether the tunnel was there before. A report about the protection of user
/// traffic answers a request that these types cannot make. It counts as not understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathSwitchTransfer {
    /// Where the UPF sends what goes to the phone.
    pub downlink: Tunnel,
    /// The flows that the new gNB took over, 1 to 64.
    pub flows: Vec<Qfi>,
}

impl Aper for PathSwitchTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [is_reused, security]| {
            let downlink = Aper::read(from)?;
            read_flag(from, is_reused)?;
            if security {
                return Err(Unreadable::NotUnderstood);
            }
            Ok(Self {
                downlink,
                flows: read_listed_flows(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [false, false]);
        self.downlink.write(to)?;
        write_listed_flows(&self.flows, to)
    }
}

/// The UPF sends the packets of a session to the new gNB (TS 38.413 §9.3.4.9).
///
/// How to protect the packets counts as not understood.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathSwitchedTransfer {
    /// Where the gNB sends what comes from the phone. If absent, as before.
    pub uplink: Option<Tunnel>,
}

impl Aper for PathSwitchedTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_uplink, security]| {
            let uplink = from.optional(has_uplink)?;
            if security {
                return Err(Unreadable::NotUnderstood);
            }
            Ok(Self { uplink })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.uplink.is_some(), false]);
        self.uplink.iter().try_for_each(|tunnel| tunnel.write(to))
    }
}

/// The new gNB does not have a session (TS 38.413 §9.3.4.15), or the SMF does not have the UPF
/// send its packets there (§9.3.4.20). Both types have the same fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathNotSwitchedTransfer {
    /// Why.
    pub cause: Cause,
}

impl Aper for PathNotSwitchedTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                cause: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.cause.write(to)
    }
}
