//! What the messages about a handover say about radio bearers (TS 38.413 §9.3.1.29 and
//! §9.3.1.77). One bearer carries one or more flows of a session.

use alloc::vec::Vec;

use oxirush_aper::Writer;
use rusty_core_types::Qfi;
use serde::{Deserialize, Serialize};

use super::{
    Tunnel,
    aper::{Aper, Decoder, Read, Unreadable, Write, begin_sequence, write_list},
    elements::InvalidElement,
    handover::read_flag,
    session::{MAX_FLOWS, UsedBy},
};

/// `maxnoofDRBs` (TS 38.413 §9.4.7).
const MAX_BEARERS: usize = 32;
/// `maxnoofE-RABs` (TS 38.413 §9.4.7).
const MAX_4G_BEARERS: usize = 256;

/// The number of a radio bearer for user traffic, from 1 to 32 (TS 38.413 §9.3.1.53).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct BearerId(u8);

impl BearerId {
    const MAX: u8 = 32;

    /// The number.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for BearerId {
    type Error = InvalidElement;

    fn try_from(id: u8) -> Result<Self, Self::Error> {
        if (1..=Self::MAX).contains(&id) {
            Ok(Self(id))
        } else {
            Err(InvalidElement {
                expected: "a number from 1 to 32",
            })
        }
    }
}

impl From<BearerId> for u8 {
    fn from(id: BearerId) -> Self {
        id.0
    }
}

impl Aper for BearerId {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let id = from.reader.unsigned(1, Self::MAX.into(), true)?;
        // A later release can have higher numbers.
        let id = u8::try_from(id).ok().and_then(|id| Self::try_from(id).ok());
        id.ok_or(Unreadable::NotUnderstood)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.unsigned(self.0.into(), 1, Self::MAX.into(), true)?)
    }
}

/// A bearer of the old gNB, `DRBsToQosFlowsMappingItem`.
///
/// Decoding drops that a flow uses it in one direction only.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BearerToMove {
    /// The bearer.
    pub id: BearerId,
    /// The flows that it carries, 1 to 64.
    pub flows: Vec<Qfi>,
}

impl Aper for BearerToMove {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let id = Aper::read(from)?;
            let flows = from.list::<UsedBy>(MAX_FLOWS)?.into_iter();
            Ok(Self {
                id,
                flows: flows.map(|UsedBy(flow)| flow).collect(),
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.id.write(to)?;
        let flows: Vec<_> = self.flows.iter().copied().map(UsedBy).collect();
        write_list(&flows, MAX_FLOWS, to)
    }
}

/// Where the packets of a bearer go that the old gNB still has, and which already have a number
/// for the phone (TS 38.413 §9.3.1.77).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BearerForwarding {
    /// The bearer.
    pub id: BearerId,
    /// Where those to the phone go.
    pub downlink: Option<Tunnel>,
    /// Where those from the phone go.
    pub uplink: Option<Tunnel>,
}

impl Aper for BearerForwarding {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_downlink, has_uplink]| {
            Ok(Self {
                id: Aper::read(from)?,
                downlink: from.optional(has_downlink)?,
                uplink: from.optional(has_uplink)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let Self {
            id,
            downlink,
            uplink,
        } = self;
        begin_sequence(to, [downlink.is_some(), uplink.is_some()]);
        id.write(to)?;
        let mut tunnels = downlink.iter().chain(uplink);
        tunnels.try_for_each(|tunnel| tunnel.write(to))
    }
}

/// Reads an optional list of 1 to 32 bearers.
pub(super) fn read_bearers<T: Aper>(from: &mut Decoder<'_>, is_present: bool) -> Read<Vec<T>> {
    if is_present {
        from.list(MAX_BEARERS)
    } else {
        Ok(Vec::new())
    }
}

/// Writes a list of bearers unless it is empty.
pub(super) fn write_bearers<T: Aper>(bearers: &[T], to: &mut Writer<'_>) -> Write {
    if bearers.is_empty() {
        return Ok(());
    }
    write_list(bearers, MAX_BEARERS, to)
}

/// Skips the bearers of 4G, `E-RABInformationList`. They only matter in a handover from there.
pub(super) fn skip_4g_bearers(from: &mut Decoder<'_>) -> Read<()> {
    for _ in 0..from.reader.size(1, MAX_4G_BEARERS)? {
        from.sequence(|from, [is_forwarded]| {
            from.reader.unsigned(0, 15, true)?;
            read_flag(from, is_forwarded)
        })?;
    }
    Ok(())
}
