//! User packets go through the UPF as the rules say.

use std::{
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};

use rusty_core_codec::{
    gtpu::{
        self, Downlink, Message as TunnelMessage, PagingPolicyIndicator, PduSessionContainer,
        Uplink,
    },
    pfcp::{
        Addresses, ApplyAction, Cause, CreateFar, CreatePdr, CreateQer, DestinationInterface,
        Direction, Dscp, FarId, GateStatus, LocalTunnel, NetworkInstance, PdrId, PhoneAddress,
        PhoneTraffic, QerId, RemoveFar, RemovePdr, Seid, SessionDeletionRequest,
        SessionEstablishmentRequest, SourceInterface, UpdateFar, UpdateQer,
    },
    rate::Way,
    traffic::{Amount, IpPacket, TunnelDatagram},
};
use rusty_core_node::{Input, NodeId};
use rusty_core_types::{Qfi, Teid};
use rusty_core_upf::{DataNetwork, DropReason, Event, Gnbs, Message, Timer, Traffic};

use crate::bench::*;

pub(crate) const PHONE: Ipv4Addr = Ipv4Addr::new(10, 45, 0, 2);
const OTHER_PHONE: Ipv4Addr = Ipv4Addr::new(10, 45, 0, 3);
pub(crate) const SERVER: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 7);
const DNS: u16 = 53;
pub(crate) const HTTPS: u16 = 443;
/// The tunnel that the gNB chose.
pub(crate) const AT_GNB: u32 = 0x77;

/// Numbers of rules. A pair of detection and forwarding rule has the same number.
pub(crate) const UPLINK: u16 = 1;
pub(crate) const DOWNLINK: u16 = 2;

pub(crate) fn qfi(number: u8) -> Qfi {
    Qfi::new(number).unwrap()
}

/// A UDP packet of 32 octets.
pub(crate) fn udp(source: (Ipv4Addr, u16), destination: (Ipv4Addr, u16)) -> Vec<u8> {
    let mut packet = vec![0x45, 0, 0, 32, 0, 0, 0, 0, 64, 17, 0, 0];
    packet.extend(source.0.octets());
    packet.extend(destination.0.octets());
    packet.extend(source.1.to_be_bytes());
    packet.extend(destination.1.to_be_bytes());
    packet.extend([0, 12, 0, 0]);
    packet.extend(b"data");
    packet
}

pub(crate) fn from_phone() -> Vec<u8> {
    udp((PHONE, 40_000), (SERVER, DNS))
}

pub(crate) fn to_phone() -> Vec<u8> {
    udp((SERVER, DNS), (PHONE, 40_000))
}

pub(crate) fn in_tunnel(
    teid: Teid,
    container: Option<PduSessionContainer>,
    message: TunnelMessage<'_>,
) -> Vec<u8> {
    let packet = gtpu::Packet {
        teid,
        sequence: None,
        container,
        message,
    };
    packet.encode().unwrap()
}

pub(crate) fn uplink_flow(flow: u8) -> PduSessionContainer {
    PduSessionContainer::Uplink(Uplink::new(qfi(flow)))
}

/// A session with an address for its phone, whose packets are forwarded both ways.
pub(crate) fn session(phone: Ipv4Addr) -> SessionEstablishmentRequest {
    let phone = |direction| PhoneTraffic {
        direction,
        address: PhoneAddress::Given(Addresses::V4(phone)),
    };
    let uplink = with(pdr(UPLINK, Some(choose(None))), |pdr| {
        pdr.detection.phone = vec![phone(Direction::Source)];
        pdr.qers = vec![QerId(1)];
    });
    let downlink = with(pdr(DOWNLINK, None), |pdr| {
        pdr.detection.source = SourceInterface::Core;
        pdr.detection.phone = vec![phone(Direction::Destination)];
        pdr.outer_header_removal = None;
        pdr.far = Some(FarId(DOWNLINK.into()));
        pdr.qers = vec![QerId(1)];
    });
    with(establishment(), |request| {
        request.pdrs = vec![uplink, downlink];
        request.fars = vec![forward_to_network(UPLINK), forward_to_gnb(DOWNLINK, AT_GNB)];
        request.qers = vec![qer(1, 9)];
    })
}

fn forward_to_network(id: u16) -> CreateFar {
    with(far(id.into()), |far| {
        far.action = ApplyAction::FORW;
        far.forwarding = Some(forwarding(DestinationInterface::Core));
    })
}

fn forward_to_gnb(id: u16, teid: u32) -> CreateFar {
    let mut forwarding = forwarding(DestinationInterface::Access);
    forwarding.outer_header = Some(to_gnb(teid));
    with(far(id.into()), |far| {
        far.action = ApplyAction::FORW;
        far.forwarding = Some(forwarding);
    })
}

