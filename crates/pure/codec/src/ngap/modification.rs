//! What the messages about a change of a session carry (TS 38.413 §9.2.1.5, §9.2.1.6, §9.2.1.8 and
//! §9.2.1.9).

use alloc::vec::Vec;

use oxirush_aper::Writer;
use rusty_core_types::{PduSessionId, Qfi};

use super::{
    Cause, Criticality, EncodeError, NasPdu, QosFlow, Transfer, TransferError, TriggeringMessage,
    Tunnel,
    aper::{Aper, Decoder, Read, Unreadable, Write, begin_sequence, write_list},
    elements::message_list,
    error::Header,
    handover::{read_listed_flows, write_listed_flows},
    ies::{self, Presence, Sending},
    session::{
        FlowToModify, MAX_FLOWS, MAX_SESSIONS, check_length, read_failed_flows,
        read_tunnel_with_flows, write_failed_flows, write_tunnel_with_flows,
    },
};
use crate::session::Ambr;

/// A session that the gNB has to change (TS 38.413 §9.2.1.5).
///
/// Another slice for it is not implemented and counts as not understood.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionToModify {
    /// The session.
    pub session: PduSessionId,
    /// A NAS message for the phone, such as the one that tells it about the change. The gNB
    /// passes it on only if it can do at least a part of the change (§8.2.3.2).
    pub nas: Option<NasPdu>,
    /// An encoded [`ModifyRequestTransfer`].
    pub transfer: Transfer,
}

impl Aper for SessionToModify {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_nas]| {
            Ok(Self {
                session: Aper::read(from)?,
                nas: from.optional(has_nas)?,
                transfer: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.nas.is_some()]);
        self.session.write(to)?;
        self.nas.iter().try_for_each(|nas| nas.write(to))?;
        self.transfer.write(to)
    }
}

message_list! {
    SessionToModify, MAX_SESSIONS;
}

/// What the SMF wants to be different in a session (TS 38.413 §9.3.4.3).
///
/// To move or add tunnels is not implemented. A request for that is not understood.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModifyRequestTransfer {
    /// The most that its flows without a guaranteed rate may use together, if that changes.
    pub ambr: Option<Ambr>,
    /// The flows to add or to change, at most 64. Each replaces all that the gNB knows about
    /// a flow with this number.
    pub flows: Vec<QosFlow>,
    /// The flows to give up, and why, at most 64.
    pub released: Vec<(Qfi, Cause)>,
}

/// A `QosFlowListWithCause`.
struct Released(Vec<(Qfi, Cause)>);

impl Aper for Released {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        read_failed_flows(from, true).map(Self)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        write_failed_flows(&self.0, to)
    }
}

impl ModifyRequestTransfer {
    const AMBR: u16 = 130;
    const FLOWS: u16 = 135;
    const RELEASED: u16 = 137;

    /// Only gives the errors something to point to. It is not part of the octets.
    const HEADER: Header = Header {
        procedure_code: 26,
        triggering_message: TriggeringMessage::Initiating,
        criticality: Criticality::Reject,
    };

    /// Decodes the octets of a [`Transfer`].
    ///
    /// # Errors
    ///
    /// If they cannot be accepted. [`TransferError::setup_failure`] gives the answer.
    pub fn decode(octets: &[u8]) -> Result<Self, TransferError> {
        check_length(octets)?;
        let (reject, optional) = (Criticality::Reject, Presence::Optional);
        let mut ies = ies::Received::read(Self::HEADER, octets)?;
        let ambr = ies.value(Self::AMBR, reject, optional)?;
        let flows: Option<Vec<FlowToModify>> = ies.value(Self::FLOWS, reject, optional)?;
        let released: Option<Released> = ies.value(Self::RELEASED, reject, optional)?;
        ies.finish(&[Self::AMBR, Self::FLOWS, Self::RELEASED])?;
        let flows = flows.unwrap_or_default().into_iter();
        Ok(Self {
            ambr,
            flows: flows.map(|FlowToModify(flow)| flow).collect(),
            released: released.map_or_else(Vec::new, |Released(flows)| flows),
        })
    }

    /// Encodes it for a [`SessionToModify`].
    ///
    /// # Errors
    ///
    /// If there are more than 64 flows of a kind.
    pub fn encode(&self) -> Result<Transfer, EncodeError> {
        let (reject, optional) = (Criticality::Reject, Presence::Optional);
        let flows: Vec<_> = self.flows.iter().copied().map(FlowToModify).collect();
        let flows = (!flows.is_empty()).then_some(flows);
        let mut ies = Sending::default();
        ies.value(("ambr", Self::AMBR), reject, optional, self.ambr.as_ref())?;
        ies.value(("flows", Self::FLOWS), reject, optional, flows.as_ref())?;
        let released = (!self.released.is_empty()).then(|| Released(self.released.clone()));
        let place = ("released", Self::RELEASED);
        ies.value(place, reject, optional, released.as_ref())?;
        ies.elements().map(Transfer)
    }
}

