//! Forwards user packets (TS 23.501 §5.8.2, TS 29.244 §5.2.1), and answers what gNBs and other UPFs
//! say about tunnels (TS 29.281 §7).

use alloc::{boxed::Box, vec::Vec};
use core::net::{IpAddr, Ipv4Addr};

use rusty_core_codec::{
    gtpu::{Downlink, Message as TunnelMessage, Packet, PduSessionContainer, Uplink},
    pfcp::{
        ApplyAction, CreatePdr, Direction, ForwardingParameters, LocalTunnel, NetworkInstance,
        OuterHeaderCreation, Pdi, PdrId, PhoneTraffic, Seid, SourceInterface, Tunnel,
    },
    rate::Way,
    traffic::{Amount, Departure, Example, IpPacket, Ipv4Header, TunnelDatagram, amount_of},
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{Qfi, Teid};

use crate::{
    DropReason, Event, Message, Session, Upf, buffering::DownlinkData, filter::Filter,
    rules::given_address,
};

/// Where a user packet came from.
pub(crate) enum Origin<'a> {
    /// A tunnel, which belongs to one direction, and in this flow if the sender said so. Towards
    /// phones, only other UPFs send in one.
    Tunnel(Way, Teid, Option<Qfi>),
    /// A data network.
    Network(&'a NetworkInstance),
}

/// What the rules want done with a packet.
pub(crate) struct Orders<'a> {
    forwarding: &'a ForwardingParameters,
    /// What to tell the gNB or the next UPF about the flow.
    container: Option<PduSessionContainer>,
}

/// What to do with a packet that is not dropped.
pub(crate) enum Decision<'a> {
    Forward(Orders<'a>),
    /// Keep it, and maybe tell the SMF.
    Buffer(DownlinkData, bool),
}

/// A user packet, or the example for several.
#[derive(Clone, Copy)]
pub(crate) struct UserPacket<'a> {
    pub(crate) octets: &'a [u8],
    pub(crate) stands_for: Option<Example>,
    /// What its sender said about the flow, if it came in a tunnel.
    pub(crate) container: Option<PduSessionContainer>,
    /// Where and when it began its way, if it did not begin here.
    pub(crate) departure: Option<&'a Departure>,
}

impl<'a> From<&'a IpPacket> for UserPacket<'a> {
    fn from(packet: &'a IpPacket) -> Self {
        UserPacket {
            octets: &packet.octets,
            stands_for: packet.stands_for,
            container: None,
            departure: packet.departure.as_deref(),
        }
    }
}

impl UserPacket<'_> {
    /// The flow that its sender named, if that is about this direction.
    pub(crate) fn flow(&self, way: Way) -> Option<Qfi> {
        match (way, self.container?) {
            (Way::Uplink, PduSessionContainer::Uplink(uplink)) => Some(uplink.qfi),
            (Way::Downlink, PduSessionContainer::Downlink(downlink)) => Some(downlink.qfi),
            _ => None,
        }
    }

    pub(crate) fn amount(&self) -> Amount {
        amount_of(self.stands_for, self.octets.len())
    }

    /// The packet, or the example for only the first of its packets.
    pub(crate) fn first(self, amount: Amount) -> Self {
        let stands_for = self.stands_for.map(|all| all.first(amount));
        Self { stands_for, ..self }
    }
}

