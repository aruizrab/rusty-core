//! Which connections an NG Reset is about (TS 38.413 §9.2.6.11 and §9.3.3.25).

use alloc::vec::Vec;

use oxirush_aper::Writer;

use super::{
    AmfUeNgapId, RanUeNgapId,
    aper::{Aper, Decoder, Read, Write, begin_sequence, enumerated, write_long_list},
};

/// `maxnoofNGConnectionsToReset` (TS 38.413 §9.4.7). A message that names more than about
/// 21,900 by both numbers, or 43,700 by one, is longer than
/// [`MAX_MESSAGE_LEN`](crate::MAX_MESSAGE_LEN) and is neither sent nor read.
const MAX_CONNECTIONS: usize = 65_536;

/// What an NG Reset resets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResetType {
    /// The connections of all phones.
    All,
    /// These connections, 1 to 65,536 as far as they fit into
    /// [`MAX_MESSAGE_LEN`](crate::MAX_MESSAGE_LEN), which is enough for 21,900. A received list is empty if it only had items
    /// without a number, which mean nothing (TS 38.413 §8.7.4.4).
    Connections(Vec<ConnectionIds>),
}

/// Names the connection of a phone on N2 by the number of one side or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConnectionIds {
    /// By both numbers.
    Pair {
        /// The number the AMF gave.
        amf: AmfUeNgapId,
        /// The number the gNB gave.
        ran: RanUeNgapId,
    },
    /// By the number the AMF gave.
    Amf(AmfUeNgapId),
    /// By the number the gNB gave.
    Ran(RanUeNgapId),
}

impl ConnectionIds {
    /// The number that the AMF gave, if it is there.
    #[must_use]
    pub const fn amf(self) -> Option<AmfUeNgapId> {
        match self {
            Self::Pair { amf, .. } | Self::Amf(amf) => Some(amf),
            Self::Ran(_) => None,
        }
    }

    /// The number that the gNB gave, if it is there.
    #[must_use]
    pub const fn ran(self) -> Option<RanUeNgapId> {
        match self {
            Self::Pair { ran, .. } | Self::Ran(ran) => Some(ran),
            Self::Amf(_) => None,
        }
    }
}

enumerated! {
    /// The only value of the alternative that resets everything.
    pub(super) ResetAll {
        /// Reset all.
        ResetAll,
        ...
    }
}

impl Aper for ResetType {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        match from.choice(2)? {
            0 => ResetAll::read(from).map(|_| Self::All),
            _ => Aper::read(from).map(Self::Connections),
        }
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        match self {
            Self::All => {
                to.index(0, 3, false);
                ResetAll::ResetAll.write(to)
            }
            Self::Connections(connections) => {
                to.index(1, 3, false);
                connections.write(to)
            }
        }
    }
}

/// `UE-associatedLogicalNG-connectionList`. Reading leaves out items without a number.
/// They have to be ignored, and an answer may omit them (TS 38.413 §8.7.4.2.2).
impl Aper for Vec<ConnectionIds> {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let mut connections = Self::new();
        from.long_list(MAX_CONNECTIONS, |from| {
            let ids = from.sequence(|from, [has_amf, has_ran]| {
                Ok((from.optional(has_amf)?, from.optional(has_ran)?))
            })?;
            connections.extend(match ids {
                (Some(amf), Some(ran)) => Some(ConnectionIds::Pair { amf, ran }),
                (Some(amf), None) => Some(ConnectionIds::Amf(amf)),
                (None, Some(ran)) => Some(ConnectionIds::Ran(ran)),
                (None, None) => None,
            });
            Ok(())
        })?;
        Ok(connections)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        write_long_list(self, MAX_CONNECTIONS, to, |ids, to| {
            begin_sequence(to, [ids.amf().is_some(), ids.ran().is_some()]);
            if let Some(amf) = ids.amf() {
                amf.write(to)?;
            }
            ids.ran().map_or(Ok(()), |ran| ran.write(to))
        })
    }
}
