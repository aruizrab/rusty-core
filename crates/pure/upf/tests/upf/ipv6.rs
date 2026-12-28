//! Sessions with IPv6, whose phones ask the SMF for their prefix through the UPF.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use rusty_core_codec::{
    gtpu::{Downlink, Message as TunnelMessage},
    pfcp::{
        Addresses, ApplyAction, Cause, CreateFar, CreatePdr, DestinationInterface, Direction,
        Family, FarId, NetworkInstance, OuterHeaderCreation, PdnType, PdrId, PhoneAddress,
        PhoneTraffic, QerId, SessionDeletionRequest, SessionEstablishmentRequest, SourceInterface,
        Tunnel,
    },
    router::{Advertisement, Solicitation, link_local},
    traffic::TunnelDatagram,
    udp::Datagram,
};
use rusty_core_node::{Input, NodeId};
use rusty_core_types::Teid;
use rusty_core_upf::{DropReason, Event, Message, Traffic};

use crate::{bench::*, forwarding::*};

const PREFIX: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0x0A2D, 2, 0, 0, 0, 0);
const ADDRESS: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0x0A2D, 2, 0, 0, 0, 2);
const SERVER_6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0xC633, 0x6407, 0, 0, 0, 1);
/// The tunnel that the SMF chose, and its address.
const AT_SMF: Teid = Teid(0x99);
const N4: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 3);
/// Rules for what the phone asks routers, and for the answers.
const ASK: u16 = 3;
const ANSWER: u16 = 4;

fn between(source: impl Into<IpAddr>, destination: impl Into<IpAddr>) -> Vec<u8> {
    let datagram = Datagram {
        source: SocketAddr::new(source.into(), 4000),
        destination: SocketAddr::new(destination.into(), 53),
        data: b"data",
    };
    datagram.encode().unwrap()
}

fn to_smf() -> CreateFar {
    let mut forwarding = forwarding(DestinationInterface::CpFunction);
    forwarding.outer_header = Some(OuterHeaderCreation(Tunnel {
        teid: AT_SMF,
        addresses: Addresses::V4(N4),
    }));
    with(far(ASK.into()), |far| {
        far.action = ApplyAction::FORW;
        far.forwarding = Some(forwarding);
    })
}

/// A rule for what the phone sends to all routers.
fn ask() -> CreatePdr {
    with(pdr(ASK, Some(choose(Some(1)))), |pdr| {
        pdr.precedence = 1;
        pdr.detection.filters = vec![filter("permit out 58 from ff02::2 to any")];
        pdr.far = Some(FarId(ASK.into()));
    })
}

fn answer() -> CreatePdr {
    with(pdr(ANSWER, Some(choose(None))), |pdr| {
        pdr.detection.source = SourceInterface::CpFunction;
        pdr.far = Some(FarId(DOWNLINK.into()));
        pdr.qers = vec![QerId(1)];
    })
}

/// A session with these addresses, as an SMF would ask for it.
fn session_6(addresses: Addresses) -> SessionEstablishmentRequest {
    with(session(PHONE), |request| {
        request.pdn_type = Some(match addresses {
            Addresses::V4(_) => PdnType::Ipv4,
            Addresses::V6(_) => PdnType::Ipv6,
            Addresses::Both(..) => PdnType::Ipv4v6,
        });
        for pdr in &mut request.pdrs {
            for phone in &mut pdr.detection.phone {
                phone.address = PhoneAddress::Given(addresses);
            }
        }
        request.pdrs[0].detection.tunnel = Some(choose(Some(1)));
        request.pdrs.extend([ask(), answer()]);
        request.fars.push(to_smf());
    })
}

struct Ipv6 {
    running: Running,
    /// The tunnel in which the SMF answers.
    answers: Teid,
}

impl Ipv6 {
    fn new(addresses: Addresses) -> Self {
        let mut bench = Bench::associated();
        let response = bench.establish(session_6(addresses));
        assert_eq!(response.cause, Cause::RequestAccepted);
        let created = response.created_pdrs;
        let tunnel = |rule| {
            let created = created.iter().find(|created| created.id == PdrId(rule));
            created.unwrap().tunnel.unwrap().teid
        };
        // What the phone asks comes in the same tunnel as all other packets.
        assert_eq!(tunnel(1), tunnel(ASK));
        assert_ne!(tunnel(1), tunnel(ANSWER));
        Self {
            answers: tunnel(ANSWER),
            running: Running {
                bench,
                id: response.up_seid.unwrap().seid,
                tunnel: tunnel(1),
            },
        }
    }