impl Origin<'_> {
    const fn way(&self) -> Way {
        match self {
            Self::Tunnel(way, ..) => *way,
            Self::Network(_) => Way::Downlink,
        }
    }

    /// Whether a detection rule is about a packet from here. Every field has to match, and
    /// of a field with several values one of them (TS 29.244 §5.2.1).
    fn matches(&self, detection: &Pdi, filters: &[Filter], header: &Ipv4Header) -> bool {
        let here = match self {
            Self::Tunnel(way, teid, flow) => {
                let is_it = |it| matches!(it, LocalTunnel::Given(tunnel) if tunnel.teid == *teid);
                let flows = &detection.flows;
                let is_from_there = match way {
                    Way::Uplink => {
                        detection.source == SourceInterface::Access
                            && detection.tunnel.is_none_or(is_it)
                    }
                    // Without a tunnel, the rule is for packets from the data network.
                    Way::Downlink => {
                        detection.source == SourceInterface::Core
                            && detection.tunnel.is_some_and(is_it)
                    }
                };
                is_from_there
                    && (flows.is_empty() || flow.is_some_and(|flow| flows.contains(&flow)))
            }
            Self::Network(name) => {
                // A packet from there is in no flow yet.
                detection.source == SourceInterface::Core
                    && detection.tunnel.is_none()
                    && detection.network.iter().all(|network| network == *name)
                    && detection.flows.is_empty()
            }
        };
        let is_phone = |phone: &PhoneTraffic| {
            let address = match phone.direction {
                Direction::Source => header.source,
                Direction::Destination => header.destination,
            };
            given_address(phone) == Some(address)
        };
        let phones = &detection.phone;
        here && (phones.is_empty() || phones.iter().any(is_phone))
            && (filters.is_empty() || filters.iter().any(|it| it.matches(header, self.way())))
    }
}

impl Session {
    /// The first detection rule that is about a packet.
    fn detect(&self, origin: &Origin<'_>, header: &Ipv4Header) -> Option<&CreatePdr> {
        let mut order = self.order().iter();
        order.find_map(|(id, filters)| {
            let pdr = self.rules().pdrs.get(id)?;
            origin
                .matches(&pdr.detection, filters, header)
                .then_some(pdr)
        })
    }

    /// What to do with packets of this detection rule.
    pub(crate) fn decide(
        &self,
        pdr: &CreatePdr,
        way: Way,
        packet: &UserPacket<'_>,
    ) -> Result<Decision<'_>, DropReason> {
        let rules = self.rules();
        let far = pdr.far.and_then(|id| rules.fars.get(&id));
        let far = far.filter(|far| far.action != ApplyAction::DROP);
        let far = far.ok_or(DropReason::Rule)?;

        // One closed gate is enough (TS 29.244 §5.4.3).
        let qers = || pdr.qers.iter().filter_map(|id| rules.qers.get(id));
        let is_open = qers().all(|qer| match way {
            Way::Uplink => qer.gate.uplink_open,
            Way::Downlink => qer.gate.downlink_open,
        });
        if !is_open {
            return Err(DropReason::GateClosed);
        }

        if (self.usage.as_ref()).is_some_and(|usage| usage.is_used_up(&pdr.urrs)) {
            return Err(DropReason::QuotaUsedUp);
        }

        // These rules also mark the packets with their flow (TS 29.244 §5.4.2). Without a mark, a
        // packet stays in the flow that the UPF before this one put it in.
        let marked = qers().find_map(|qer| qer.qfi);
        let received = packet.flow(way);
        let flow = marked.or(received);
        if far.action.contains(ApplyAction::BUFF) {
            let data = DownlinkData { far: far.id, flow };
            let notifies = far.action.contains(ApplyAction::NOCP);
            return Ok(Decision::Buffer(data, notifies));
        }
        let forwarding = far.forwarding.as_ref().ok_or(DropReason::Rule)?;
        let container = match (marked, way) {
            (None, _) => packet.container.filter(|_| received.is_some()),
            (Some(flow), Way::Uplink) => Some(PduSessionContainer::Uplink(Uplink::new(flow))),
            (Some(flow), Way::Downlink) => Some(PduSessionContainer::Downlink(Downlink {
                reflective: qers().any(|qer| qer.reflective == Some(true)),
                paging_policy: qers().find_map(|qer| qer.paging_policy),
                ..Downlink::new(flow)
            })),
        };
        Ok(Decision::Forward(Orders {
            forwarding,
            container,
        }))
    }
}

