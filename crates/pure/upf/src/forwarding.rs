//! Forwards user packets (TS 23.501 §5.8.2, TS 29.244 §5.2.1), and answers what gNBs say
//! about tunnels (TS 29.281 §7).

use alloc::vec::Vec;
use core::net::{IpAddr, Ipv4Addr};

use rusty_core_codec::{
    gtpu::{Downlink, Message as TunnelMessage, Packet, PduSessionContainer},
    pfcp::{
        ApplyAction, CreatePdr, Direction, ForwardingParameters, LocalTunnel, NetworkInstance,
        OuterHeaderCreation, Pdi, PdrId, PhoneTraffic, Seid, SourceInterface, Tunnel,
    },
    rate::Way,
    traffic::{Amount, Example, IpPacket, Ipv4Header, TunnelDatagram, amount_of},
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{Qfi, Teid};

use crate::{
    DropReason, Event, Message, Session, Upf, buffering::DownlinkData, filter::Filter,
    rules::given_address,
};

/// What a session may use at most.
#[derive(Clone, Copy)]
pub(crate) enum Limit {
    /// A maximum rate.
    Rate,
    /// Nothing in this direction.
    Gate,
    /// What a usage reporting rule allows.
    Quota,
}

/// Where a user packet came from.
pub(crate) enum Origin<'a> {
    /// A phone, by its tunnel and, if the gNB said so, in this flow.
    Tunnel(Teid, Option<Qfi>),
    /// A data network.
    Network(&'a NetworkInstance),
}

/// What the rules want done with a packet.
pub(crate) struct Orders<'a> {
    forwarding: &'a ForwardingParameters,
    /// What to tell the gNB about the flow.
    flow: Option<Downlink>,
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
}

impl<'a> From<&'a IpPacket> for UserPacket<'a> {
    fn from(packet: &'a IpPacket) -> Self {
        UserPacket {
            octets: &packet.octets,
            stands_for: packet.stands_for,
        }
    }
}

