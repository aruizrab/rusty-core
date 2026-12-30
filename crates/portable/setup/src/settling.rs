//! What short delays change about what should come out of a run.
//!
//! Without delays, everything that follows from an order happens at the same moment. With them, it takes a while,
//! so what happens within that while of each other can meet on the way.

use std::{collections::BTreeMap, net::Ipv4Addr, time::Duration};

use rusty_core_codec::{gtpu, nas::sm::PduAddress, traffic::Ipv4Header};
use rusty_core_gnb::{self as gnb, Downlink, Uplink};
use rusty_core_node::{EventKind, Input, NodeId, RunEvent, Time};
use rusty_core_ue as ue;
use rusty_core_upf as upf;
use serde::{Deserialize, Serialize};

use crate::{Event, Message, Timer};

/// Which phones and gNBs may still be in the middle of something.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Settling {
    /// How long it can take until everything is done that follows from an order. Zero without delays, and then nothing
    /// is remembered here.
    within: Duration,
    /// When each phone last exchanged signaling with a gNB.
    signaled: BTreeMap<NodeId, Time>,
    /// Who got each address last.
    addresses: BTreeMap<Ipv4Addr, NodeId>,
    /// The phone whose user packet a node has just got.
    carried: Option<NodeId>,
}

impl Settling {
    pub(crate) const fn within(&self) -> Duration {
        self.within
    }

    /// There can be delays with which it takes so long.
    pub(crate) fn allow(&mut self, within: Duration) {
        self.within = self.within.max(within);
    }

    /// Whether something may still go on that began then.
    pub(crate) fn may_go_on(&self, since: Time, now: Time) -> bool {
        !self.within.is_zero() && now.since(since) <= self.within
    }

    /// Whether the phone may be in the middle of something, such as a handover.
    pub(crate) fn is_changing(&self, phone: NodeId, now: Time) -> bool {
        let last = self.signaled.get(&phone);
        last.is_some_and(|&last| self.may_go_on(last, now))
    }

    /// Something happens. Returns the phone that misses something because it met a change on the way, such as a
    /// packet that came where the phone no longer is, or not yet.
    pub(crate) fn observe(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
    ) -> Option<NodeId> {
        if self.within.is_zero() {
            return None;
        }
        match &event.kind {
            EventKind::Sent { to, message } => {
                let phone = match message.with_keys() {
                    Message::Uplink(uplink) if !matches!(uplink, Uplink::Data { .. }) => event.node,
                    Message::Downlink(down) if !matches!(down, Downlink::Data { .. }) => *to,
                    _ => return None,
                };
                self.signaled.insert(phone, event.time);
            }
            EventKind::Input(Input::Message { from, message }) => {
                self.carried = match message.with_keys() {
                    Message::Uplink(Uplink::Data { .. }) => Some(*from),
                    Message::Downlink(Downlink::Data { .. }) => Some(event.node),
                    Message::N3(datagram) | Message::XnU(datagram) => {
                        self.phone_in_tunnel(&datagram.octets)
                    }
                    Message::N6(packet) => self.phone_in(&packet.octets),
                    _ => None,
                };
            }
            EventKind::Input(_) => self.carried = None,
            EventKind::Reported(Event::Phone(ue::Event::SessionOpened {
                address: Some(PduAddress::V4(address) | PduAddress::V4v6(address, _)),
                ..
            })) => {
                self.addresses.insert(*address, event.node);
            }
            EventKind::Reported(Event::Phone(report)) if is_cut_off(report) => {
                return Some(event.node).filter(|&phone| self.is_changing(phone, event.time));
            }
            EventKind::Reported(event_of_node) if is_late(event_of_node) => {
                return self
                    .carried
                    .filter(|&phone| self.is_changing(phone, event.time));
            }
            _ => {}
        }
        None
    }

    fn phone_in_tunnel(&self, octets: &[u8]) -> Option<NodeId> {
        match gtpu::Packet::decode(octets).ok()?.message {
            gtpu::Message::Data(packet) => self.phone_in(packet),
            _ => None,
        }
    }

    /// The phone that a user packet is from or for.
    fn phone_in(&self, packet: &[u8]) -> Option<NodeId> {
        let header = Ipv4Header::decode(packet)?;
        let phone = |address| self.addresses.get(address).copied();
        phone(&header.destination).or_else(|| phone(&header.source))
    }
}

/// Whether a phone could not do something because of a change of which it did not know yet, such as a gNB that
/// releases it while it sends.
const fn is_cut_off(event: &ue::Event) -> bool {
    matches!(
        event,
        ue::Event::PingNotSent { .. }
            | ue::Event::SessionNotOpened { .. }
            | ue::Event::SessionNotClosed { .. }
            | ue::Event::RegistrationUpdateFailed(ue::Failure::ConnectionLost)
    )
}

/// Whether a node dropped a packet because it knows nothing of the session, or not what it has to know.
const fn is_late(event: &Event) -> bool {
    matches!(
        event,
        Event::Gnb(
            gnb::Event::PacketDropped(
                gnb::DropReason::UnknownSession | gnb::DropReason::UnknownTunnel
            ) | gnb::Event::Unexpected { .. }
        ) | Event::Upf(upf::Event::Dropped {
            reason: upf::DropReason::UnknownTunnel
                | upf::DropReason::WrongSender
                | upf::DropReason::NoMatch
                | upf::DropReason::Rule
                | upf::DropReason::NotWanted,
            ..
        }) | Event::Phone(ue::Event::PacketDropped { .. } | ue::Event::Unexpected { .. })
    )
}
