//! What the messages about a handover carry (TS 38.413 §9.2.3).

use alloc::vec::Vec;

use oxirush_aper::Writer;
use rusty_core_types::{PduSessionId, Plmn, Qfi, Snssai, Tai};
use serde::{Deserialize, Serialize};

use super::{
    BearerForwarding, BearerToMove, Cause, CellIdentity, GlobalGnbId, KGnb, NasPdu, Transfer,
    Tunnel,
    aper::{
        Aper, Decoder, Read, Unreadable, Unwritable, Write, begin_sequence, enumerated, write_list,
    },
    bearers::{read_bearers, skip_4g_bearers, write_bearers},
    elements::{InvalidElement, message_list},
    session::{MAX_FLOWS, MAX_SESSIONS, read_failed_flows, write_failed_flows},
};
use crate::session::Protected;

/// `maxnoofCellsinUEHistoryInfo` (TS 38.413 §9.4.7).
pub(crate) const MAX_CELLS: usize = 16;

enumerated! {
    /// Between which systems a phone moves (TS 38.413 §9.3.1.22). A handover from or to 4G or
    /// 3G is not implemented.
    pub HandoverType {
        /// Within 5G.
        Within5g,
        /// From 5G to 4G.
        To4g,
        /// From 4G to 5G.
        From4g,
        ...,
        /// From 5G to 3G.
        To3g,
    }
}

/// The gNB that a phone moves to (TS 38.413 §9.3.1.25). A 4G base station is not implemented and
/// counts as not understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HandoverTarget {
    /// The gNB.
    pub gnb: GlobalGnbId,
    /// The tracking area of the new cell.
    pub tai: Tai,
}

impl Aper for HandoverTarget {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        if from.choice(2)? != 0 {
            return Err(Unreadable::NotUnderstood);
        }
        from.sequence(|from, []| {
            Ok(Self {
                gnb: Aper::read(from)?,
                tai: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 3, false);
        begin_sequence(to, []);
        self.gnb.write(to)?;
        self.tai.write(to)
    }
}

/// How often a new key for the radio was made from the key of the AMF, from 0 to 7. Then it
/// starts again (TS 38.413 §9.3.1.88, TS 33.501 §6.9.2.1.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct ChainingCount(u8);

impl ChainingCount {
    /// The number.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    /// The count after this one.
    #[must_use]
    pub const fn next(self) -> Self {
        Self((self.0 + 1) % 8)
    }
}

impl TryFrom<u8> for ChainingCount {
    type Error = InvalidElement;

    fn try_from(count: u8) -> Result<Self, Self::Error> {
        if count < 8 {
            Ok(Self(count))
        } else {
            Err(InvalidElement {
                expected: "a number from 0 to 7",
            })
        }
    }
}

impl From<ChainingCount> for u8 {
    fn from(count: ChainingCount) -> Self {
        count.0
    }
}

/// What the new gNB makes its key from (TS 38.413 §9.3.1.88).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecurityContext {
    /// Which key it is.
    pub chaining_count: ChainingCount,
    /// The key NH. Like `K_gNB`, only the gNB and the phone may know it.
    pub next_hop: KGnb,
}

impl Aper for SecurityContext {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let count = u8::try_from(from.reader.unsigned(0, 7, false)?).ok();
            let count = count.and_then(|count| ChainingCount::try_from(count).ok());
            Ok(Self {
                chaining_count: count.ok_or(Unreadable::Malformed)?,
                next_hop: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        to.unsigned(self.chaining_count.0.into(), 0, 7, false)?;
        self.next_hop.write(to)
    }
}

/// A session that the new gNB has to set up (TS 38.413 §9.2.3.4).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionToTakeOver {
    /// The session.
    pub session: PduSessionId,
    /// Its slice.
    pub slice: Snssai,
    /// An encoded [`SetupRequestTransfer`](super::SetupRequestTransfer).
    pub transfer: Transfer,
}

impl Aper for SessionToTakeOver {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                session: Aper::read(from)?,
                slice: Aper::read(from)?,
                transfer: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.session.write(to)?;
        self.slice.write(to)?;
        self.transfer.write(to)
    }
}

