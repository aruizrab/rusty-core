//! What the session messages carry (TS 38.413 §9.3.4): the parts that travel
//! between the SMF and the gNB, and that the AMF passes on unread.

use alloc::vec::Vec;
use core::{
    fmt,
    net::{Ipv4Addr, Ipv6Addr},
};

use oxirush_aper::{BitString, Writer};
use rusty_core_types::{PduSessionId, Qfi, Snssai, Teid};
use serde::{Deserialize, Serialize};

use super::{
    Cause, CauseProtocol, Criticality, CriticalityDiagnostics, EncodeError, Fault,
    HandoverAcceptedTransfer, HandoverCommandTransfer, HandoverRefusedTransfer,
    HandoverRequiredTransfer, IeDiagnostics, ModifyConfirmTransfer, ModifyIndicationTransfer,
    ModifyResponseTransfer, NasPdu, NotifyTransfer, PathNotSwitchedTransfer, PathSwitchTransfer,
    PathSwitchedTransfer, SourceContainer, TargetContainer, TriggeringMessage,
    aper::{Aper, Decoder, Read, Unreadable, Unwritable, Write, begin_sequence, write_list},
    elements::{encode, message_list},
    error::{Flaw, Header},
    ies::{self, Presence, Sending},
};
use crate::session::{
    Ambr, Arp, ArpPriority, BitRate, FiveQi, FlowRates, PriorityLevel, Protected, SecurityPolicy,
    SessionType, SliceRate, SliceRates,
};

/// `maxnoofPDUSessions` (TS 38.413 §9.4.7).
pub(crate) const MAX_SESSIONS: usize = 256;
/// `maxnoofQosFlows`.
pub(crate) const MAX_FLOWS: usize = 64;

/// The octets of a part that the AMF passes on unread, such as an encoded
/// [`SetupRequestTransfer`] for a gNB or a [`SourceContainer`] of one gNB for another.
///
/// `Debug` shows only the length, because nothing here knows what the octets hold.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Transfer(pub Vec<u8>);

impl fmt::Debug for Transfer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Transfer({} octets)", self.0.len())
    }
}

impl From<Vec<u8>> for Transfer {
    fn from(octets: Vec<u8>) -> Self {
        Self(octets)
    }
}

impl Aper for Transfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        NasPdu::read(from).map(|octets| Self(octets.0))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.octet_string(&self.0, 0, oxirush_aper::UNBOUNDED, false)?)
    }
}

/// A session that the gNB has to set up (TS 38.413 §9.2.1.1).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionToSetUp {
    /// The session. If one occurs twice or is set up already, the gNB reports that it
    /// failed (§8.2.1.4).
    pub session: PduSessionId,
    /// A NAS message for the phone, such as the one that accepts the session.
    pub nas: Option<NasPdu>,
    /// Its slice.
    pub slice: Snssai,
    /// An encoded [`SetupRequestTransfer`].
    pub transfer: Transfer,
}

impl Aper for SessionToSetUp {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_nas]| {
            Ok(Self {
                session: Aper::read(from)?,
                nas: from.optional(has_nas)?,
                slice: Aper::read(from)?,
                transfer: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.nas.is_some()]);
        self.session.write(to)?;
        self.nas.iter().try_for_each(|nas| nas.write(to))?;
        self.slice.write(to)?;
        self.transfer.write(to)
    }
}

/// A session, and what the SMF or the gNB says about it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionItem {
    /// The session.
    pub session: PduSessionId,
    /// The part that belongs to the list in which this is.
    pub transfer: Transfer,
}

impl Aper for SessionItem {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                session: Aper::read(from)?,
                transfer: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.session.write(to)?;
        self.transfer.write(to)
    }
}

/// A session in a list that says nothing else about it, such as that of §9.2.2.4.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ListedSession(pub PduSessionId);

impl Aper for ListedSession {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| Aper::read(from).map(Self))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.write(to)
    }
}

