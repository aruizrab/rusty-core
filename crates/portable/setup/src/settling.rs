//! What short delays change about what should come out of a run.
//!
//! Without delays, everything that follows from an order happens at the same moment. With them, it takes a while,
//! so what happens within that while of each other can meet on the way.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
    time::Duration,
};

use rusty_core_codec::{
    gtpu,
    nas::sm::{PduAddress, SmCause},
    traffic::Ipv4Header,
};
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
    /// Whether a step can be added that brings delays, so that the addresses have to be known then.
    can_start: bool,
    /// When each phone last exchanged signaling with a gNB.
    signaled: BTreeMap<NodeId, Time>,
    /// Who got each address last.
    addresses: BTreeMap<Ipv4Addr, NodeId>,
    /// The phone whose user packet a node has just got.
    carried: Option<NodeId>,
}

/// What a phone misses because it met a change on the way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Missed {
    /// A packet from or for it that came where it no longer is, or not yet.
    Packet(NodeId),
    /// It could not do what it was told.
    Order(NodeId),
}

impl Settling {
    pub(crate) const fn within(&self) -> Duration {
        self.within
    }

    /// With the delays of the scenario, it takes so long.
    pub(crate) const fn set(&mut self, within: Duration) {
        self.within = within;
    }

    /// Steps can be added while the run goes on.
    pub(crate) const fn remember(&mut self) {
        self.can_start = true;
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

    /// Something happens, and perhaps a phone misses something.
    pub(crate) fn observe(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
    ) -> Option<Missed> {
        if self.within.is_zero() && !self.can_start {
            return None;
        }
        if let EventKind::Reported(Event::Phone(ue::Event::SessionOpened {
            address: Some(PduAddress::V4(address) | PduAddress::V4v6(address, _)),
            ..
        })) = &event.kind
        {
            self.addresses.insert(*address, event.node);
        }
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
                self.carried = self.phone_of(*from, message.with_keys(), Some(event.node));
            }
            EventKind::Input(_) => self.carried = None,
            EventKind::Reported(Event::Phone(report)) if is_cut_off(report) => {
                let phone = Some(event.node).filter(|&phone| self.is_changing(phone, event.time));
                return phone.map(Missed::Order);
            }
            EventKind::Reported(event_of_node) if is_late(event_of_node) => {
                let phone = self.carried;
                let phone = phone.filter(|&phone| self.is_changing(phone, event.time));
                return phone.map(Missed::Packet);
            }
            _ => {}
        }
        None
    }

    /// The phones for or from which a user packet is on its way. These messages and timers are all that are.
    pub(crate) fn exchanging<'a>(
        &self,
        inputs: impl Iterator<Item = &'a Input<Message, Timer>>,
    ) -> BTreeSet<NodeId> {
        if self.within.is_zero() {
            return BTreeSet::new();
        }
        let phones = inputs.filter_map(|input| match input {
            Input::Message { from, message } => self.phone_of(*from, message, None),
            _ => None,
        });
        phones.collect()
    }

    /// The phone whose user packet this is, if it is one. Who gets it need not be known.
    fn phone_of(&self, from: NodeId, message: &Message, to: Option<NodeId>) -> Option<NodeId> {
        match message {
            Message::Uplink(Uplink::Data { .. }) => Some(from),
            Message::Downlink(Downlink::Data { packet, .. }) => {
                to.or_else(|| self.phone_in(&packet.octets))
            }
            Message::N3(datagram) | Message::XnU(datagram) => {
                self.phone_in_tunnel(&datagram.octets)
            }
            Message::N6(packet) => self.phone_in(&packet.octets),
            _ => None,
        }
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
/// releases it while it sends. That the network refuses something has nothing to do with that.
const fn is_cut_off(event: &ue::Event) -> bool {
    use ue::SessionFailure::{ConnectionLost, NotConnected, RegistrationEnded};
    matches!(
        event,
        ue::Event::PingNotSent {
            reason: ue::SendFailure::NoUserPlane,
            ..
        } | ue::Event::SessionNotOpened {
            reason: ConnectionLost | RegistrationEnded | NotConnected,
            ..
        } | ue::Event::SessionNotClosed {
            reason: ConnectionLost | RegistrationEnded | NotConnected,
            ..
        }
    )
}

/// Whether a phone says that it could not do what it was told.
pub(crate) const fn is_undone(event: &ue::Event) -> bool {
    matches!(
        event,
        ue::Event::PingNotSent { .. }
            | ue::Event::SessionNotOpened { .. }
            | ue::Event::SessionNotClosed { .. }
            | ue::Event::NothingToLeave
    )
}

/// Whether a phone came too early: its gNB is not connected to the core yet, or no UPF to the SMF.
pub(crate) const fn is_too_early(event: &ue::Event) -> bool {
    matches!(
        event,
        ue::Event::RegistrationFailed(ue::Failure::NoConnection)
            | ue::Event::SessionNotOpened {
                reason: ue::SessionFailure::Rejected(SmCause::InsufficientResources),
                ..
            }
    )
}

/// Whether a node dropped a packet because it knows nothing of the session, or not what it has to know, or because too
/// many wait for the phone until its change is over.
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
                | upf::DropReason::NotWanted
                | upf::DropReason::BufferFull,
            ..
        }) | Event::Phone(ue::Event::PacketDropped { .. } | ue::Event::Unexpected { .. })
    )
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::{
        ngap::NasPdu,
        session::SessionType,
        traffic::{Amount, IpPacket, TunnelDatagram},
    };
    use rusty_core_node::{EventId, Observed};
    use rusty_core_types::{PduSessionId, Qfi, Teid};

    use super::*;

    const PHONE: NodeId = NodeId::new(200, 1);
    const GNB: NodeId = NodeId::new(100, 0);
    const OTHER: NodeId = NodeId::new(100, 1);
    const UPF: NodeId = NodeId::new(1, 0);
    const SERVER_NODE: NodeId = NodeId::new(2, 0);
    const SERVER: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
    const ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);

    struct Network(Settling);

    impl Network {
        /// It takes one second until everything is done. The phone has a data session, and signaled last at zero.
        fn new() -> Self {
            let mut settling = Settling::default();
            settling.set(Duration::from_secs(1));
            let mut network = Self(settling);
            network.open_session();
            network.send(0, PHONE, GNB, &Message::Uplink(Uplink::Nas(NasPdu(vec![]))));
            network
        }

        fn open_session(&mut self) {
            let opened = ue::Event::SessionOpened {
                session: session(),
                session_type: SessionType::Ipv4,
                address: Some(PduAddress::V4(ADDRESS)),
                dnn: None,
            };
            assert_eq!(self.report(0, PHONE, &opened.into()), None);
        }

        fn observe(
            &mut self,
            millis: u64,
            node: NodeId,
            kind: EventKind<'_, Message, Timer, Event>,
        ) -> Option<Missed> {
            self.0.observe(&RunEvent {
                id: EventId::default(),
                cause: None,
                time: Time::from_nanos(millis * 1_000_000),
                node,
                kind,
            })
        }

        fn report(&mut self, millis: u64, node: NodeId, event: &Event) -> Option<Missed> {
            self.observe(millis, node, EventKind::Reported(event))
        }

        fn send(&mut self, millis: u64, node: NodeId, to: NodeId, message: &Message) {
            let message = Observed::new(message);
            assert_eq!(
                self.observe(millis, node, EventKind::Sent { to, message }),
                None
            );
        }

        fn get(&mut self, millis: u64, node: NodeId, from: NodeId, message: &Message) {
            let message = Observed::new(message);
            let input = Input::Message { from, message };
            assert_eq!(self.observe(millis, node, EventKind::Input(input)), None);
        }
    }

    fn session() -> PduSessionId {
        PduSessionId::new(1).unwrap()
    }

    fn packet(from: Ipv4Addr, to: Ipv4Addr) -> IpPacket {
        // Version and length, and that it has 20 octets.
        let mut octets = vec![0x45, 0, 0, 20, 0, 0, 0, 0, 0, 17, 0, 0];
        octets.extend([from, to].map(|address| address.octets()).concat());
        IpPacket {
            octets,
            stands_for: None,
        }
    }

    fn in_tunnel(packet: &IpPacket) -> TunnelDatagram {
        let tunneled = gtpu::Packet {
            teid: Teid(7),
            sequence: None,
            container: None,
            message: gtpu::Message::Data(&packet.octets),
        };
        TunnelDatagram::new(tunneled.encode().unwrap())
    }

    /// Each way on which a packet comes to a node, with that node, the sender, and what this node says when it drops it.
    fn dropped_packets() -> Vec<(NodeId, NodeId, Message, Event)> {
        let up = || packet(ADDRESS, SERVER);
        let down = || packet(SERVER, ADDRESS);
        let flow = Qfi::new(1).unwrap();
        let by_gnb = |reason| gnb::Event::PacketDropped(reason).into();
        let by_upf = |reason| {
            let amount = Amount::default();
            let session = None;
            upf::Event::Dropped {
                session,
                reason,
                amount,
            }
            .into()
        };
        let uplink = || {
            let (session, packet) = (session(), up());
            Message::Uplink(Uplink::Data {
                session,
                flow,
                packet,
            })
        };
        let downlink = || {
            let (session, packet) = (session(), down());
            Message::Downlink(Downlink::Data {
                session,
                flow,
                packet,
            })
        };
        let mut all = vec![
            (
                GNB,
                PHONE,
                uplink(),
                by_gnb(gnb::DropReason::UnknownSession),
            ),
            (
                GNB,
                PHONE,
                uplink(),
                gnb::Event::Unexpected { from: PHONE }.into(),
            ),
            (
                GNB,
                UPF,
                Message::N3(in_tunnel(&down())),
                by_gnb(gnb::DropReason::UnknownTunnel),
            ),
            (
                GNB,
                OTHER,
                Message::XnU(in_tunnel(&down())),
                by_gnb(gnb::DropReason::UnknownTunnel),
            ),
            (
                PHONE,
                GNB,
                downlink(),
                ue::Event::PacketDropped { session: session() }.into(),
            ),
            (
                PHONE,
                GNB,
                downlink(),
                ue::Event::Unexpected { from: GNB }.into(),
            ),
            (
                UPF,
                GNB,
                Message::N3(in_tunnel(&up())),
                by_upf(upf::DropReason::UnknownTunnel),
            ),
            (
                UPF,
                GNB,
                Message::N3(in_tunnel(&up())),
                by_upf(upf::DropReason::WrongSender),
            ),
        ];
        for reason in [
            upf::DropReason::NoMatch,
            upf::DropReason::Rule,
            upf::DropReason::NotWanted,
            upf::DropReason::BufferFull,
        ] {
            all.push((UPF, SERVER_NODE, Message::N6(down()), by_upf(reason)));
        }
        all
    }

    #[test]
    fn a_packet_that_meets_a_change_is_late() {
        for (node, from, message, dropped) in dropped_packets() {
            for (millis, expected) in [
                (500, Some(Missed::Packet(PHONE))),
                (1000, Some(Missed::Packet(PHONE))),
                (1001, None),
            ] {
                let mut network = Network::new();
                network.get(millis, node, from, &message);
                let late = network.report(millis, node, &dropped);
                assert_eq!(late, expected, "{dropped:?} after {millis} ms");
            }
            // Without delays, nothing is late.
            let mut network = Network::new();
            network.0.set(Duration::ZERO);
            network.get(500, node, from, &message);
            assert_eq!(network.report(500, node, &dropped), None, "{dropped:?}");
        }
    }

    /// For these, a phone has not to be in the middle of something.
    #[test]
    fn what_a_rule_of_the_network_drops_is_not_late() {
        for reason in [upf::DropReason::GateClosed, upf::DropReason::AboveRate] {
            let mut network = Network::new();
            network.get(1, UPF, SERVER_NODE, &Message::N6(packet(SERVER, ADDRESS)));
            let (session, amount) = (None, Amount::default());
            let dropped = upf::Event::Dropped {
                session,
                reason,
                amount,
            };
            assert_eq!(network.report(1, UPF, &dropped.into()), None, "{reason:?}");
        }
    }

    #[test]
    fn only_the_packet_that_has_just_come_counts() {
        let mut network = Network::new();
        network.get(
            1,
            GNB,
            UPF,
            &Message::N3(in_tunnel(&packet(SERVER, ADDRESS))),
        );
        network.get(2, GNB, UPF, &Message::N2(vec![]));
        let dropped = gnb::Event::PacketDropped(gnb::DropReason::UnknownSession);
        assert_eq!(network.report(2, GNB, &dropped.into()), None);
    }

    #[test]
    fn a_packet_on_its_way_belongs_to_a_phone() {
        let mut network = Network::new();
        for (_, from, message, _) in dropped_packets() {
            let on_its_way = [Input::Message { from, message }];
            let found = network.0.exchanging(on_its_way.iter());
            assert_eq!(found, [PHONE].into(), "{on_its_way:?}");
        }
        let (from, message) = (GNB, Message::N2(vec![]));
        let signaling = Input::Message { from, message };
        assert_eq!(network.0.exchanging([&signaling].into_iter()), [].into());
        network.0.set(Duration::ZERO);
        let (from, message) = (SERVER_NODE, Message::N6(packet(SERVER, ADDRESS)));
        let packet = Input::Message { from, message };
        assert_eq!(network.0.exchanging([&packet].into_iter()), [].into());
    }

    /// The session was open before the first step that brings delays.
    #[test]
    fn addresses_are_known_if_delays_can_come_later() {
        for remembers in [false, true] {
            let mut network = Network(Settling::default());
            if remembers {
                network.0.remember();
            }
            network.open_session();
            network.0.set(Duration::from_secs(1));
            let (from, message) = (SERVER_NODE, Message::N6(packet(SERVER, ADDRESS)));
            let on_its_way = Input::Message { from, message };
            let found = network.0.exchanging([&on_its_way].into_iter());
            assert_eq!(found.contains(&PHONE), remembers);
        }
    }

    #[test]
    fn a_phone_that_loses_its_connection_can_do_less() {
        let (session, reason) = (session(), ue::SessionFailure::ConnectionLost);
        let not_sent = |reason| ue::Event::PingNotSent { session, reason };
        for cannot in [
            not_sent(ue::SendFailure::NoUserPlane),
            ue::Event::SessionNotOpened { session, reason },
            ue::Event::SessionNotClosed { session, reason },
        ] {
            let cannot = Event::from(cannot);
            for (millis, expected) in [(500, Some(Missed::Order(PHONE))), (1001, None)] {
                let late = Network::new().report(millis, PHONE, &cannot);
                assert_eq!(late, expected, "{cannot:?} after {millis} ms");
            }
        }
        // That the network refuses something, or that the session is not there, has another reason.
        let reason = ue::SessionFailure::NoAnswer;
        for refused in [
            not_sent(ue::SendFailure::NotOpen),
            ue::Event::SessionNotOpened { session, reason },
            ue::Event::SessionNotClosed { session, reason },
        ] {
            assert_eq!(Network::new().report(500, PHONE, &refused.into()), None);
        }
    }

    /// Signaling in both directions says that something changes, but user packets do not.
    #[test]
    fn signaling_shows_that_a_phone_changes() {
        let at = |millis: u64| Time::from_nanos(millis * 1_000_000);
        let mut network = Network::new();
        let nas = Message::Downlink(Downlink::Nas(NasPdu(vec![])));
        network.send(3000, GNB, PHONE, &nas);
        assert!(network.0.is_changing(PHONE, at(4000)));
        assert!(!network.0.is_changing(PHONE, at(4001)));
        for (node, _, message, _) in dropped_packets() {
            let to = if node == PHONE { PHONE } else { GNB };
            let from = if node == PHONE { GNB } else { PHONE };
            network.send(4001, from, to, &message);
        }
        assert!(!network.0.is_changing(PHONE, at(4001)));
    }
}