impl UserPacket<'_> {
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
            Self::Tunnel(..) => Way::Uplink,
            Self::Network(_) => Way::Downlink,
        }
    }

    /// Whether a detection rule is about a packet from here. Every field has to match, and
    /// of a field with several values one of them (TS 29.244 §5.2.1).
    fn matches(&self, detection: &Pdi, filters: &[Filter], header: &Ipv4Header) -> bool {
        let here = match self {
            Self::Tunnel(teid, flow) => {
                let mut tunnel = detection.tunnel.iter();
                let flows = &detection.flows;
                detection.source == SourceInterface::Access
                    && tunnel
                        .all(|it| matches!(it, LocalTunnel::Given(tunnel) if tunnel.teid == *teid))
                    && (flows.is_empty() || flow.is_some_and(|flow| flows.contains(&flow)))
            }
            Self::Network(name) => {
                // A packet from there is in no flow yet.
                detection.source == SourceInterface::Core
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

    /// Whether this rule lets nothing pass, because a quota is used up.
    pub(crate) fn is_used_up(&self, pdr: &CreatePdr) -> bool {
        (self.usage.as_ref()).is_some_and(|usage| usage.is_used_up(&pdr.urrs))
    }

    /// What to do with packets of this detection rule.
    pub(crate) fn decide(&self, pdr: &CreatePdr, way: Way) -> Result<Decision<'_>, DropReason> {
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

        if self.is_used_up(pdr) {
            return Err(DropReason::QuotaUsedUp);
        }

        // These rules also mark the packets with their flow (TS 29.244 §5.4.2).
        let flow = qers().find_map(|qer| qer.qfi);
        if far.action.contains(ApplyAction::BUFF) {
            let data = DownlinkData { far: far.id, flow };
            let notifies = far.action.contains(ApplyAction::NOCP);
            return Ok(Decision::Buffer(data, notifies));
        }
        let forwarding = far.forwarding.as_ref().ok_or(DropReason::Rule)?;
        let flow = flow.map(|flow| Downlink {
            reflective: qers().any(|qer| qer.reflective == Some(true)),
            paging_policy: qers().find_map(|qer| qer.paging_policy),
            ..Downlink::new(flow)
        });
        Ok(Decision::Forward(Orders { forwarding, flow }))
    }
}

impl Upf {
    /// A packet arrived on N3.
    pub(crate) fn receive_from_gnb(
        &mut self,
        gnb: NodeId,
        datagram: &TunnelDatagram,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let packet = match Packet::decode(&datagram.octets) {
            Ok(packet) => packet,
            Err(error) => {
                ctx.emit(|| Event::UnreadableTunnelPacket(error));
                if let Some(answer) = error.answer(0) {
                    send_about_tunnels(gnb, &answer, ctx);
                }
                return;
            }
        };
        match packet.message {
            TunnelMessage::Data(octets) => {
                let packet_in_tunnel = UserPacket {
                    octets,
                    stands_for: datagram.stands_for,
                };
                if let Some((id, there)) = self.relay_for(gnb, packet.teid) {
                    let onward = Packet {
                        teid: there.teid,
                        sequence: None,
                        ..packet
                    };
                    self.relay(id, there, (&onward, &packet_in_tunnel), ctx);
                    return;
                }
                let flow = match packet.container {
                    Some(PduSessionContainer::Uplink(uplink)) => Some(uplink.qfi),
                    _ => None,
                };
                self.receive_from_phone(gnb, packet.teid, flow, &packet_in_tunnel, ctx);
            }
            TunnelMessage::EchoRequest => {
                let answer = Packet {
                    teid: Teid(0),
                    // Always there, unless the gNB makes a mistake (TS 29.281 §5.1).
                    sequence: Some(packet.sequence.unwrap_or(0)),
                    container: None,
                    message: TunnelMessage::EchoResponse,
                };
                send_about_tunnels(gnb, &answer, ctx);
            }
            TunnelMessage::ErrorIndication { teid, address } => {
                let is_from_there =
                    matches!(address, IpAddr::V4(address) if self.gnb_at(address) == Some(gnb));
                if is_from_there || !self.config.checks_senders {
                    ctx.emit(|| Event::TunnelLost { teid, address });
                } else {
                    ctx.emit(|| Event::Ignored);
                }
            }
            TunnelMessage::EndMarker => match self.relay_for(gnb, packet.teid) {
                Some((_, there)) => self.send_end_marker(there, ctx),
                None => ctx.emit(|| Event::Ignored),
            },
            TunnelMessage::EchoResponse | TunnelMessage::SupportedExtensionHeaders(_) => {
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
        let gnb = gnb.and_then(|address| self.gnb_at(address));
        let sent = gnb.ok_or(DropReason::NoRoute).and_then(|gnb| {
            let datagram = TunnelDatagram {
                octets: onward.encode().map_err(|_| DropReason::TooLong)?,
                marking: None,
                stands_for: packet.stands_for,
            };
            ctx.send(gnb, Message::N3(datagram));
            Ok(())
        });
        if let Err(reason) = sent {
            self.drop(Some(id), reason, packet.amount(), ctx);
        }
    }

    fn receive_from_phone(
        &mut self,
        gnb: NodeId,
        teid: Teid,
        flow: Option<Qfi>,
        packet: &UserPacket<'_>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(id) = self.session_of_tunnel(teid) else {
            self.drop(None, DropReason::UnknownTunnel, packet.amount(), ctx);
            // Silent if the packet names no tunnel (TS 29.281 §7.3.1), and for a while
            // after the start (TS 23.527 §4.3.2). Neither clause has an exception
            // for strangers, but the answers would tell them which tunnels exist.
            let is_stranger = self.config.checks_senders && !self.serves_any(gnb);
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
                send_about_tunnels(gnb, &answer, ctx);
            }
            return;
        };
        if !self.may_send(gnb, id, teid) {
            let session = self.sessions.get(&id);
            let is_relay = |it: &Session| it.rules().relays().any(|(here, _)| here == teid);
            if session.is_some_and(is_relay) {
                // The gNBs that may use it are known from its start.
                self.drop(Some(id), DropReason::WrongSender, packet.amount(), ctx);
            } else {
                self.keep_early((id, gnb), (teid, flow), packet, ctx);
            }
            return;
        }
        if packet.octets.is_empty() {
            // It measures delays (TS 29.281 §5.2.2.7), which we do not.
            ctx.emit(|| Event::Ignored);
            return;
        }
        self.forward(&[id], &Origin::Tunnel(teid, flow), packet, ctx);
    }

    pub(crate) fn gnb_at(&self, address: Ipv4Addr) -> Option<NodeId> {
        self.config.gnbs.at(address, self.config.n3_address)
    }

    /// Whether packets of a session can come from this gNB in this tunnel.
    pub(crate) fn may_send(&self, gnb: NodeId, id: Seid, teid: Teid) -> bool {
        let has_left = |session: &Session| {
            let mut gnbs = session.left_by_phone(teid);
            gnbs.any(|address| self.gnb_at(address) == Some(gnb))
        };
        !self.config.checks_senders
            || self.serves(gnb, id)
            || self.sessions.get(&id).is_some_and(has_left)
    }

    /// Whether this session has a tunnel to this gNB.
    fn serves(&self, gnb: NodeId, session: Seid) -> bool {
        self.served.contains(&(gnb, session))
    }

    /// Whether any session has a tunnel to this gNB.
    fn serves_any(&self, gnb: NodeId) -> bool {
        let sessions = (gnb, Seid(0))..=(gnb, Seid(u64::MAX));
        self.served.range(sessions).next().is_some()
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
                        match found.decide(pdr, way) {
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
                self.stop((id, way), Limit::Gate, packet.amount(), ctx);
            }
            (Err(DropReason::QuotaUsedUp), Some(id), _) => {
                self.stop((id, way), Limit::Quota, packet.amount(), ctx);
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
                let gnb = tunnel.addresses.v4();
                let gnb = gnb.and_then(|address| self.gnb_at(address));
                let in_tunnel = Packet {
                    teid: tunnel.teid,
                    sequence: None,
                    container: orders.flow.map(PduSessionContainer::Downlink),
                    message: TunnelMessage::Data(packet.octets),
                };
                let datagram = TunnelDatagram {
                    octets: in_tunnel.encode().map_err(|_| DropReason::TooLong)?,
                    // TS 29.244 §5.4.13.
                    marking: orders.forwarding.transport_level_marking,
                    stands_for,
                };
                (gnb, Message::N3(datagram))
            } else {
                let octets = packet.octets.to_vec();
                let network = orders.forwarding.network.as_ref();
                let network = self.data_network(network, packet.octets);
                (network, Message::N6(IpPacket { octets, stands_for }))
            };
        ctx.send(to.ok_or(DropReason::NoRoute)?, message);
        Ok(())
    }

    /// Tells a gNB that nothing more comes in this tunnel (TS 23.501 §5.8.2.9.1). One is enough,
    /// because it is not lost more easily than a packet.
    pub(crate) fn send_end_marker(&self, tunnel: Tunnel, ctx: &mut Ctx<'_, Self>) {
        let gnb = tunnel.addresses.v4();
        // Without a way there, no packet went there either.
        let Some(gnb) = gnb.and_then(|address| self.gnb_at(address)) else {
            return;
        };
        let marker = Packet {
            teid: tunnel.teid,
            sequence: None,
            container: None,
            message: TunnelMessage::EndMarker,
        };
        send_about_tunnels(gnb, &marker, ctx);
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

    /// Drops packets of a session that are more than it may use in this direction.
    pub(crate) fn stop(
        &mut self,
        (session, way): (Seid, Way),
        limit: Limit,
        amount: Amount,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(found) = self.sessions.get_mut(&session) {
            found.count(|traffic| traffic.dropped = traffic.dropped.plus(amount));
            let phone = found.rules().phones().first().copied();
            ctx.emit(|| match limit {
                Limit::Rate => Event::AboveRate {
                    session,
                    phone,
                    way,
                    amount,
                },
                Limit::Gate => Event::Stopped {
                    session,
                    phone,
                    way,
                    amount,
                },
                Limit::Quota => Event::AboveQuota {
                    session,
                    phone,
                    way,
                    amount,
                },
            });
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
                    DropReason::NotWanted => {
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

/// Sends a message that is not about user packets.
fn send_about_tunnels(gnb: NodeId, packet: &Packet<'_>, ctx: &mut Ctx<'_, Upf>) {
    match packet.encode() {
        Ok(octets) => ctx.send(gnb, Message::N3(TunnelDatagram::new(octets))),
        // The UPF fills in every field that the encoder checks.
        Err(_) => ctx.emit(|| Event::Ignored),
    }
}