message_list! {
    SessionToSetUp, MAX_SESSIONS;
    SessionItem, MAX_SESSIONS;
    ListedSession, MAX_SESSIONS;
    QosFlow, MAX_FLOWS;
    FlowToModify, MAX_FLOWS;
}

impl Aper for PduSessionId {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        // A phone only uses 1 to 15, see `PduSessionId`.
        Self::new(u8::read(from)?).map_err(|_| Unreadable::NotUnderstood)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        self.get().write(to)
    }
}

/// Reads an INTEGER with an extension marker. A value after the marker belongs to
/// a later release.
fn extensible(from: &mut Decoder<'_>, lower: u64, upper: u64) -> Read<u64> {
    let value = from.reader.unsigned(lower, upper, true)?;
    if value < lower || value > upper {
        return Err(Unreadable::NotUnderstood);
    }
    Ok(value)
}

fn extensible_octet(from: &mut Decoder<'_>, upper: u8) -> Read<u8> {
    let value = extensible(from, 0, upper.into())?;
    u8::try_from(value).map_err(|_| Unreadable::Malformed)
}

impl Aper for Qfi {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Self::new(extensible_octet(from, 63)?).map_err(|_| Unreadable::Malformed)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.unsigned(self.get().into(), 0, 63, true)?)
    }
}

impl Aper for BitRate {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Self::new(extensible(from, 0, Self::MAX.get())?).ok_or(Unreadable::Malformed)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.unsigned(self.get(), 0, Self::MAX.get(), true)?)
    }
}

/// `UEAggregateMaximumBitRate` and `PDUSessionAggregateMaximumBitRate`, which have
/// the same fields.
impl Aper for Ambr {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                downlink: Aper::read(from)?,
                uplink: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.downlink.write(to)?;
        self.uplink.write(to)
    }
}

/// `UESliceMaximumBitRateItem` (§9.3.1.231), which is the same in `XnAP` (TS 38.423 §9.2.3.167).
impl Aper for SliceRate {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                slice: Aper::read(from)?,
                most: Ambr {
                    downlink: Aper::read(from)?,
                    uplink: Aper::read(from)?,
                },
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.slice.write(to)?;
        self.most.downlink.write(to)?;
        self.most.uplink.write(to)
    }
}

/// `UESliceMaximumBitRateList`.
impl Aper for SliceRates {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(Self(from.list(Self::MOST)?.into()))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        write_list(&self.0, Self::MOST, to)
    }
}

impl Aper for SessionType {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(match from.enumerated(5, 0)? {
            0 => Self::Ipv4,
            1 => Self::Ipv6,
            2 => Self::Ipv4v6,
            3 => Self::Ethernet,
            _ => Self::Unstructured,
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(*self as u64, 5, true);
        Ok(())
    }
}

/// Reads an ENUMERATED with two values, of which the second says yes.
fn read_yes(from: &mut Decoder<'_>) -> Read<bool> {
    Ok(from.enumerated(2, 0)? == 1)
}

/// How a protocol numbers the priorities 1 to 15 of flows, which is all that NGAP and `XnAP` differ
/// in when they describe a flow.
#[derive(Clone, Copy)]
pub(crate) struct PriorityRange {
    pub(crate) lowest: u64,
    pub(crate) is_extensible: bool,
}

/// `PriorityLevelARP` (TS 38.413 §9.3.1.19).
const PRIORITIES: PriorityRange = PriorityRange {
    lowest: 1,
    is_extensible: false,
};

fn read_arp(from: &mut Decoder<'_>, range: PriorityRange) -> Read<Arp> {
    from.sequence(|from, []| {
        let priority = (from.reader).unsigned(range.lowest, 15, range.is_extensible)?;
        let priority = u8::try_from(priority).ok().and_then(ArpPriority::new);
        Ok(Arp {
            priority: priority.ok_or(Unreadable::NotUnderstood)?,
            may_preempt: read_yes(from)?,
            preemptable: read_yes(from)?,
        })
    })
}

fn write_arp(arp: Arp, range: PriorityRange, to: &mut Writer<'_>) -> Write {
    begin_sequence(to, []);
    let priority = arp.priority.get().into();
    to.unsigned(priority, range.lowest, 15, range.is_extensible)?;
    to.index(arp.may_preempt.into(), 2, true);
    to.index(arp.preemptable.into(), 2, true);
    Ok(())
}

/// Where user traffic is sent: an IP address of the receiver and the number of the
/// tunnel there (TS 38.413 §9.3.2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Tunnel {
    /// The address.
    pub address: TunnelAddress,
    /// The tunnel.
    pub teid: Teid,
}