pub(crate) fn qer(id: u32, flow: u8) -> CreateQer {
    CreateQer {
        id: QerId(id),
        correlation: None,
        gate: GateStatus {
            uplink_open: true,
            downlink_open: true,
        },
        maximum: None,
        guaranteed: None,
        qfi: Some(qfi(flow)),
        reflective: None,
        paging_policy: None,
        averaging_window: None,
    }
}

/// A UPF that forwards the packets of one session.
pub(crate) struct Running {
    pub(crate) bench: Bench,
    pub(crate) id: Seid,
    /// The tunnel for packets from the phone.
    pub(crate) tunnel: Teid,
}

/// Forwarded packets of 32 octets.
pub(crate) const fn packets(number: u64) -> Amount {
    Amount {
        packets: number,
        octets: 32 * number,
    }
}

impl Running {
    fn new() -> Self {
        Self::with(|_| {})
    }

    pub(crate) fn with(change: impl FnOnce(&mut SessionEstablishmentRequest)) -> Self {
        Self::on(Bench::associated(), with(session(PHONE), change))
    }

    pub(crate) fn on(mut bench: Bench, request: SessionEstablishmentRequest) -> Self {
        let response = bench.establish(request);
        assert_eq!(response.cause, Cause::RequestAccepted);
        Self {
            bench,
            id: response.up_seid.unwrap().seid,
            tunnel: response.created_pdrs[0].tunnel.unwrap().teid,
        }
    }

    /// A datagram arrives from the gNB.
    pub(crate) fn n3(&mut self, octets: Vec<u8>) -> Vec<(NodeId, Message)> {
        self.n3_from(GNB, octets)
    }

    pub(crate) fn n3_from(&mut self, from: NodeId, octets: Vec<u8>) -> Vec<(NodeId, Message)> {
        let message = Message::N3(TunnelDatagram::new(octets));
        self.bench.input(Input::Message { from, message })
    }

    /// The phone sends a packet in flow 9.
    pub(crate) fn uplink(&mut self, packet: &[u8]) -> Vec<(NodeId, Message)> {
        let tunnel = self.tunnel;
        self.n3(in_tunnel(
            tunnel,
            Some(uplink_flow(9)),
            TunnelMessage::Data(packet),
        ))
    }

    /// The data network sends a packet.
    pub(crate) fn downlink(&mut self, octets: Vec<u8>) -> Vec<(NodeId, Message)> {
        let stands_for = None;
        let message = Message::N6(IpPacket {
            octets,
            stands_for,
            departure: None,
        });
        let from = INTERNET;
        self.bench.input(Input::Message { from, message })
    }

    #[track_caller]
    pub(crate) fn forwards_uplink(&mut self, packet: &[u8]) {
        assert_eq!(self.uplink(packet), [on_n6(INTERNET, packet)]);
        assert_eq!(self.bench.events, []);
    }

    /// The packet reaches this tunnel of the gNB, in this flow.
    #[track_caller]
    pub(crate) fn forwards_downlink(&mut self, packet: Vec<u8>, teid: u32, flow: u8) {
        let expected = on_n3(teid, Downlink::new(qfi(flow)), &packet);
        assert_eq!(self.downlink(packet), [expected]);
        assert_eq!(self.bench.events, []);
    }

    #[track_caller]
    pub(crate) fn drops_uplink(&mut self, packet: &[u8], reason: DropReason) {
        assert_eq!(self.uplink(packet), []);
        self.dropped(Some(self.id), reason, packet.len());
    }

    #[track_caller]
    pub(crate) fn drops_downlink(
        &mut self,
        packet: Vec<u8>,
        session: Option<Seid>,
        reason: DropReason,
    ) {
        let length = packet.len();
        assert_eq!(self.downlink(packet), []);
        self.dropped(session, reason, length);
    }

    /// Nothing may pass in this direction.
    #[track_caller]
    pub(crate) fn stops(&mut self, way: Way, packet: Vec<u8>) {
        let amount = Amount {
            packets: 1,
            octets: packet.len() as u64,
        };
        let sent = match way {
            Way::Uplink => self.uplink(&packet),
            Way::Downlink => self.downlink(packet),
        };
        assert_eq!(sent, []);
        assert_eq!(self.bench.events, [self.stopped(way, amount)]);
    }

    pub(crate) fn stopped(&self, way: Way, amount: Amount) -> Event {
        Event::Stopped {
            session: self.id,
            phone: Some(PHONE),
            way,
            amount,
        }
    }

    /// Nothing but this was reported.
    #[track_caller]
    pub(crate) fn dropped(&self, session: Option<Seid>, reason: DropReason, octets: usize) {
        let amount = Amount {
            packets: 1,
            octets: octets as u64,
        };
        let expected = Event::Dropped {
            session,
            reason,
            amount,
        };
        assert_eq!(self.bench.events, [expected]);
    }

