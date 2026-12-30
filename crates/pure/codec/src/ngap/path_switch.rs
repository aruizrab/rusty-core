//! What the messages about a path switch carry (TS 38.413 §8.4.4): a phone moved from one gNB to
//! another without the AMF, which learns it afterwards.

use alloc::vec::Vec;

use oxirush_aper::Writer;
use rusty_core_types::Qfi;

use super::{
    Cause, Tunnel,
    aper::{Aper, Decoder, Read, Write, begin_sequence},
    handover::{read_flag, read_listed_flows, write_listed_flows},
};
use crate::session::{Protected, SecurityPolicy};

/// The new gNB has a session (TS 38.413 §9.3.4.8).
///
/// Decoding drops whether the tunnel was there before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathSwitchTransfer {
    /// Where the UPF sends what goes to the phone.
    pub downlink: Tunnel,
    /// How the packets have to be protected, as the old gNB said it, and how the new one does it.
    pub security: Option<(SecurityPolicy, Protected)>,
    /// The flows that the new gNB took over, 1 to 64.
    pub flows: Vec<Qfi>,
}

impl Aper for PathSwitchTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [is_reused, has_security]| {
            let downlink = Aper::read(from)?;
            read_flag(from, is_reused)?;
            Ok(Self {
                downlink,
                security: from.optional(has_security)?,
                flows: read_listed_flows(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [false, self.security.is_some()]);
        self.downlink.write(to)?;
        (self.security.iter()).try_for_each(|security| security.write(to))?;
        write_listed_flows(&self.flows, to)
    }
}

/// The UPF sends the packets of a session to the new gNB (TS 38.413 §9.3.4.9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathSwitchedTransfer {
    /// Where the gNB sends what comes from the phone. If absent, as before.
    pub uplink: Option<Tunnel>,
    /// How the packets have to be protected, if that is not what the gNB said.
    pub security: Option<SecurityPolicy>,
}

impl Aper for PathSwitchedTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_uplink, has_security]| {
            Ok(Self {
                uplink: from.optional(has_uplink)?,
                security: from.optional(has_security)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.uplink.is_some(), self.security.is_some()]);
        self.uplink.iter().try_for_each(|tunnel| tunnel.write(to))?;
        (self.security.iter()).try_for_each(|policy| policy.write(to))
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