/// The address of a node that receives user traffic (TS 38.413 §9.3.2.4,
/// TS 38.414 §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TunnelAddress {
    /// IPv4.
    V4(Ipv4Addr),
    /// IPv6.
    V6(Ipv6Addr),
    /// Both, of which the sender can use either.
    Both(Ipv4Addr, Ipv6Addr),
}

impl Aper for TunnelAddress {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let bits = from.reader.bit_string(1, 160, true)?;
        if bits.len() % 8 != 0 {
            return Err(Unreadable::NotUnderstood);
        }
        let octets = bits.as_octets();
        if let Ok(v4) = <[u8; 4]>::try_from(octets) {
            Ok(Self::V4(v4.into()))
        } else if let Ok(v6) = <[u8; 16]>::try_from(octets) {
            Ok(Self::V6(v6.into()))
        } else if let Some((v4, v6)) = octets.split_first_chunk::<4>()
            && let Ok(v6) = <[u8; 16]>::try_from(v6)
        {
            Ok(Self::Both((*v4).into(), v6.into()))
        } else {
            Err(Unreadable::NotUnderstood)
        }
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let octets = match self {
            Self::V4(v4) => v4.octets().to_vec(),
            Self::V6(v6) => v6.octets().to_vec(),
            Self::Both(v4, v6) => [&v4.octets()[..], &v6.octets()].concat(),
        };
        Ok(to.bit_string(&BitString::from_octets(octets), 1, 160, true)?)
    }
}