    /// It was reported that one packet waits.
    #[track_caller]
    pub(crate) fn has_kept(&self, octets: usize) {
        let amount = Amount {
            packets: 1,
            octets: octets as u64,
        };
        let session = self.id;
        assert_eq!(self.bench.events, [Event::Buffered { session, amount }]);
    }

    /// Nobody said that the packets that wait came from the right gNB. There are this many.
    #[track_caller]
    pub(crate) fn gives_up(&mut self, count: usize) {
        let timer = Timer::Early(self.id);
        assert_eq!(self.bench.input(Input::Timer(timer)), []);
        assert_eq!(self.bench.events.len(), count);
        for event in &self.bench.events {
            let reason = DropReason::WrongSender;
            assert!(matches!(event, Event::Dropped { reason: it, .. } if *it == reason));
        }
    }

    pub(crate) fn traffic(&self) -> Traffic {
        let mut sessions = self.bench.upf.sessions();
        let (_, session) = sessions.find(|(id, _)| *id == self.id).unwrap();
        session.traffic()
    }
}

/// A packet as it goes to a data network.
pub(crate) fn on_n6(to: NodeId, packet: &[u8]) -> (NodeId, Message) {
    let packet = IpPacket {
        octets: packet.to_vec(),
        stands_for: None,
        departure: None,
    };
    (to, Message::N6(packet))
}

/// A packet as it goes to the gNB.
pub(crate) fn on_n3(teid: u32, flow: Downlink, packet: &[u8]) -> (NodeId, Message) {
    let container = Some(PduSessionContainer::Downlink(flow));
    let octets = in_tunnel(Teid(teid), container, TunnelMessage::Data(packet));
    (GNB, Message::N3(TunnelDatagram::new(octets)))
}

#[test]
fn packets_are_forwarded_both_ways() {
    let mut upf = Running::new();
    upf.forwards_uplink(&from_phone());
    upf.forwards_downlink(to_phone(), AT_GNB, 9);
    upf.forwards_downlink(to_phone(), AT_GNB, 9);
    let expected = Traffic {
        uplink: packets(1),
        downlink: packets(2),
        dropped: Amount::default(),
        no_room: Amount::default(),
        not_wanted: Amount::default(),
    };
    assert_eq!(upf.traffic(), expected);
}

/// The octets on N3, written out by hand (TS 29.281 §5.1, TS 38.415 §5.5.2.1).
#[test]
fn the_tunnel_header_has_the_flow() {
    let mut upf = Running::new();
    let sent = upf.downlink(to_phone());
    let [(GNB, Message::N3(datagram))] = &sent[..] else {
        panic!("{sent:?}");
    };
    let header = [
        0x34, 255, 0, 40, 0, 0, 0, 0x77, 0, 0, 0, 0x85, 1, 0x00, 9, 0,
    ];
    assert_eq!(datagram.octets, [&header[..], &to_phone()].concat());
}

#[test]
fn addresses_of_others_are_dropped() {
    let mut upf = Running::new();
    let forged = udp((OTHER_PHONE, 40_000), (SERVER, DNS));
    upf.drops_uplink(&forged, DropReason::NoMatch);
    let nobody = udp((SERVER, DNS), (OTHER_PHONE, 40_000));
    upf.drops_downlink(nobody, None, DropReason::NoMatch);
    let expected = Traffic {
        dropped: packets(1),
        ..Traffic::default()
    };
    assert_eq!(upf.traffic(), expected);
}

/// Also if another session has the address.
#[test]
fn a_phone_cannot_use_the_address_of_another() {
    let first = Running::new();
    let mut second = Running::on(first.bench, session(OTHER_PHONE));
    second.drops_uplink(&from_phone(), DropReason::NoMatch);
    second.forwards_uplink(&udp((OTHER_PHONE, 40_000), (SERVER, DNS)));
}

#[test]
fn what_is_not_ipv4_is_dropped() {
    let mut upf = Running::new();
    for packet in [&b"x"[..], &[0x60; 40], &from_phone()[..31]] {
        upf.drops_uplink(packet, DropReason::NotIpv4);
        upf.drops_downlink(packet.to_vec(), None, DropReason::NotIpv4);
    }
    // An empty one only measures delays.
    assert_eq!(upf.uplink(&[]), []);
    assert_eq!(upf.bench.events, [Event::Ignored]);
}

#[test]
fn a_packet_that_does_not_fit_in_a_tunnel_is_dropped() {
    let mut upf = Running::new();
    let mut packet = to_phone();
    packet.resize(65_535, 0);
    packet[2..4].copy_from_slice(&[0xFF, 0xFF]);
    let id = upf.id;
    upf.drops_downlink(packet, Some(id), DropReason::TooLong);
}