    fn smf_sends(&mut self, from: NodeId, octets: Vec<u8>) -> Vec<(NodeId, Message)> {
        let message = Message::N4u(TunnelDatagram::new(octets));
        self.running.bench.input(Input::Message { from, message })
    }
}

#[test]
fn a_phone_can_use_every_address_of_its_prefix() {
    let mut upf = Ipv6::new(Addresses::V6(PREFIX)).running;
    let other = Ipv6Addr::from_bits(PREFIX.to_bits() | u128::from(u64::MAX));
    for phone in [ADDRESS, other] {
        upf.forwards_uplink(&between(phone, SERVER_6));
        upf.forwards_downlink(between(SERVER_6, phone), AT_GNB, 9);
    }
    // The next prefix, and one that differs in the first bits only.
    for bit in [64, 127] {
        let stranger = Ipv6Addr::from_bits(ADDRESS.to_bits() ^ 1 << bit);
        upf.drops_uplink(&between(stranger, SERVER_6), DropReason::NoMatch);
        upf.drops_downlink(between(SERVER_6, stranger), None, DropReason::NoMatch);
    }
    // It has no IPv4 address.
    upf.drops_uplink(&from_phone(), DropReason::NoMatch);
    upf.drops_downlink(to_phone(), None, DropReason::NoMatch);
}

#[test]
fn a_session_can_have_both_versions() {
    let mut upf = Ipv6::new(Addresses::Both(PHONE, PREFIX)).running;
    upf.forwards_uplink(&between(ADDRESS, SERVER_6));
    upf.forwards_downlink(between(SERVER_6, ADDRESS), AT_GNB, 9);
    upf.forwards_uplink(&from_phone());
    upf.forwards_downlink(to_phone(), AT_GNB, 9);
    // After its end, nothing is left of either.
    let id = upf.id;
    upf.bench.ask(SMF, Some(id), SessionDeletionRequest {});
    upf.drops_downlink(between(SERVER_6, ADDRESS), None, DropReason::NoMatch);
    upf.drops_downlink(to_phone(), None, DropReason::NoMatch);
}

/// The IPv6 prefix `::a2d:2:0:0/64` is found with the same number as 10.45.0.2.
#[test]
fn an_address_is_not_taken_for_one_of_the_other_version() {
    let alike = Ipv6Addr::from_bits(u128::from(PHONE.to_bits()) << 64);
    let mut upf = Ipv6::new(Addresses::V6(alike)).running;
    upf.forwards_downlink(between(SERVER_6, alike), AT_GNB, 9);
    upf.drops_downlink(to_phone(), None, DropReason::NoMatch);
}

#[test]
fn the_smf_gets_what_a_phone_asks_routers_and_answers() {
    let mut upf = Ipv6::new(Addresses::V6(PREFIX));
    let question = Solicitation {
        source: link_local(2),
    };
    let question = question.encode().unwrap();
    // The SMF does not have to know the flow.
    let in_tunnel_to_smf = in_tunnel(AT_SMF, None, TunnelMessage::Data(&question));
    let expected = (SMF, Message::N4u(TunnelDatagram::new(in_tunnel_to_smf)));
    assert_eq!(upf.running.uplink(&question), [expected]);

    let answer = Advertisement {
        source: link_local(1),
        destination: link_local(2),
        prefix: PREFIX,
    };
    let answer = answer.encode().unwrap();
    let octets = in_tunnel(upf.answers, None, TunnelMessage::Data(&answer));
    let expected = on_n3(AT_GNB, Downlink::new(qfi(9)), &answer);
    assert_eq!(upf.smf_sends(SMF, octets.clone()), [expected]);
    assert_eq!(upf.running.bench.events, []);
    // None of it is traffic of the phone.
    assert_eq!(upf.running.traffic(), Traffic::default());

    // Others cannot send in this tunnel, and the SMF in no other one.
    assert_eq!(upf.smf_sends(OTHER_SMF, octets.clone()), []);
    assert_eq!(upf.running.bench.events, [Event::Ignored]);
    let unknown = in_tunnel(Teid(1), None, TunnelMessage::Data(&answer));
    let marker = in_tunnel(upf.answers, None, TunnelMessage::EndMarker);
    for octets in [unknown, marker, vec![1]] {
        assert_eq!(upf.smf_sends(SMF, octets), []);
        assert_eq!(upf.running.bench.events, [Event::Ignored]);
    }
    let id = Some(upf.running.id);
    let as_phone = between(ADDRESS, SERVER_6);
    let of_phone = in_tunnel(upf.running.tunnel, None, TunnelMessage::Data(&as_phone));
    assert_eq!(upf.smf_sends(SMF, of_phone), []);
    (upf.running).dropped(id, DropReason::NoMatch, as_phone.len());
    assert_eq!(upf.running.n3(octets), []);
    (upf.running).dropped(id, DropReason::NoMatch, answer.len());

    // Other packets of the phone to all routers go nowhere.
    let other = between(link_local(2), Ipv6Addr::new(0xFF02, 0, 0, 0, 0, 0, 0, 2));
    upf.running.drops_uplink(&other, DropReason::NoMatch);
}