impl Aper for Tunnel {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.choice(1)?;
        from.sequence(|from, []| {
            Ok(Self {
                address: Aper::read(from)?,
                teid: Teid(u32::from_be_bytes(from.reader.octet_array()?)),
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 2, false);
        begin_sequence(to, []);
        self.address.write(to)?;
        to.octet_array(&self.teid.0.to_be_bytes());
        Ok(())
    }
}

/// A flow that the gNB has to set up (TS 38.413 §9.3.4.1).
///
/// One whose treatment is described instead of numbered is not implemented and counts as not
/// understood. These are dropped, because the gNB may do without them: other values that replace those
/// of the 5QI than its priority level, hints for the gNB about the traffic, and the number of a 4G bearer. For a flow with
/// a guaranteed rate, these are dropped as well: how many packets may get lost, and other rates to fall back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct QosFlow {
    /// The flow.
    pub id: Qfi,
    /// How its traffic is treated.
    pub five_qi: FiveQi,
    /// Which flow goes first, if it is not [what the 5QI says](FiveQi::priority_level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<PriorityLevel>,
    /// What it may send, if it has a guaranteed rate. A 5QI that needs one
    /// ([`FiveQi::has_guaranteed_rate`]) can come without it. The gNB then reports that it could not
    /// set up the flow (§8.2.1.4). For a 5QI that has none ([`FiveQi::has_no_guaranteed_rate`]), the
    /// receiver ignores this (§9.3.1.12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rates: Option<FlowRates>,
    /// Whether the SMF wants to hear when the gNB cannot keep the guaranteed rate, and when it can again
    /// (TS 23.501 §5.7.2.4). Without `rates`, this does not reach the gNB.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub notifies: bool,
    /// Whether it goes first when there are not enough resources.
    pub arp: Arp,
}

/// The 5QI, and its priority level if that is another one than usual (§9.3.1.28).
fn read_five_qi(from: &mut Decoder<'_>) -> Read<(FiveQi, Option<PriorityLevel>)> {
    // `dynamic5QI` describes the treatment.
    if from.choice(2)? != 0 {
        return Err(Unreadable::NotUnderstood);
    }
    from.sequence(|from, [has_priority, has_window, has_burst]| {
        let number = extensible_octet(from, u8::MAX)?;
        let priority = has_priority.then(|| from.reader.unsigned(1, 127, true));
        let priority = priority.transpose()?;
        // The receiver may do without one that it does not know.
        let priority = priority.and_then(|level| PriorityLevel::new(u8::try_from(level).ok()?));
        for present in [has_window, has_burst] {
            if present {
                from.reader.unsigned(0, 4095, true)?;
            }
        }
        let five_qi = FiveQi::new(number).ok_or(Unreadable::NotUnderstood)?;
        Ok((five_qi, priority))
    })
}

/// `GBR-QosInformation` (§9.3.1.10), which is the same in `XnAP` (TS 38.423 §9.2.3.6): the rates, and whether
/// the SMF wants to hear about them.
struct Guarantee(FlowRates, bool);

impl Aper for Guarantee {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [wants_notice, downlink_loss, uplink_loss]| {
            let rates = FlowRates {
                maximum_downlink: Aper::read(from)?,
                maximum_uplink: Aper::read(from)?,
                guaranteed_downlink: Aper::read(from)?,
                guaranteed_uplink: Aper::read(from)?,
            };
            if wants_notice {
                from.enumerated(1, 0)?;
            }
            for present in [downlink_loss, uplink_loss] {
                if present {
                    from.reader.unsigned(0, 1000, true)?;
                }
            }
            Ok(Self(rates, wants_notice))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let Self(rates, wants_notice) = self;
        begin_sequence(to, [*wants_notice, false, false]);
        rates.maximum_downlink.write(to)?;
        rates.maximum_uplink.write(to)?;
        rates.guaranteed_downlink.write(to)?;
        rates.guaranteed_uplink.write(to)?;
        if *wants_notice {
            to.index(0, 1, true);
        }
        Ok(())
    }
}

/// `QosFlowLevelQosParameters`: how a flow is treated.
pub(crate) struct Treatment {
    five_qi: FiveQi,
    priority: Option<PriorityLevel>,
    arp: Arp,
    guarantee: Option<Guarantee>,
}

impl Treatment {
    pub(crate) fn of(self, id: Qfi) -> QosFlow {
        let (rates, notifies) = (self.guarantee).map_or_default(|it| (Some(it.0), it.1));
        QosFlow {
            id,
            five_qi: self.five_qi,
            priority: self.priority,
            rates,
            notifies,
            arp: self.arp,
        }
    }
}

pub(crate) fn read_treatment(from: &mut Decoder<'_>, priorities: PriorityRange) -> Read<Treatment> {
    from.sequence(|from, [has_rates, reflective, more_likely]| {
        let (five_qi, priority) = read_five_qi(from)?;
        let arp = read_arp(from, priorities)?;
        let guarantee = has_rates.then(|| Aper::read(from)).transpose()?;
        for present in [reflective, more_likely] {
            if present {
                from.enumerated(1, 0)?;
            }
        }
        let guarantee = guarantee.filter(|_| !five_qi.has_no_guaranteed_rate());
        Ok(Treatment {
            five_qi,
            priority,
            arp,
            guarantee,
        })
    })
}

impl QosFlow {
    pub(crate) fn read_with(from: &mut Decoder<'_>, priorities: PriorityRange) -> Read<Self> {
        from.sequence(|from, [has_bearer]| {
            let id = Aper::read(from)?;
            let treatment = read_treatment(from, priorities)?;
            if has_bearer {
                from.reader.unsigned(0, 15, true)?;
            }
            Ok(treatment.of(id))
        })
    }

    pub(crate) fn write_with(self, priorities: PriorityRange, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [false]);
        self.write_fields(priorities, to)
    }