message_list! {
    SessionToTakeOver, MAX_SESSIONS;
}

/// Reads an optional ENUMERATED whose only value says yes.
pub(crate) fn read_flag(from: &mut Decoder<'_>, is_present: bool) -> Read<bool> {
    if is_present {
        from.enumerated(1, 0)?;
    }
    Ok(is_present)
}

fn write_flag(flag: bool, to: &mut Writer<'_>) {
    if flag {
        to.index(0, 1, true);
    }
}

/// A flow in a list that says nothing else about it.
struct ListedFlow(Qfi);

impl Aper for ListedFlow {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| Aper::read(from).map(Self))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.write(to)
    }
}

/// Reads a list of 1 to 64 flows.
pub(crate) fn read_listed_flows(from: &mut Decoder<'_>) -> Read<Vec<Qfi>> {
    let flows = from.list(MAX_FLOWS)?;
    Ok(flows.into_iter().map(|ListedFlow(flow)| flow).collect())
}

pub(crate) fn write_listed_flows(flows: &[Qfi], to: &mut Writer<'_>) -> Write {
    let flows: Vec<_> = flows.iter().copied().map(ListedFlow).collect();
    write_list(&flows, MAX_FLOWS, to)
}

/// A flow, and whether the packets that the old gNB still has are forwarded.
///
/// In a [`SourceContainer`], the old gNB proposes that. In a [`HandoverAcceptedTransfer`], the
/// new one accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FlowToMove {
    /// The flow.
    pub id: Qfi,
    /// Whether its packets are forwarded.
    pub is_forwarded: bool,
}

/// `QosFlowInformationItem` and `QosFlowItemWithDataForwarding`, which have the same fields.
impl Aper for FlowToMove {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [is_forwarded]| {
            Ok(Self {
                id: Aper::read(from)?,
                is_forwarded: read_flag(from, is_forwarded)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.is_forwarded]);
        self.id.write(to)?;
        write_flag(self.is_forwarded, to);
        Ok(())
    }
}

/// Which packets the old gNB sent and got last on each radio bearer, for the new one
/// (TS 38.413 §9.3.1.108). The AMF passes these octets on unread.
///
/// Unlike a [`Transfer`], they are not an octet string of their own in the message.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BearerStatus(pub Vec<u8>);

impl Aper for BearerStatus {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let octets = from.reader.octets(from.reader.rest().len())?;
        // Every encoding has at least one octet (X.691 §11.1.3).
        if octets.is_empty() {
            return Err(Unreadable::Malformed);
        }
        Ok(Self(octets.to_vec()))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        if self.0.is_empty() {
            return Err(Unwritable);
        }
        to.octets(&self.0);
        Ok(())
    }
}

/// The old gNB says about a session that its phone moves (TS 38.413 §9.3.4.14).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HandoverRequiredTransfer {
    /// Whether the two gNBs can reach each other, so that packets can be forwarded without the
    /// UPF.
    pub has_direct_path: bool,
}

impl Aper for HandoverRequiredTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_direct_path]| {
            Ok(Self {
                has_direct_path: read_flag(from, has_direct_path)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.has_direct_path]);
        write_flag(self.has_direct_path, to);
        Ok(())
    }
}

/// The new gNB can take over a session (TS 38.413 §9.3.4.11).
///
/// A second tunnel answers a request that these types cannot make. It counts as not understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoverAcceptedTransfer {
    /// Where the UPF sends what goes to the phone, once the phone is there.
    pub downlink: Tunnel,
    /// Where the packets go that the old gNB still has, if they are forwarded.
    pub forwarding: Option<Tunnel>,
    /// How the new gNB protects the packets. It has to say so if something was only preferred.
    pub protected: Option<Protected>,
    /// The flows that the new gNB takes over, 1 to 64.
    pub flows: Vec<FlowToMove>,
    /// The flows that it does not, and why, at most 64.
    pub failed_flows: Vec<(Qfi, Cause)>,
    /// Where packets of radio bearers go, if some have a tunnel of their own. At most 32.
    pub bearers: Vec<BearerForwarding>,
}