/// The SMF can have packets for the phone dropped, then forwarded, and dropped again.
#[test]
fn the_action_of_a_rule_decides() {
    let mut upf = Running::with(|request| request.fars[1] = far(DOWNLINK.into()));
    let id = upf.id;
    upf.drops_downlink(to_phone(), Some(id), DropReason::Rule);

    let to_gnb = with(new_forwarding(), |new| new.outer_header = Some(to_gnb(5)));
    let request = with(modification(), |request| {
        request.update_fars = vec![update_far(DOWNLINK.into(), Some(to_gnb))];
    });
    assert_eq!(upf.bench.modify(id, request).cause, Cause::RequestAccepted);
    upf.forwards_downlink(to_phone(), 5, 9);

    let request = with(modification(), |request| {
        let action = Some(ApplyAction::DROP);
        let update = update_far(DOWNLINK.into(), None);
        request.update_fars = vec![UpdateFar { action, ..update }];
    });
    assert_eq!(upf.bench.modify(id, request).cause, Cause::RequestAccepted);
    upf.drops_downlink(to_phone(), Some(id), DropReason::Rule);

    // Without the rule, nothing says what to do. What was counted before is still there.
    let id_of_far = FarId(DOWNLINK.into());
    let request = with(modification(), |request| {
        request.remove_fars = vec![RemoveFar { id: id_of_far }];
    });
    assert_eq!(upf.bench.modify(id, request).cause, Cause::RequestAccepted);
    upf.drops_downlink(to_phone(), Some(id), DropReason::Rule);
    let traffic = upf.traffic();
    assert_eq!(
        (traffic.downlink, traffic.dropped),
        (packets(1), packets(3))
    );
}

#[test]
fn a_session_that_ended_gets_no_packets() {
    let mut upf = Running::new();
    let id = upf.id;
    let remove = |number| RemovePdr { id: PdrId(number) };
    let request = with(modification(), |request| {
        request.remove_pdrs = vec![remove(DOWNLINK)];
    });
    assert_eq!(upf.bench.modify(id, request).cause, Cause::RequestAccepted);
    upf.drops_downlink(to_phone(), None, DropReason::NoMatch);
    upf.forwards_uplink(&from_phone());

    let mut upf = Running::new();
    let id = upf.id;
    upf.bench.ask(SMF, Some(id), SessionDeletionRequest {});
    upf.drops_downlink(to_phone(), None, DropReason::NoMatch);
    assert_eq!(upf.uplink(&from_phone()), []);
    upf.dropped(None, DropReason::UnknownTunnel, 32);

    // The same if the SMF sets up a new association.
    let mut upf = Running::new();
    upf.bench.associate(SMF, "smf.example");
    upf.drops_downlink(to_phone(), None, DropReason::NoMatch);
}

#[test]
fn a_gate_closes_one_direction() {
    let mut upf = Running::new();
    let id = upf.id;
    for (uplink_open, downlink_open) in [(false, true), (true, false)] {
        let gate = GateStatus {
            uplink_open,
            downlink_open,
        };
        let request = with(modification(), |request| {
            request.update_qers = vec![UpdateQer {
                id: QerId(1),
                correlation: None,
                gate: Some(gate),
                maximum: None,
                guaranteed: None,
                qfi: None,
                reflective: None,
                paging_policy: None,
                averaging_window: None,
            }];
        });
        assert_eq!(upf.bench.modify(id, request).cause, Cause::RequestAccepted);
        if uplink_open {
            upf.forwards_uplink(&from_phone());
        } else {
            upf.stops(Way::Uplink, from_phone());
        }
        if downlink_open {
            upf.forwards_downlink(to_phone(), AT_GNB, 9);
        } else {
            upf.stops(Way::Downlink, to_phone());
        }
    }
    let one = |packet: Vec<u8>| Amount {
        packets: 1,
        octets: packet.len() as u64,
    };
    let expected = Traffic {
        uplink: one(from_phone()),
        downlink: one(to_phone()),
        dropped: one(from_phone()).plus(one(to_phone())),
        ..Traffic::default()
    };
    assert_eq!(upf.traffic(), expected);
}

/// One closed gate is enough, whichever rule has it.
#[test]
fn every_gate_has_to_be_open() {
    let mut upf = Running::with(|request| {
        let mut closed = qer(2, 9);
        closed.gate.uplink_open = false;
        request.qers.push(closed);
        request.pdrs[0].qers.push(QerId(2));
    });
    upf.stops(Way::Uplink, from_phone());
}

#[test]
fn packets_are_marked_as_the_rules_say() {
    let policy = PagingPolicyIndicator::new(3);
    let mut upf = Running::with(|request| {
        request.qers[0].reflective = Some(true);
        request.qers[0].paging_policy = policy;
        let forwarding = request.fars[1].forwarding.as_mut().unwrap();
        forwarding.transport_level_marking = Some(Dscp(46));
    });
    let flow = Downlink {
        reflective: true,
        paging_policy: policy,
        ..Downlink::new(qfi(9))
    };
    let (to, message) = on_n3(AT_GNB, flow, &to_phone());
    let Message::N3(mut datagram) = message else {
        panic!("{message:?}");
    };
    datagram.marking = Some(Dscp(46));
    assert_eq!(upf.downlink(to_phone()), [(to, Message::N3(datagram))]);
}