    pub(crate) fn write_fields(self, priorities: PriorityRange, to: &mut Writer<'_>) -> Write {
        self.id.write(to)?;
        begin_sequence(to, [self.rates.is_some(), false, false]);
        to.index(0, 3, false);
        begin_sequence(to, [self.priority.is_some(), false, false]);
        to.unsigned(self.five_qi.get().into(), 0, 255, true)?;
        if let Some(level) = self.priority {
            to.unsigned(level.get().into(), 1, 127, true)?;
        }
        write_arp(self.arp, priorities, to)?;
        (self.rates).map_or(Ok(()), |rates| Guarantee(rates, self.notifies).write(to))
    }
}

/// `QosFlowAddOrModifyRequestItem`. The SMF can leave out how the flow is treated, to say
/// something about it that is not implemented. That counts as not understood.
pub(super) struct FlowToModify(pub(super) QosFlow);

impl Aper for FlowToModify {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_treatment, has_bearer]| {
            let id = Aper::read(from)?;
            let treatment = has_treatment.then(|| read_treatment(from, PRIORITIES));
            let treatment = treatment.transpose()?;
            if has_bearer {
                from.reader.unsigned(0, 15, true)?;
            }
            let treatment = treatment.ok_or(Unreadable::NotUnderstood)?;
            Ok(Self(treatment.of(id)))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [true, false]);
        self.0.write_fields(PRIORITIES, to)
    }
}

impl Aper for QosFlow {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Self::read_with(from, PRIORITIES)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        self.write_with(PRIORITIES, to)
    }
}

/// Why a [`Transfer`] was not accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferError {
    fault: Fault,
    elements: Vec<IeDiagnostics>,
}

impl TransferError {
    /// What is wrong.
    #[must_use]
    pub const fn fault(&self) -> Fault {
        self.fault
    }

    /// The information elements that are missing or not understood, as far as the
    /// fault can be pinned to one.
    #[must_use]
    pub fn elements(&self) -> &[IeDiagnostics] {
        &self.elements
    }

    /// The cause to report.
    #[must_use]
    pub const fn cause(&self) -> Cause {
        Cause::Protocol(match self.fault {
            Fault::Malformed => CauseProtocol::TransferSyntaxError,
            Fault::Elements | Fault::UnknownProcedure => CauseProtocol::AbstractSyntaxErrorReject,
            Fault::FalselyConstructed => {
                CauseProtocol::AbstractSyntaxErrorFalselyConstructedMessage
            }
            Fault::TooLong => CauseProtocol::Unspecified,
        })
    }

    /// What the gNB answers about a session whose [`SetupRequestTransfer`] or
    /// [`ModifyRequestTransfer`](super::ModifyRequestTransfer) has this fault. The other sessions of the message are not affected.
    #[must_use]
    pub fn setup_failure(&self) -> SetupFailureTransfer {
        SetupFailureTransfer {
            cause: self.cause(),
            diagnostics: (!self.elements.is_empty()).then(|| CriticalityDiagnostics {
                elements: self.elements.clone(),
                ..CriticalityDiagnostics::default()
            }),
        }
    }
}

impl From<Flaw> for TransferError {
    fn from(error: Flaw) -> Self {
        Self {
            fault: error.fault,
            elements: error.elements,
        }
    }
}

impl From<Unreadable> for TransferError {
    fn from(error: Unreadable) -> Self {
        let fault = match error {
            Unreadable::Malformed => Fault::Malformed,
            Unreadable::NotUnderstood => Fault::Elements,
        };
        Self {
            fault,
            elements: Vec::new(),
        }
    }
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.fault {
            Fault::TooLong => "session information is too long",
            Fault::Malformed => "session information is malformed",
            Fault::Elements | Fault::UnknownProcedure => {
                "session information misses elements, or has some that are not understood"
            }
            Fault::FalselyConstructed => {
                "session information has elements out of order or repeated"
            }
        })?;
        for element in &self.elements {
            write!(f, ", {element}")?;
        }
        Ok(())
    }
}

impl core::error::Error for TransferError {}