/// What the gNB changed in a session (TS 38.413 §9.3.4.4).
///
/// The gNB can also move or add tunnels. That is not implemented and counts as not
/// understood.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModifyResponseTransfer {
    /// The flows that are added or changed, at most 64.
    pub flows: Vec<Qfi>,
    /// The flows that stay as they were, and why, at most 64.
    pub failed_flows: Vec<(Qfi, Cause)>,
}

impl Aper for ModifyResponseTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(
            |from, [downlink, uplink, has_flows, more_tunnels, has_failed]| {
                if downlink || uplink || more_tunnels {
                    return Err(Unreadable::NotUnderstood);
                }
                let flows = has_flows.then(|| read_listed_flows(from)).transpose()?;
                Ok(Self {
                    flows: flows.unwrap_or_default(),
                    failed_flows: read_failed_flows(from, has_failed)?,
                })
            },
        )
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let (has_flows, has_failed) = (!self.flows.is_empty(), !self.failed_flows.is_empty());
        begin_sequence(to, [false, false, has_flows, false, has_failed]);
        if has_flows {
            write_listed_flows(&self.flows, to)?;
        }
        write_failed_flows(&self.failed_flows, to)
    }
}

/// What became of the flows of a session without a request (TS 38.413 §9.3.4.5).
///
/// The gNB can also say what it offers instead of new values that it did not accept after a path switch,
/// and which one of several other rates it keeps. Both are dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotifyTransfer {
    /// The flows whose guaranteed rate the gNB cannot keep any more, with `false`, or can keep again, with
    /// `true`, at most 64.
    pub kept: Vec<(Qfi, bool)>,
    /// The flows that it let go, and why, at most 64.
    pub released: Vec<(Qfi, Cause)>,
}

/// `QosFlowNotifyItem`.
struct Notified(Qfi, bool);

impl Aper for Notified {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let flow = Aper::read(from)?;
            Ok(Self(flow, from.enumerated(2, 0)? == 0))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.write(to)?;
        to.index((!self.1).into(), 2, true);
        Ok(())
    }
}

impl Aper for NotifyTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_kept, has_released]| {
            let kept = has_kept.then(|| from.list::<Notified>(MAX_FLOWS));
            let kept = kept.transpose()?.unwrap_or_default().into_iter();
            Ok(Self {
                kept: kept
                    .map(|Notified(flow, is_kept)| (flow, is_kept))
                    .collect(),
                released: read_failed_flows(from, has_released)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [!self.kept.is_empty(), !self.released.is_empty()]);
        if !self.kept.is_empty() {
            let kept = self.kept.iter();
            let kept: Vec<_> = kept
                .map(|(flow, is_kept)| Notified(*flow, *is_kept))
                .collect();
            write_list(&kept, MAX_FLOWS, to)?;
        }
        write_failed_flows(&self.released, to)
    }
}

/// Where the gNB wants the packets of a session from now on (TS 38.413 §9.3.4.6).
///
/// The flows of a session could go to several tunnels. That is not implemented (#1053) and counts as not
/// understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModifyIndicationTransfer {
    /// Where the UPF sends what goes to the phone.
    pub downlink: Tunnel,
    /// The flows that use the tunnel, 1 to 64.
    pub flows: Vec<Qfi>,
}

impl Aper for ModifyIndicationTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [more_tunnels]| {
            let (downlink, flows) = read_tunnel_with_flows(from)?;
            if more_tunnels {
                return Err(Unreadable::NotUnderstood);
            }
            Ok(Self { downlink, flows })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [false]);
        write_tunnel_with_flows(&self.downlink, &self.flows, to)
    }
}

/// The UPF sends them there (TS 38.413 §9.3.4.7).
///
/// More tunnels answer a request that [`ModifyIndicationTransfer`] cannot make. They count as not
/// understood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModifyConfirmTransfer {
    /// The flows that use the new tunnel, 1 to 64.
    pub flows: Vec<Qfi>,
    /// Where the gNB sends what comes from the phone.
    pub uplink: Tunnel,
    /// The flows that stay as they were, and why, at most 64.
    pub failed_flows: Vec<(Qfi, Cause)>,
}

/// `QosFlowModifyConfirmItem`.
struct Confirmed(Qfi);

impl Aper for Confirmed {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| Aper::read(from).map(Self))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.write(to)
    }
}

impl Aper for ModifyConfirmTransfer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [more_tunnels, has_failed]| {
            let flows = from.list::<Confirmed>(MAX_FLOWS)?.into_iter();
            let uplink = Aper::read(from)?;
            if more_tunnels {
                return Err(Unreadable::NotUnderstood);
            }
            Ok(Self {
                flows: flows.map(|Confirmed(flow)| flow).collect(),
                uplink,
                failed_flows: read_failed_flows(from, has_failed)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [false, !self.failed_flows.is_empty()]);
        let flows: Vec<_> = self.flows.iter().copied().map(Confirmed).collect();
        write_list(&flows, MAX_FLOWS, to)?;
        self.uplink.write(to)?;
        write_failed_flows(&self.failed_flows, to)
    }
}