impl Aper for HandoverAcceptedTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(
            |from, [is_forwarded, is_protected, has_failed, has_bearers]| {
                let downlink = Aper::read(from)?;
                let forwarding = from.optional(is_forwarded)?;
                Ok(Self {
                    downlink,
                    forwarding,
                    protected: from.optional(is_protected)?,
                    flows: from.list(MAX_FLOWS)?,
                    failed_flows: read_failed_flows(from, has_failed)?,
                    bearers: read_bearers(from, has_bearers)?,
                })
            },
        )
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let has_failed = !self.failed_flows.is_empty();
        let has_bearers = !self.bearers.is_empty();
        let is_protected = self.protected.is_some();
        let present = [
            self.forwarding.is_some(),
            is_protected,
            has_failed,
            has_bearers,
        ];
        begin_sequence(to, present);
        self.downlink.write(to)?;
        (self.forwarding.iter()).try_for_each(|tunnel| tunnel.write(to))?;
        (self.protected.iter()).try_for_each(|protected| protected.write(to))?;
        write_list(&self.flows, MAX_FLOWS, to)?;
        write_failed_flows(&self.failed_flows, to)?;
        write_bearers(&self.bearers, to)
    }
}

/// The SMF tells the old gNB what to do with the packets of a session that it still has
/// (TS 38.413 §9.3.4.10).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandoverCommandTransfer {
    /// Where they go. If absent, the gNB drops them.
    pub forwarding: Option<Tunnel>,
    /// The flows whose packets are forwarded, at most 64.
    pub flows: Vec<Qfi>,
    /// Where packets of radio bearers go, if some have a tunnel of their own. At most 32.
    pub bearers: Vec<BearerForwarding>,
}

impl Aper for HandoverCommandTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [is_forwarded, has_flows, has_bearers]| {
            let forwarding = from.optional(is_forwarded)?;
            let flows = if has_flows {
                read_listed_flows(from)?
            } else {
                Vec::new()
            };
            Ok(Self {
                forwarding,
                flows,
                bearers: read_bearers(from, has_bearers)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let has_flows = !self.flows.is_empty();
        let has_bearers = !self.bearers.is_empty();
        begin_sequence(to, [self.forwarding.is_some(), has_flows, has_bearers]);
        (self.forwarding.iter()).try_for_each(|tunnel| tunnel.write(to))?;
        if has_flows {
            write_listed_flows(&self.flows, to)?;
        }
        write_bearers(&self.bearers, to)
    }
}

/// A session cannot move, and the old gNB releases it (TS 38.413 §9.3.4.18).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoverRefusedTransfer {
    /// Why.
    pub cause: Cause,
}

impl Aper for HandoverRefusedTransfer {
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

/// An NR cell anywhere, `NGRAN-CGI` (TS 38.413 §9.3.1.73). A 4G cell counts as not understood.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GlobalCell {
    /// Its network.
    pub plmn: Plmn,
    /// The cell in the network.
    pub cell: CellIdentity,
}

impl Aper for GlobalCell {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        if from.choice(2)? != 0 {
            return Err(Unreadable::NotUnderstood);
        }
        from.sequence(|from, []| {
            Ok(Self {
                plmn: Aper::read(from)?,
                cell: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 3, false);
        begin_sequence(to, []);
        self.plmn.write(to)?;
        self.cell.write(to)
    }
}

enumerated! {
    /// How large a cell is (TS 38.413 §9.3.1.98).
    #[derive(Serialize, Deserialize)]
    pub CellSize {
        /// Very small.
        VerySmall,
        /// Small.
        Small,
        /// Medium.
        Medium,
        /// Large.
        Large,
        ...
    }
}

/// A cell in which a phone was (TS 38.413 §9.3.1.97).
///
/// Decoding drops the time in tenths of a second and the reason for the handover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VisitedCell {
    /// The cell.
    pub cell: GlobalCell,
    /// How large it is.
    pub size: CellSize,
    /// How long the phone was there, in seconds. 4095 also stands for more.
    pub seconds: u16,
}

impl VisitedCell {
    /// The most that [`Self::seconds`] can say.
    pub const MAX_SECONDS: u16 = 4095;
}

impl Aper for VisitedCell {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            // Cells of 4G, 3G and 2G.
            if from.choice(4)? != 0 {
                return Err(Unreadable::NotUnderstood);
            }
            NgRanCell::read(from).map(|NgRanCell(cell)| cell)
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        to.index(0, 5, false);
        NgRanCell(*self).write(to)
    }
}