/// What the SMF asks of the gNB for a new session (TS 38.413 §9.3.4.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupRequestTransfer {
    /// The most that its flows without a guaranteed rate may use together. A gNB
    /// refuses the session if it has such a flow but not this (§8.2.1.4).
    pub ambr: Option<Ambr>,
    /// Where the gNB sends what comes from the phone.
    pub uplink: Tunnel,
    /// What the session carries.
    pub session_type: SessionType,
    /// How the radio protects its packets. If absent, the gNB decides.
    pub security: Option<SecurityPolicy>,
    /// Its flows, 1 to 64.
    pub flows: Vec<QosFlow>,
}

impl SetupRequestTransfer {
    const AMBR: u16 = 130;
    const UPLINK: u16 = 139;
    const SESSION_TYPE: u16 = 134;
    const SECURITY: u16 = 138;
    const FLOWS: u16 = 136;

    /// Only gives the errors something to point to. It is not part of the octets.
    const HEADER: Header = Header {
        procedure_code: 29,
        triggering_message: TriggeringMessage::Initiating,
        criticality: Criticality::Reject,
    };

    /// Decodes the octets of a [`Transfer`].
    ///
    /// # Errors
    ///
    /// If they cannot be accepted. [`TransferError::setup_failure`] gives the answer.
    pub fn decode(octets: &[u8]) -> Result<Self, TransferError> {
        fn required<T: Aper>(ies: &mut ies::Received<'_>, id: u16) -> Result<Option<T>, Flaw> {
            ies.value(id, Criticality::Reject, Presence::Required)
        }

        check_length(octets)?;
        let mut ies = ies::Received::read(Self::HEADER, octets)?;
        let ambr = ies.value(Self::AMBR, Criticality::Reject, Presence::Optional)?;
        let uplink = required(&mut ies, Self::UPLINK)?;
        let session_type = required(&mut ies, Self::SESSION_TYPE)?;
        let security = ies.value(Self::SECURITY, Criticality::Reject, Presence::Optional)?;
        let flows = required(&mut ies, Self::FLOWS)?;
        // What the sender wants to hear about has no place in the answer, and the
        // specification gives no element of this list that criticality.
        ies.finish(&[
            Self::AMBR,
            Self::UPLINK,
            Self::SESSION_TYPE,
            Self::SECURITY,
            Self::FLOWS,
        ])?;
        let (Some(uplink), Some(session_type), Some(flows)) = (uplink, session_type, flows) else {
            // Never here, because `finish` fails if one is missing.
            return Err(ies.error(Fault::Elements).into());
        };
        Ok(Self {
            ambr,
            uplink,
            session_type,
            security,
            flows,
        })
    }

    /// Encodes it for a [`SessionToSetUp`].
    ///
    /// # Errors
    ///
    /// If the number of flows is not from 1 to 64.
    pub fn encode(&self) -> Result<Transfer, EncodeError> {
        let mut ies = Sending::default();
        let (reject, required) = (Criticality::Reject, Presence::Required);
        ies.value(
            ("ambr", Self::AMBR),
            reject,
            Presence::Optional,
            self.ambr.as_ref(),
        )?;
        ies.value(
            ("uplink", Self::UPLINK),
            reject,
            required,
            Some(&self.uplink),
        )?;
        ies.value(
            ("session_type", Self::SESSION_TYPE),
            reject,
            required,
            Some(&self.session_type),
        )?;
        ies.value(
            ("security", Self::SECURITY),
            reject,
            Presence::Optional,
            self.security.as_ref(),
        )?;
        ies.value(("flows", Self::FLOWS), reject, required, Some(&self.flows))?;
        ies.elements().map(Transfer)
    }
}

/// Longer ones than a message can be are refused unread, like messages.
pub(super) fn check_length(octets: &[u8]) -> Result<(), TransferError> {
    if octets.len() > crate::MAX_MESSAGE_LEN {
        return Err(Flaw::early(Fault::TooLong).into());
    }
    Ok(())
}