impl Upf {
    /// A packet arrived on N3 or N9.
    pub(crate) fn receive_from_tunnel(
        &mut self,
        peer: NodeId,
        datagram: &TunnelDatagram,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let packet = match Packet::decode(&datagram.octets) {
            Ok(packet) => packet,
            Err(error) => {
                ctx.emit(|| Event::UnreadableTunnelPacket(error));
                if let Some(answer) = error.answer(0) {
                    self.send_about_tunnels(peer, &answer, ctx);
                }
                return;
            }
        };
        match packet.message {
            TunnelMessage::Data(octets) => {
                let packet_in_tunnel = UserPacket {
                    octets,
                    stands_for: datagram.stands_for,
                    container: packet.container,
                    departure: datagram.departure.as_deref(),
                };
                if let Some((id, there)) = self.relay_for(peer, packet.teid) {
                    let onward = Packet {
                        teid: there.teid,
                        sequence: None,
                        ..packet
                    };
                    self.relay(id, there, (&onward, &packet_in_tunnel), ctx);
                    return;
                }
                self.receive_data(peer, packet.teid, &packet_in_tunnel, ctx);
            }
            TunnelMessage::EchoRequest => {
                let answer = Packet {
                    teid: Teid(0),
                    // Always there, unless the sender makes a mistake (TS 29.281 §5.1).
                    sequence: Some(packet.sequence.unwrap_or(0)),
                    container: None,
                    message: TunnelMessage::EchoResponse,
                };
                self.send_about_tunnels(peer, &answer, ctx);
            }
            TunnelMessage::EchoResponse => self.path_answered(peer, packet.sequence, ctx),
            TunnelMessage::ErrorIndication { teid, address } => {
                let is_from_there =
                    matches!(address, IpAddr::V4(address) if self.peer_at(address) == Some(peer));
                if is_from_there || !self.config.checks_senders {
                    ctx.emit(|| Event::TunnelLost { teid, address });
                } else {
                    ctx.emit(|| Event::Ignored);
                }
            }
            TunnelMessage::EndMarker => {
                let relay = self.relay_for(peer, packet.teid).map(|(_, there)| there);
                match relay.or_else(|| self.onward(peer, packet.teid)) {
                    Some(there) => self.send_end_marker(there, ctx),
                    None => ctx.emit(|| Event::Ignored),
                }
            }
            TunnelMessage::SupportedExtensionHeaders(_) => {
                ctx.emit(|| Event::Ignored);
            }
        }
    }

    /// The tunnel to another gNB for what this one sends here, and the session.
    fn relay_for(&self, gnb: NodeId, teid: Teid) -> Option<(Seid, Tunnel)> {
        let id = self.session_of_tunnel(teid)?;
        let mut relays = self.sessions.get(&id)?.rules().relays();
        let (_, there) = relays.find(|(here, _)| *here == teid)?;
        self.may_send(gnb, id, teid).then_some((id, there))
    }

    /// The tunnel to the gNB or next UPF for what another UPF sends to a phone in this one. An end
    /// marker goes on there (TS 23.501 §5.8.2.9.1).
    fn onward(&self, peer: NodeId, teid: Teid) -> Option<Tunnel> {
        let id = self.session_of_tunnel(teid)?;
        let there = self.sessions.get(&id)?.rules().onward(teid)?;
        self.may_send(peer, id, teid).then_some(there)
    }

    /// Sends a packet that a phone left behind to its new gNB. It was counted when it came from
    /// the data network.
    fn relay(
        &mut self,
        id: Seid,
        there: Tunnel,
        (onward, packet): (&Packet<'_>, &UserPacket<'_>),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let gnb = there.addresses.v4();
        let gnb = gnb.and_then(|address| self.peer_at(address));
        let sent = gnb.ok_or(DropReason::NoRoute).and_then(|gnb| {
            let datagram = TunnelDatagram {
                octets: onward.encode().map_err(|_| DropReason::TooLong)?,
                marking: None,
                stands_for: packet.stands_for,
                departure: packet.departure.copied().map(Box::new),
            };
            ctx.send(gnb, self.in_tunnel(gnb, datagram));
            Ok(())
        });
        if let Err(reason) = sent {
            self.drop(Some(id), reason, packet.amount(), ctx);
        }
    }