/// A visited cell of 5G without what says that it is one, `LastVisitedNGRANCellInformation`.
pub(crate) struct NgRanCell(pub(crate) VisitedCell);

impl Aper for NgRanCell {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_tenths, has_cause]| {
            let cell = Aper::read(from)?;
            let size = from.sequence(|from, []| Aper::read(from))?;
            let seconds = from
                .reader
                .unsigned(0, VisitedCell::MAX_SECONDS.into(), false)?;
            if has_tenths {
                from.reader.unsigned(0, 40_950, false)?;
            }
            from.optional::<Cause>(has_cause)?;
            Ok(Self(VisitedCell {
                cell,
                size,
                seconds: u16::try_from(seconds).map_err(|_| Unreadable::Malformed)?,
            }))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let Self(VisitedCell {
            cell,
            size,
            seconds,
        }) = self;
        begin_sequence(to, [false, false]);
        cell.write(to)?;
        begin_sequence(to, []);
        size.write(to)?;
        Ok(to.unsigned((*seconds).into(), 0, VisitedCell::MAX_SECONDS.into(), false)?)
    }
}

/// A session of a phone that moves, in a [`SourceContainer`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionToMove {
    /// The session.
    pub session: PduSessionId,
    /// Its flows, 1 to 64.
    pub flows: Vec<FlowToMove>,
    /// The radio bearers that carry them, at most 32. A gNB can leave them out.
    pub bearers: Vec<BearerToMove>,
}

impl Aper for SessionToMove {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_bearers]| {
            Ok(Self {
                session: Aper::read(from)?,
                flows: from.list(MAX_FLOWS)?,
                bearers: read_bearers(from, has_bearers)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [!self.bearers.is_empty()]);
        self.session.write(to)?;
        write_list(&self.flows, MAX_FLOWS, to)?;
        write_bearers(&self.bearers, to)
    }
}

/// What the old gNB tells the new one through the AMF (TS 38.413 §9.3.1.29).
///
/// The bearers of 4G and the way to treat the phone when it chooses a frequency are not
/// implemented. Decoding drops them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceContainer {
    /// `HandoverPreparationInformation` (TS 38.331 §11.2.2), with the capabilities of the phone
    /// and how it uses the radio.
    pub rrc: NasPdu,
    /// Its sessions, at most 256.
    pub sessions: Vec<SessionToMove>,
    /// The cell to which it moves.
    pub target: GlobalCell,
    /// The cells where it was, the latest first, 1 to 16 (§9.3.1.95).
    pub history: Vec<VisitedCell>,
}

impl Aper for SourceContainer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_sessions, has_4g_bearers, has_index]| {
            let rrc = Aper::read(from)?;
            let sessions = if has_sessions {
                from.list(MAX_SESSIONS)?
            } else {
                Vec::new()
            };
            if has_4g_bearers {
                skip_4g_bearers(from)?;
            }
            let target = Aper::read(from)?;
            if has_index {
                from.reader.unsigned(1, 256, true)?;
            }
            Ok(Self {
                rrc,
                sessions,
                target,
                history: from.list(MAX_CELLS)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let has_sessions = !self.sessions.is_empty();
        begin_sequence(to, [has_sessions, false, false]);
        self.rrc.write(to)?;
        if has_sessions {
            write_list(&self.sessions, MAX_SESSIONS, to)?;
        }
        self.target.write(to)?;
        write_list(&self.history, MAX_CELLS, to)
    }
}

/// What the new gNB tells the old one through the AMF (TS 38.413 §9.3.1.30).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetContainer {
    /// `HandoverCommand` (TS 38.331 §11.2.2), with the message that sends the phone to the new
    /// cell.
    pub rrc: NasPdu,
}

impl Aper for TargetContainer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                rrc: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.rrc.write(to)
    }
}