/// Reads a part that is a SEQUENCE.
fn decode<T: Aper>(octets: &[u8]) -> Result<T, TransferError> {
    check_length(octets)?;
    let (value, mut not_understood) = Decoder::whole(octets)?;
    // Nothing answers these parts, so there is nobody to tell about the others.
    not_understood.retain(|element| element.criticality == Criticality::Reject);
    if !not_understood.is_empty() {
        return Err(TransferError {
            fault: Fault::Elements,
            elements: not_understood,
        });
    }
    Ok(value)
}

macro_rules! sequence_transfers {
    ($($name:ident, $errors:literal;)*) => {$(
        impl $name {
            /// Decodes the octets of a [`Transfer`].
            ///
            /// # Errors
            ///
            /// If they cannot be accepted.
            pub fn decode(octets: &[u8]) -> Result<Self, TransferError> {
                decode(octets)
            }

            /// Encodes it for the message that carries it.
            ///
            /// # Errors
            ///
            #[doc = $errors]
            pub fn encode(&self) -> Result<Transfer, EncodeError> {
                encode(self)
                    .map(Transfer)
                    .map_err(|_| EncodeError::Invalid("transfer"))
            }
        }
    )*};
}

sequence_transfers! {
    SetupResponseTransfer, "If there is no flow, or more than 64 in one list.";
    ModifyResponseTransfer, "If there are more than 64 flows in one list.";
    NotifyTransfer, "If there are more than 64 flows in one list.";
    ModifyIndicationTransfer, "If there is no flow, or more than 64.";
    ModifyConfirmTransfer, "If there is no flow, or more than 64 in one list.";
    SetupFailureTransfer, "If there are more than 256 elements in the diagnostics.";
    ReleaseCommandTransfer, "Never, but the other parts have errors.";
    ReleaseResponseTransfer, "Never, but the other parts have errors.";
    HandoverRequiredTransfer, "Never, but the other parts have errors.";
    HandoverAcceptedTransfer, "If there is no flow, more than 64 in one list, or more than 32 bearers.";
    HandoverCommandTransfer, "If there are more than 64 flows or 32 bearers.";
    HandoverRefusedTransfer, "Never, but the other parts have errors.";
    SourceContainer, "If there are more than 256 sessions, a session or a bearer has no flow or more than 64, a session has more than 32 bearers, the number of cells is not from 1 to 16, or the phone was longer in one than [`VisitedCell::MAX_SECONDS`](super::VisitedCell::MAX_SECONDS).";
    TargetContainer, "Never, but the other parts have errors.";
    PathSwitchTransfer, "If there is no flow, or more than 64.";
    PathSwitchedTransfer, "Never, but the other parts have errors.";
    PathNotSwitchedTransfer, "Never, but the other parts have errors.";
}

/// The gNB set a session up (TS 38.413 §9.3.4.2).
///
/// More than one tunnel answers a request that [`SetupRequestTransfer`] cannot make. It counts as
/// not understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupResponseTransfer {
    /// Where the UPF sends what goes to the phone.
    pub downlink: Tunnel,
    /// The flows that use the tunnel, 1 to 64.
    pub flows: Vec<Qfi>,
    /// How the gNB protects the packets. It has to say so if something was only preferred.
    pub protected: Option<Protected>,
    /// The flows that could not be set up, and why, at most 64.
    pub failed_flows: Vec<(Qfi, Cause)>,
}

/// `AssociatedQosFlowItem`. It can say that a flow uses the tunnel in one direction
/// only, which matters with several tunnels and is dropped.
pub(super) struct UsedBy(pub(super) Qfi);

impl Aper for UsedBy {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_direction]| {
            let flow = Aper::read(from)?;
            if has_direction {
                from.enumerated(2, 0)?;
            }
            Ok(Self(flow))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [false]);
        self.0.write(to)
    }
}