/// A second flow, 5, for web traffic. Its detection rules come first in both directions.
pub(crate) fn with_web_flow(request: &mut SessionEstablishmentRequest) {
    // Both uplink rules are about the same tunnel.
    request.pdrs[0].detection.tunnel = Some(choose(Some(1)));
    let web = |old: &CreatePdr, id| {
        with(old.clone(), |pdr| {
            pdr.id = PdrId(id);
            pdr.precedence = old.precedence - 1;
            pdr.detection.filters = vec![filter("permit out 17 from any 443 to assigned")];
            pdr.qers = vec![QerId(2)];
        })
    };
    let mut uplink = web(&request.pdrs[0], 11);
    uplink.detection.flows = vec![qfi(5)];
    let mut downlink = web(&request.pdrs[1], 12);
    downlink.far = Some(FarId(12));
    request.pdrs[0].detection.flows = vec![qfi(9)];
    request.pdrs.extend([uplink, downlink]);
    request.fars.push(forward_to_gnb(12, 0x99));
    request.qers.push(qer(2, 5));
}

#[test]
fn the_first_rule_that_matches_decides() {
    let mut upf = Running::with(with_web_flow);
    let web = udp((SERVER, HTTPS), (PHONE, 40_000));
    upf.forwards_downlink(web, 0x99, 5);
    upf.forwards_downlink(to_phone(), AT_GNB, 9);
}

/// The phone may not send in another flow than the rules for it say
/// (TS 23.501 §5.7.1.7).
#[test]
fn packets_must_be_in_their_flow() {
    let mut upf = Running::with(with_web_flow);
    let web = udp((PHONE, 40_000), (SERVER, HTTPS));
    for (container, packet, passes) in [
        (Some(uplink_flow(5)), &web, true),
        (Some(uplink_flow(9)), &from_phone(), true),
        (Some(uplink_flow(5)), &from_phone(), false),
        (Some(uplink_flow(6)), &web, false),
        (None, &web, false),
        // That is for the other direction.
        (
            Some(PduSessionContainer::Downlink(Downlink::new(qfi(5)))),
            &web,
            false,
        ),
    ] {
        let tunnel = upf.tunnel;
        let sent = upf.n3(in_tunnel(tunnel, container, TunnelMessage::Data(packet)));
        assert_eq!(sent.len(), usize::from(passes), "{container:?}");
        if !passes {
            upf.dropped(Some(upf.id), DropReason::NoMatch, 32);
        }
    }
}

/// A rule is about its tunnel only, also if the session has others.
#[test]
fn packets_must_be_in_the_tunnel_of_their_rule() {
    let mut bench = Bench::associated();
    let response = bench.establish(with(session(PHONE), |request| {
        let web = with(request.pdrs[0].clone(), |pdr| {
            pdr.id = PdrId(11);
            pdr.detection.filters = vec![filter("permit out 17 from any 443 to assigned")];
        });
        request.pdrs.push(web);
    }));
    let tunnels = response.created_pdrs.iter().map(|it| it.tunnel.unwrap());
    let tunnels: Vec<_> = tunnels.map(|tunnel| tunnel.teid).collect();
    let id = response.up_seid.unwrap().seid;
    let tunnel = tunnels[1];
    let mut upf = Running { bench, id, tunnel };
    upf.drops_uplink(&from_phone(), DropReason::NoMatch);
    upf.forwards_uplink(&udp((PHONE, 40_000), (SERVER, HTTPS)));
}

#[test]
fn rules_choose_the_data_network() {
    let company = NodeId::new(4, 1);
    let name = |name: &[u8]| NetworkInstance(name.to_vec());
    let two_networks = || {
        let mut bench = Bench::with(|config| {
            let whole = DataNetwork::whole(name(b"company"));
            config.data_networks.insert(company, whole);
        });
        bench.associate(SMF, "smf.example");
        bench
    };
    let in_network = |network: &[u8]| {
        with(session(PHONE), |request| {
            request.pdrs[1].detection.network = Some(name(network));
            let forwarding = request.fars[0].forwarding.as_mut().unwrap();
            forwarding.network = Some(name(network));
        })
    };
    let mut upf = Running::on(two_networks(), in_network(b"company"));
    assert_eq!(upf.uplink(&from_phone()), [on_n6(company, &from_phone())]);
    // The same address in another network is another phone.
    upf.drops_downlink(to_phone(), None, DropReason::NoMatch);
    let mut both = Running::on(upf.bench, in_network(b"internet"));
    both.forwards_uplink(&from_phone());
    both.forwards_downlink(to_phone(), AT_GNB, 9);

    // A rule for a network that is not there, or that leaves open which one.
    let mut upf = Running::on(two_networks(), in_network(b"nowhere"));
    upf.drops_uplink(&from_phone(), DropReason::NoRoute);
    let mut upf = Running::on(two_networks(), session(PHONE));
    upf.drops_uplink(&from_phone(), DropReason::NoRoute);
}