/// The answer finds the phone where all other packets do.
#[test]
fn an_answer_of_the_smf_waits_for_a_sleeping_phone() {
    let mut upf = Ipv6::new(Addresses::V6(PREFIX));
    let id = upf.running.id;
    let sleep = with(modification(), |request| {
        request.update_fars = vec![with(update_far(DOWNLINK.into(), None), |far| {
            far.action = Some(ApplyAction::BUFF);
        })];
    });
    let response = upf.running.bench.modify(id, sleep);
    assert_eq!(response.cause, Cause::RequestAccepted);
    let answer = between(link_local(1), link_local(2));
    let octets = in_tunnel(upf.answers, None, TunnelMessage::Data(&answer));
    assert_eq!(upf.smf_sends(SMF, octets), []);
    upf.running.has_kept(answer.len());

    let wake = with(modification(), |request| {
        request.update_fars = vec![with(update_far(DOWNLINK.into(), None), |far| {
            far.action = Some(ApplyAction::FORW);
        })];
    });
    let sent = upf.running.change(wake);
    assert_eq!(sent.len(), 1, "{sent:?}");
    // It is still no traffic of the phone.
    assert_eq!(upf.running.traffic(), Traffic::default());
}

/// The SMF names no flow, so a rule for one flow is not about its packets.
#[test]
fn a_rule_for_a_flow_does_not_fit_what_the_smf_sends() {
    let mut bench = Bench::associated();
    let request = with(session_6(Addresses::V6(PREFIX)), |request| {
        request.pdrs[3].detection.flows = vec![qfi(9)];
    });
    let response = bench.establish(request);
    assert_eq!(response.cause, Cause::RequestAccepted);
    let created = response.created_pdrs;
    let created = created.iter().find(|created| created.id == PdrId(ANSWER));
    let answers = created.unwrap().tunnel.unwrap().teid;
    let answer = between(link_local(1), link_local(2));
    let octets = in_tunnel(answers, None, TunnelMessage::Data(&answer));
    let message = Message::N4u(TunnelDatagram::new(octets));
    assert_eq!(bench.input(Input::Message { from: SMF, message }), []);
    assert!(
        matches!(bench.events[..], [Event::Dropped { reason, .. }] if reason == DropReason::NoMatch),
        "{:?}",
        bench.events
    );
}

#[test]
fn rules_that_cannot_work_are_refused() {
    let refused = |change: &dyn Fn(&mut SessionEstablishmentRequest)| {
        let mut bench = Bench::associated();
        let request = with(session_6(Addresses::V6(PREFIX)), change);
        let response = bench.establish(request);
        assert_ne!(response.cause, Cause::RequestAccepted);
        response.cause
    };
    // The SMF sends packets only in a tunnel, and gets them only in one.
    let without_tunnel = refused(&|request| request.pdrs[3].detection.tunnel = None);
    assert_eq!(without_tunnel, FAILURE);
    let without_header = refused(&|request| {
        let forwarding = request.fars[2].forwarding.as_mut();
        forwarding.unwrap().outer_header = None;
    });
    assert_eq!(without_header, FAILURE);
    // The header of the tunnel has to go, both ways.
    for rule in [2, 3] {
        assert_eq!(
            refused(&|request| request.pdrs[rule].outer_header_removal = None),
            FAILURE
        );
    }
    // Packets from the data network are not for the SMF, and its packets are for the phone.
    let from_network = refused(&|request| request.pdrs[1].far = Some(FarId(ASK.into())));
    assert_eq!(from_network, FAILURE);
    let to_network = refused(&|request| request.pdrs[3].far = Some(FarId(1)));
    assert_eq!(to_network, FAILURE);
    // It does not have other types of session.
    for other in [PdnType::Ethernet, PdnType::NonIp] {
        let cause = refused(&|request| request.pdn_type = Some(other));
        assert_eq!(cause, Cause::ServiceNotSupported);
    }
    // The UPF does not choose addresses of phones.
    let choose = refused(&|request| {
        request.pdrs[1].detection.network = Some(NetworkInstance(b"internet".into()));
        request.pdrs[1].detection.phone = vec![PhoneTraffic {
            direction: Direction::Destination,
            address: PhoneAddress::Choose(Family::V6),
        }];
    });
    assert_eq!(choose, FAILURE);
}