/// Reads a tunnel and the flows that use it, `QosFlowPerTNLInformation`.
pub(super) fn read_tunnel_with_flows(from: &mut Decoder<'_>) -> Read<(Tunnel, Vec<Qfi>)> {
    from.sequence(|from, []| {
        let tunnel = Aper::read(from)?;
        let flows = from.list::<UsedBy>(MAX_FLOWS)?.into_iter();
        Ok((tunnel, flows.map(|UsedBy(flow)| flow).collect()))
    })
}

/// Writes what [`read_tunnel_with_flows`] reads.
pub(super) fn write_tunnel_with_flows(
    tunnel: &Tunnel,
    flows: &[Qfi],
    to: &mut Writer<'_>,
) -> Write {
    begin_sequence(to, []);
    tunnel.write(to)?;
    let flows: Vec<_> = flows.iter().copied().map(UsedBy).collect();
    write_list(&flows, MAX_FLOWS, to)
}

/// `QosFlowWithCauseItem`.
struct Failed(Qfi, Cause);

impl Aper for Failed {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| Ok(Self(Aper::read(from)?, Aper::read(from)?)))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.write(to)?;
        self.1.write(to)
    }
}

/// Reads a `QosFlowListWithCause` if it is there.
pub(super) fn read_failed_flows(
    from: &mut Decoder<'_>,
    is_present: bool,
) -> Read<Vec<(Qfi, Cause)>> {
    if !is_present {
        return Ok(Vec::new());
    }
    let failed = from.list::<Failed>(MAX_FLOWS)?.into_iter();
    Ok(failed.map(|Failed(flow, cause)| (flow, cause)).collect())
}

/// Writes a `QosFlowListWithCause` unless it is empty.
pub(super) fn write_failed_flows(flows: &[(Qfi, Cause)], to: &mut Writer<'_>) -> Write {
    if flows.is_empty() {
        return Ok(());
    }
    let failed = flows.iter();
    let failed: Vec<_> = failed.map(|(flow, cause)| Failed(*flow, *cause)).collect();
    write_list(&failed, MAX_FLOWS, to)
}

impl Aper for SetupResponseTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [more_tunnels, is_protected, has_failed]| {
            let (downlink, flows) = read_tunnel_with_flows(from)?;
            if more_tunnels {
                return Err(Unreadable::NotUnderstood);
            }
            Ok(Self {
                downlink,
                flows,
                protected: from.optional(is_protected)?,
                failed_flows: read_failed_flows(from, has_failed)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let has_failed = !self.failed_flows.is_empty();
        begin_sequence(to, [false, self.protected.is_some(), has_failed]);
        write_tunnel_with_flows(&self.downlink, &self.flows, to)?;
        (self.protected.iter()).try_for_each(|protected| protected.write(to))?;
        write_failed_flows(&self.failed_flows, to)
    }
}

/// The gNB could not set a session up (TS 38.413 §9.3.4.16), or not change it (§9.3.4.17),
/// which has the same fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupFailureTransfer {
    /// Why.
    pub cause: Cause,
    /// What the gNB did not understand in the request.
    pub diagnostics: Option<CriticalityDiagnostics>,
}

impl Aper for SetupFailureTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_diagnostics]| {
            Ok(Self {
                cause: Aper::read(from)?,
                diagnostics: from.optional(has_diagnostics)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.diagnostics.is_some()]);
        self.cause.write(to)?;
        (self.diagnostics.iter()).try_for_each(|diagnostics| diagnostics.write(to))
    }
}

/// The SMF asks the gNB to release a session (TS 38.413 §9.3.4.12), or the gNB let it go by itself
/// (§9.3.4.13). Both types have the same fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseCommandTransfer {
    /// Why.
    pub cause: Cause,
}

impl Aper for ReleaseCommandTransfer {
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

/// The gNB released a session (TS 38.413 §9.3.4.21). It says nothing else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReleaseResponseTransfer;

impl Aper for ReleaseResponseTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|_, []| Ok(Self))
    }

    fn write(&self, to: &mut Writer<'_>) -> Result<(), Unwritable> {
        begin_sequence(to, []);
        Ok(())
    }
}