/// Two servers of a data network are near the UPF. It may reach the rest or not.
#[test]
fn packets_go_to_the_part_of_the_network_where_the_receiver_is() {
    let near = |number| NodeId::new(4, number);
    let addresses = [1, 2].map(|number| Ipv4Addr::new(198, 51, 100, number));
    let to = |server| udp((PHONE, 40_000), (server, HTTPS));
    for reaches_the_rest in [true, false] {
        let mut bench = Bench::with(|config| {
            if !reaches_the_rest {
                config.data_networks.clear();
            }
            for (address, number) in addresses.into_iter().zip(1..) {
                let part = DataNetwork {
                    name: NetworkInstance(b"internet".into()),
                    hosts: Some([address].into()),
                };
                config.data_networks.insert(near(number), part);
            }
        });
        bench.associate(SMF, "smf.example");
        let mut upf = Running::on(bench, session(PHONE));
        for (address, number) in addresses.into_iter().zip(1..) {
            assert_eq!(
                upf.uplink(&to(address)),
                [on_n6(near(number), &to(address))]
            );
        }
        if reaches_the_rest {
            upf.forwards_uplink(&to(SERVER));
        } else {
            upf.drops_uplink(&to(SERVER), DropReason::NoRoute);
        }
        // What comes from there is for the same phone.
        let from = near(2);
        let packet = IpPacket {
            octets: to_phone(),
            stands_for: None,
            departure: None,
        };
        let message = Message::N6(packet);
        assert_eq!(upf.bench.input(Input::Message { from, message }).len(), 1);
    }
}

#[test]
fn an_unknown_gnb_gets_nothing() {
    let mut upf = Running::with(|request| {
        let forwarding = request.fars[1].forwarding.as_mut().unwrap();
        let mut header = to_gnb(1);
        header.0.addresses = Addresses::V4(ELSEWHERE);
        forwarding.outer_header = Some(header);
    });
    let id = upf.id;
    upf.drops_downlink(to_phone(), Some(id), DropReason::NoRoute);
}

#[test]
fn packets_from_an_unknown_network_are_ignored() {
    let mut upf = Running::new();
    let message = Message::N6(IpPacket {
        octets: to_phone(),
        stands_for: None,
        departure: None,
    });
    let from = NodeId::new(4, 7);
    assert_eq!(upf.bench.input(Input::Message { from, message }), []);
    assert_eq!(upf.bench.events, [Event::Ignored]);
}

/// The SMF must avoid that, but if it happens it must be clear who gets the packets.
#[test]
fn the_newest_session_with_an_address_gets_the_packets() {
    let old = Running::new();
    let newer = with(session(PHONE), |request| {
        request.fars[1] = forward_to_gnb(DOWNLINK, 0x88);
    });
    let mut new = Running::on(old.bench, newer);
    new.forwards_downlink(to_phone(), 0x88, 9);
    let id = new.id;
    new.bench.ask(SMF, Some(id), SessionDeletionRequest {});
    new.forwards_downlink(to_phone(), AT_GNB, 9);
}

/// One message counts for many packets, follows the same rules, and still stands for
/// them behind the UPF.
#[test]
fn examples_are_counted_for_all_that_they_stand_for() {
    let mut upf = Running::new();
    let amount = Amount {
        packets: 1_000,
        octets: 1_200_000,
    };
    let stands_for = Some(amount.into());
    let from_gnb = |upf: &mut Running, packet: &[u8]| {
        let octets = in_tunnel(
            upf.tunnel,
            Some(uplink_flow(9)),
            TunnelMessage::Data(packet),
        );
        let message = Message::N3(TunnelDatagram {
            stands_for,
            ..TunnelDatagram::new(octets)
        });
        upf.bench.input(Input::Message { from: GNB, message })
    };
    let octets = from_phone();
    let expected = Message::N6(IpPacket {
        octets,
        stands_for,
        departure: None,
    });
    assert_eq!(from_gnb(&mut upf, &from_phone()), [(INTERNET, expected)]);

    let message = Message::N6(IpPacket {
        octets: to_phone(),
        stands_for,
        departure: None,
    });
    let from = INTERNET;
    let sent = upf.bench.input(Input::Message { from, message });
    let (_, example) = on_n3(AT_GNB, Downlink::new(qfi(9)), &to_phone());
    let Message::N3(mut example) = example else {
        panic!("{example:?}");
    };
    example.stands_for = stands_for;
    assert_eq!(sent, [(GNB, Message::N3(example))]);

    let forged = udp((OTHER_PHONE, 1), (SERVER, DNS));
    assert_eq!(from_gnb(&mut upf, &forged), []);
    let dropped = Event::Dropped {
        session: Some(upf.id),
        reason: DropReason::NoMatch,
        amount,
    };
    assert_eq!(upf.bench.events, [dropped]);
    // Real packets are counted with them.
    upf.forwards_uplink(&from_phone());
    let expected = Traffic {
        uplink: amount.plus(packets(1)),
        downlink: amount,
        dropped: amount,
        no_room: Amount::default(),
        not_wanted: Amount::default(),
    };
    assert_eq!(upf.traffic(), expected);
}

