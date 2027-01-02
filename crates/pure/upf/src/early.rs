//! Keeps what comes from a gNB before the SMF has said that the phone is there.
//!
//! After a handover, the new gNB sends the packets of the phone at once, and the SMF hears of it
//! later (TS 23.502 §4.9.1.2.3, figure). A new session is similar. A UPF that checks who sends
//! ([`Config::checks_senders`](crate::Config::checks_senders)) cannot tell such a gNB from a
//! stranger yet. This way to solve it is our own.

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    gtpu::{PduSessionContainer, Uplink},
    pfcp::Seid,
    rate::Way,
    traffic::{Example, IpPacket},
};
use rusty_core_node::{Ctx, NodeId, TimerId};
use rusty_core_types::{Qfi, Teid};
use serde::{Deserialize, Serialize};

use crate::{
    DropReason, Event, Timer, Upf,
    forwarding::{Origin, UserPacket},
};

/// How long packets wait for the SMF. Far longer than a path switch takes.
const PATIENCE: Duration = Duration::from_secs(1);

/// How many wait for one session. More are dropped.
const MAX_OF_SESSION: usize = 32;

/// How many wait in total, so that strangers cannot fill the memory.
const MAX_IN_TOTAL: usize = 1024;

/// The packets of a session that wait.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Early {
    /// The oldest first.
    packets: Vec<EarlyPacket>,
    timer: TimerId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct EarlyPacket {
    gnb: NodeId,
    tunnel: Teid,
    flow: Option<Qfi>,
    packet: IpPacket,
}

impl Upf {
    /// Keeps a packet from a gNB that has nothing to do with this session so far.
    pub(crate) fn keep_early(
        &mut self,
        (id, gnb): (Seid, NodeId),
        (tunnel, flow): (Teid, Option<Qfi>),
        packet: &UserPacket<'_>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let in_total: usize = self.early.values().map(|early| early.packets.len()).sum();
        let of_session = self.early.get(&id).map_or(0, |early| early.packets.len());
        // One without content measures delays, so it is of no use later.
        let is_useful = !packet.octets.is_empty();
        if in_total >= MAX_IN_TOTAL || of_session >= MAX_OF_SESSION || !is_useful {
            self.drop(Some(id), DropReason::WrongSender, packet.amount(), ctx);
            return;
        }
        let early = self.early.entry(id).or_insert_with(|| Early {
            packets: Vec::new(),
            timer: ctx.set_timer(PATIENCE, Timer::Early(id)),
        });
        early.packets.push(EarlyPacket {
            gnb,
            tunnel,
            flow,
            packet: IpPacket {
                octets: packet.octets.to_vec(),
                stands_for: packet.stands_for.map(Example::at_once),
                departure: packet.departure.copied().map(Box::new),
            },
        });
        let amount = packet.amount();
        ctx.emit(|| Event::Buffered {
            session: id,
            amount,
        });
    }

    /// The SMF changed the session. Forwards what waits, if it comes from where the phone is now.
    pub(crate) fn forward_early(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        let Some(early) = self.early.get_mut(&id) else {
            return;
        };
        let waiting = core::mem::take(&mut early.packets).into_iter();
        let is_known = |early: &EarlyPacket| self.may_send(early.gnb, id, early.tunnel);
        let (known, unknown): (Vec<_>, Vec<_>) = waiting.partition(is_known);
        if let Some(early) = self.early.get_mut(&id)
            && !unknown.is_empty()
        {
            early.packets = unknown;
        } else if let Some(early) = self.early.remove(&id) {
            ctx.cancel_timer(early.timer);
        }
        for early in known {
            let origin = Origin::Tunnel(Way::Uplink, early.tunnel, early.flow);
            let container = early.flow.map(Uplink::new);
            let packet = UserPacket {
                container: container.map(PduSessionContainer::Uplink),
                ..UserPacket::from(&early.packet)
            };
            self.forward(&[id], &origin, &packet, ctx);
        }
    }

    /// Drops what waits: the time is over, or the session ends.
    pub(crate) fn give_up_early(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        let Some(early) = self.early.remove(&id) else {
            return;
        };
        ctx.cancel_timer(early.timer);
        for early in early.packets {
            let amount = UserPacket::from(&early.packet).amount();
            self.drop(Some(id), DropReason::WrongSender, amount, ctx);
        }
    }
}