    /// A user packet arrived in a tunnel.
    fn receive_data(
        &mut self,
        peer: NodeId,
        teid: Teid,
        packet: &UserPacket<'_>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(id) = self.session_of_tunnel(teid) else {
            self.drop(None, DropReason::UnknownTunnel, packet.amount(), ctx);
            // Silent if the packet names no tunnel (TS 29.281 §7.3.1), and for a while
            // after the start (TS 23.527 §4.3.2). Neither clause has an exception
            // for strangers, but the answers would tell them which tunnels exist.
            let is_stranger = self.config.checks_senders && !self.serves_any(peer);
            if teid != Teid(0) && ctx.now() >= self.silent_until && !is_stranger {
                let answer = Packet {
                    teid: Teid(0),
                    // It means nothing here (TS 29.281 §4.3.1), but has to be there.
                    sequence: Some(0),
                    container: None,
                    message: TunnelMessage::ErrorIndication {
                        teid,
                        address: IpAddr::V4(self.config.n3_address),
                    },
                };
                self.send_about_tunnels(peer, &answer, ctx);
            }
            return;
        };
        let session = self.sessions.get(&id);
        let is_downlink = session.is_some_and(|session| session.rules().is_downlink(teid));
        let way = if is_downlink {
            Way::Downlink
        } else {
            Way::Uplink
        };
        let flow = packet.flow(way);
        if !self.may_send(peer, id, teid) {
            let is_relay = |it: &Session| it.rules().relays().any(|(here, _)| here == teid);
            if is_downlink || session.is_some_and(|it| is_relay(it)) {
                // Who may use it is known from its start.
                self.drop(Some(id), DropReason::WrongSender, packet.amount(), ctx);
            } else {
                self.keep_early((id, peer), (teid, flow), packet, ctx);
            }
            return;
        }
        if packet.octets.is_empty() {
            // It measures delays (TS 29.281 §5.2.2.7), which we do not.
            ctx.emit(|| Event::Ignored);
            return;
        }
        self.forward(&[id], &Origin::Tunnel(way, teid, flow), packet, ctx);
    }

    /// The UPF or gNB at this address.
    pub(crate) fn peer_at(&self, address: Ipv4Addr) -> Option<NodeId> {
        let upf = self.config.upfs.get(&address).copied();
        upf.or_else(|| self.config.gnbs.at(address, self.config.n3_address))
    }

    pub(crate) fn is_upf(&self, peer: NodeId) -> bool {
        self.config.upfs.values().any(|upf| *upf == peer)
    }

    /// The message with a packet in a tunnel to this gNB or UPF.
    fn in_tunnel(&self, peer: NodeId, datagram: TunnelDatagram) -> Message {
        if self.is_upf(peer) {
            Message::N9(datagram)
        } else {
            Message::N3(datagram)
        }
    }

    /// Whether packets of a session can come from this gNB or UPF in this tunnel.
    pub(crate) fn may_send(&self, peer: NodeId, id: Seid, teid: Teid) -> bool {
        let Some(session) = self.sessions.get(&id) else {
            return false;
        };
        let has_left = || {
            let mut gnbs = session.left_by_phone(teid);
            gnbs.any(|address| self.peer_at(address) == Some(peer))
        };
        // A gNB of the session sends nothing to phones.
        let fits = || self.is_upf(peer) || !session.rules().is_downlink(teid);
        !self.config.checks_senders || self.serves(peer, id) && fits() || has_left()
    }

    /// Whether this session has a tunnel to this gNB or UPF.
    fn serves(&self, peer: NodeId, session: Seid) -> bool {
        self.served.contains(&(peer, session))
    }

    /// Whether any session has a tunnel to this gNB or UPF.
    fn serves_any(&self, peer: NodeId) -> bool {
        self.sessions_with(peer).next().is_some()
    }

    /// The sessions with a tunnel to this gNB or UPF.
    pub(crate) fn sessions_with(&self, peer: NodeId) -> impl Iterator<Item = &Session> {
        let sessions = (peer, Seid(0))..=(peer, Seid(u64::MAX));
        let sessions = self.served.range(sessions);
        sessions.filter_map(|(_, id)| self.sessions.get(id).map(|session| &**session))
    }

    /// A packet arrived on N6.
    pub(crate) fn receive_from_network(
        &mut self,
        from: NodeId,
        packet: &IpPacket,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let network = self.config.data_networks.get(&from);
        let Some(network) = network.map(|network| network.name.clone()) else {
            ctx.emit(|| Event::Ignored);
            return;
        };
        let packet = UserPacket::from(packet);
        let phone = Ipv4Header::decode(packet.octets).map(|header| header.destination);
        let sessions = phone.map(|phone| (phone, Seid(0))..=(phone, Seid(u64::MAX)));
        let sessions = sessions.map(|range| self.phones.range(range));
        // The newest first.
        let sessions = sessions.into_iter().flatten().rev().map(|&(_, id)| id);
        let sessions: Vec<_> = sessions.collect();
        self.forward(&sessions, &Origin::Network(&network), &packet, ctx);
    }

    /// Forwards a packet as the first of these sessions that has a rule for it wants.
    pub(crate) fn forward(
        &mut self,
        sessions: &[Seid],
        origin: &Origin<'_>,
        packet: &UserPacket<'_>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let way = origin.way();
        // A tunnel tells the session also if no rule matches. An address does not, because
        // it can be of another phone in another data network.
        let mut session = match origin {
            Origin::Tunnel(..) => sessions.first().copied(),
            Origin::Network(_) => None,
        };
        let mut matched = None;
        let result = match Ipv4Header::decode(packet.octets) {
            None => Err(DropReason::NotIpv4),
            Some(header) => {
                let found = sessions.iter().find_map(|id| {
                    let session = self.sessions.get(id)?;
                    Some((id, session, session.detect(origin, &header)?))
                });
                match found {
                    None => Err(DropReason::NoMatch),
                    Some((&id, found, pdr)) => {
                        session = Some(id);
                        matched = Some(pdr.id);
                        match found.decide(pdr, way, packet) {
                            Ok(Decision::Forward(orders)) => {
                                self.send_in_rate((found, pdr, way), &orders, packet, ctx)
                            }
                            Ok(Decision::Buffer(data, notifies)) => {
                                let pdr = pdr.id;
                                self.hear_session(id, ctx);
                                return self.buffer(id, pdr, (data, notifies), packet, ctx);
                            }
                            Err(reason) => Err(reason),
                        }
                    }
                }
            }
        };
        if let Some(id) = session {
            self.hear_session(id, ctx);
        }
        match (result, session, matched) {
            (Ok(sent), Some(id), Some(pdr)) => self.sent((id, pdr, way), packet, sent, ctx),
            (Err(DropReason::GateClosed), Some(id), _) => {
                self.stop((id, way), packet.amount(), ctx);
            }
            (Err(reason), ..) => self.drop(session, reason, packet.amount(), ctx),
            // What was sent matched a rule of a session.
            (Ok(_), ..) => {}
        }
    }

    pub(crate) fn count_forwarded(
        &mut self,
        id: Seid,
        pdr: PdrId,
        (way, amount): (Way, Amount),
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.count(|traffic| {
                let sum = match way {
                    Way::Uplink => &mut traffic.uplink,
                    Way::Downlink => &mut traffic.downlink,
                };
                *sum = sum.plus(amount);
            });
            self.measure(id, pdr, (way, amount), ctx);
        }
    }

    /// Sends a packet to where its rules want it.
    pub(crate) fn send(
        &self,
        orders: &Orders<'_>,
        packet: &UserPacket<'_>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), DropReason> {
        let stands_for = packet.stands_for;
        let (to, message) =
            if let Some(OuterHeaderCreation(tunnel)) = orders.forwarding.outer_header {
                let peer = tunnel.addresses.v4();
                let peer = peer.and_then(|address| self.peer_at(address));
                let peer = peer.ok_or(DropReason::NoRoute)?;
                let in_tunnel = Packet {
                    teid: tunnel.teid,
                    sequence: None,
                    container: orders.container,
                    message: TunnelMessage::Data(packet.octets),
                };
                let datagram = TunnelDatagram {
                    octets: in_tunnel.encode().map_err(|_| DropReason::TooLong)?,
                    // TS 29.244 §5.4.13.
                    marking: orders.forwarding.transport_level_marking,
                    stands_for,
                    departure: packet.departure.copied().map(Box::new),
                };
                (peer, self.in_tunnel(peer, datagram))
            } else {
                let octets = packet.octets.to_vec();
                let network = orders.forwarding.network.as_ref();
                let network = self.data_network(network, packet.octets);
                let network = network.ok_or(DropReason::NoRoute)?;
                let packet = IpPacket {
                    octets,
                    stands_for,
                    departure: None,
                };
                (network, Message::N6(packet))
            };
        ctx.send(to, message);
        Ok(())
    }

    /// Tells a gNB or UPF that nothing more comes in this tunnel (TS 23.501 §5.8.2.9.1). One is enough,
    /// because it is not lost more easily than a packet.
    pub(crate) fn send_end_marker(&self, tunnel: Tunnel, ctx: &mut Ctx<'_, Self>) {
        let peer = tunnel.addresses.v4();
        // Without a way there, no packet went there either.
        let Some(peer) = peer.and_then(|address| self.peer_at(address)) else {
            return;
        };
        let marker = Packet {
            teid: tunnel.teid,
            sequence: None,
            container: None,
            message: TunnelMessage::EndMarker,
        };
        self.send_about_tunnels(peer, &marker, ctx);
    }

    /// Where in the data network with this name, or in the only one, the receiver of a packet is.
    fn data_network(&self, name: Option<&NetworkInstance>, octets: &[u8]) -> Option<NodeId> {
        let networks = &self.config.data_networks;
        let first = networks.values().next().map(|network| &network.name);
        let only = first.filter(|first| networks.values().all(|network| network.name == **first));
        let name = name.or(only)?;
        let parts = || networks.iter().filter(|(_, network)| network.name == *name);
        let own = || {
            let receiver = Ipv4Header::decode(octets)?.destination;
            parts().find(|(_, part)| {
                let hosts = part.hosts.as_ref();
                hosts.is_some_and(|hosts| hosts.contains(&receiver))
            })
        };
        // Most networks have only one part, and then nobody has to look at the packet.
        let has_hosts = parts().any(|(_, part)| part.hosts.is_some());
        let own = has_hosts.then(own).flatten();
        let part = own.or_else(|| parts().find(|(_, part)| part.hosts.is_none()));
        part.map(|(node, _)| *node)
    }

    /// Drops packets of a session in which nothing may pass in this direction.
    pub(crate) fn stop(&mut self, (id, way): (Seid, Way), amount: Amount, ctx: &mut Ctx<'_, Self>) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.count(|traffic| traffic.dropped = traffic.dropped.plus(amount));
            ctx.emit(|| Event::Stopped {
                session: id,
                phone: session.rules().phones().first().copied(),
                way,
                amount,
            });
        }
    }

    /// Sends a message that is not about user packets.
    pub(crate) fn send_about_tunnels(
        &self,
        peer: NodeId,
        packet: &Packet<'_>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match packet.encode() {
            Ok(octets) => ctx.send(peer, self.in_tunnel(peer, TunnelDatagram::new(octets))),
            // The UPF fills in every field that the encoder checks.
            Err(_) => ctx.emit(|| Event::Ignored),
        }
    }

    pub(crate) fn drop(
        &mut self,
        id: Option<Seid>,
        reason: DropReason,
        amount: Amount,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(session) = id.and_then(|id| self.sessions.get_mut(&id)) {
            session.count(|traffic| {
                traffic.dropped = traffic.dropped.plus(amount);
                match reason {
                    DropReason::BufferFull | DropReason::AllBuffersFull => {
                        traffic.no_room = traffic.no_room.plus(amount);
                    }
                    DropReason::NotWanted | DropReason::Rule => {
                        traffic.not_wanted = traffic.not_wanted.plus(amount);
                    }
                    _ => {}
                }
            });
        }
        ctx.emit(|| Event::Dropped {
            session: id,
            reason,
            amount,
        });
    }
}