/// The octets are written out by hand (TS 29.281 §7.2).
#[test]
fn echo_requests_are_answered() {
    let mut upf = Running::new();
    let request = [0x32, 1, 0, 4, 0, 0, 0, 0, 0x12, 0x34, 0, 0];
    let answer = [0x32, 2, 0, 6, 0, 0, 0, 0, 0x12, 0x34, 0, 0, 14, 0];
    let expected = Message::N3(TunnelDatagram::new(answer.into()));
    assert_eq!(upf.n3(request.into()), [(GNB, expected)]);
    assert_eq!(upf.bench.events, []);
}

fn error_indication(teid: Teid) -> (NodeId, Message) {
    let packet = gtpu::Packet {
        teid: Teid(0),
        sequence: Some(0),
        container: None,
        message: TunnelMessage::ErrorIndication {
            teid,
            address: IpAddr::V4(N3),
        },
    };
    let octets = packet.encode().unwrap();
    (GNB, Message::N3(TunnelDatagram::new(octets)))
}

#[test]
fn unknown_tunnels_are_reported_after_a_while() {
    let mut upf = Running::new();
    let start = upf.bench.now;
    let unknown = Teid(upf.tunnel.0 ^ 1);
    let data = |teid| in_tunnel(teid, Some(uplink_flow(9)), TunnelMessage::Data(b"any"));
    for (since_start, expected) in [
        (SILENCE.saturating_sub(Duration::from_nanos(1)), vec![]),
        (SILENCE, vec![error_indication(unknown)]),
    ] {
        upf.bench.now = start.after(since_start);
        assert_eq!(upf.n3(data(unknown)), expected);
        upf.dropped(None, DropReason::UnknownTunnel, 3);
    }
    // The same without a user packet in it.
    let empty = in_tunnel(unknown, None, TunnelMessage::Data(&[]));
    assert_eq!(upf.n3(empty), [error_indication(unknown)]);
    // 0 is no tunnel, and an end marker is no data.
    assert_eq!(upf.n3(data(Teid(0))), []);
    let end = in_tunnel(unknown, None, TunnelMessage::EndMarker);
    assert_eq!(upf.n3(end), []);
}

#[test]
fn other_messages_about_tunnels_change_nothing() {
    let mut upf = Running::new();
    let before = upf.bench.upf.clone();
    let (_, Message::N3(lost)) = error_indication(Teid(AT_GNB)) else {
        panic!("an error indication is on N3");
    };
    assert_eq!(upf.n3(lost.octets), []);
    let expected = Event::TunnelLost {
        teid: Teid(AT_GNB),
        address: IpAddr::V4(N3),
    };
    assert_eq!(upf.bench.events, [expected]);

    let tunnel = upf.tunnel;
    let end = in_tunnel(tunnel, None, TunnelMessage::EndMarker);
    assert_eq!(upf.n3(end), []);
    assert_eq!(upf.bench.events, [Event::Ignored]);

    assert_eq!(upf.n3(b"GET /".to_vec()), []);
    let unreadable = Event::UnreadableTunnelPacket(gtpu::DecodeError::TooShort);
    assert_eq!(upf.bench.events, [unreadable]);
    assert_eq!(upf.bench.upf, before);
}

pub(crate) const STRANGER: NodeId = NodeId::new(3, 9);

/// A UPF that can have strangers on N3.
pub(crate) fn careful() -> Bench {
    Bench::associated_with(|config| config.checks_senders = true)
}

#[test]
fn strangers_cannot_send_as_a_phone() {
    let mut upf = Running::on(careful(), session(PHONE));
    upf.forwards_uplink(&from_phone());

    let octets = from_phone();
    let packet = in_tunnel(
        upf.tunnel,
        Some(uplink_flow(9)),
        TunnelMessage::Data(&octets),
    );
    assert_eq!(upf.n3_from(STRANGER, packet), []);
    upf.has_kept(octets.len());
    upf.gives_up(1);
    assert_eq!(upf.traffic().uplink, packets(1));
}

/// Or strangers could try numbers until they find one.
#[test]
fn strangers_cannot_find_out_which_tunnels_exist() {
    let mut upf = Running::on(careful(), session(PHONE));
    upf.bench.now = upf.bench.now.after(SILENCE);
    let to = |tunnel| in_tunnel(tunnel, Some(uplink_flow(9)), TunnelMessage::Data(&[1; 20]));
    let (exists, unknown) = (upf.tunnel, Teid(upf.tunnel.0 ^ 1));
    assert_eq!(upf.n3_from(STRANGER, to(exists)), []);
    assert_eq!(upf.n3_from(STRANGER, to(unknown)), []);
    // The gNB of a session has to know (TS 29.281 §7.3.1).
    assert_eq!(upf.n3_from(GNB, to(unknown)), [error_indication(unknown)]);

    upf.bench.ask(SMF, Some(upf.id), SessionDeletionRequest {});
    assert_eq!(upf.n3_from(GNB, to(exists)), []);
}

#[test]
fn only_the_gnb_itself_reports_a_lost_tunnel() {
    let lost = |address| {
        let message = TunnelMessage::ErrorIndication {
            teid: Teid(AT_GNB),
            address: IpAddr::V4(address),
        };
        let packet = gtpu::Packet {
            teid: Teid(0),
            sequence: Some(0),
            container: None,
            message,
        };
        packet.encode().unwrap()
    };
    let mut upf = Running::on(careful(), session(PHONE));
    let before = upf.bench.upf.clone();
    for (from, address, is_heard) in [
        (GNB, GNB_ADDRESS, true),
        (STRANGER, GNB_ADDRESS, false),
        (GNB, ELSEWHERE, false),
    ] {
        assert_eq!(upf.n3_from(from, lost(address)), []);
        let is_ignored = upf.bench.events == [Event::Ignored];
        assert_eq!(is_ignored, !is_heard, "{from:?} {address}");
        assert_eq!(upf.bench.upf, before);
    }
}

/// The address comes from the gNB, through the AMF and the SMF.
#[test]
fn packets_of_phones_go_only_to_other_machines() {
    let local = Ipv4Addr::LOCALHOST;
    for (own, address, is_fine) in [
        (N3, GNB_ADDRESS, true),
        (N3, N3, false),
        (N3, Ipv4Addr::UNSPECIFIED, false),
        (N3, Ipv4Addr::BROADCAST, false),
        (N3, Ipv4Addr::new(224, 0, 0, 1), false),
        (N3, local, false),
        (Ipv4Addr::new(127, 0, 0, 5), local, true),
        (
            Ipv4Addr::new(127, 0, 0, 5),
            Ipv4Addr::new(127, 0, 0, 5),
            false,
        ),
    ] {
        let bench = Bench::associated_with(|config| {
            config.n3_address = own;
            config.gnbs = Gnbs::Anywhere { group: 7 };
        });
        let request = with(session(PHONE), |request| {
            let forwarding = request.fars[1].forwarding.as_mut().unwrap();
            let header = forwarding.outer_header.as_mut().unwrap();
            header.0.addresses = Addresses::V4(address);
        });
        let mut upf = Running::on(bench, request);
        if is_fine {
            let sent = upf.downlink(to_phone());
            assert_eq!(sent[0].0, NodeId::new(7, address.to_bits()));
        } else {
            upf.drops_downlink(to_phone(), Some(upf.id), DropReason::NoRoute);
        }
    }
}

/// A type of extension header that the receiver must understand gets the list of those
/// that it does (TS 29.281 §7.2.3).
#[test]
fn unknown_extension_headers_are_answered() {
    let mut upf = Running::new();
    let packet = [0x34, 255, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0xC1, 1, 0, 0, 0];
    let answer = [0x32, 31, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 141, 1, 0x85];
    let expected = Message::N3(TunnelDatagram::new(answer.into()));
    assert_eq!(upf.n3(packet.into()), [(GNB, expected)]);
}

/// The SMF can name the tunnel of a session in a new detection, which still finds it.
#[test]
fn a_changed_rule_applies_to_the_next_packet() {
    let mut upf = Running::new();
    let id = upf.id;
    let (_, session) = upf.bench.upf.sessions().next().unwrap();
    let old = session.rules().pdrs[&PdrId(UPLINK)].detection.clone();
    assert!(matches!(old.tunnel, Some(LocalTunnel::Given(_))));
    let only_web = with(old, |detection| {
        detection.filters = vec![filter("permit out 17 from any 443 to assigned")];
    });
    let request = with(modification(), |request| {
        request.update_pdrs = vec![with(update_pdr(UPLINK), |pdr| {
            pdr.detection = Some(only_web);
        })];
    });
    assert_eq!(upf.bench.modify(id, request).cause, Cause::RequestAccepted);
    upf.drops_uplink(&from_phone(), DropReason::NoMatch);
    upf.forwards_uplink(&udp((PHONE, 40_000), (SERVER, HTTPS)));
}
