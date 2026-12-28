//! One gNB sends packets to another through the UPF, because a phone left them behind in a handover
//! (TS 23.502 §4.9.1.3, indirect forwarding).

use std::net::Ipv4Addr;

use rusty_core_codec::{
    gtpu::{Downlink, Message as TunnelMessage, PduSessionContainer, Uplink},
    pfcp::{
        Addresses, ApplyAction, Cause, DestinationInterface, Dscp, FailedRuleId, FarId,
        LocalTunnel, ModificationFlags, OuterHeaderCreation, PdrId, QerId, RemoveFar, RemovePdr,
        SessionModificationRequest, Tunnel,
    },
    traffic::{Amount, TunnelDatagram},
};
use rusty_core_node::{Input, NodeId};
use rusty_core_types::{Qfi, Teid};
use rusty_core_upf::{DropReason, Event, Gnbs, Message, Traffic};

use crate::{bench::*, forwarding::*};

pub(crate) const NEW_GNB: NodeId = NodeId::new(3, 1);
const STRANGER: NodeId = NodeId::new(3, 2);
pub(crate) const NEW_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 11);
/// The tunnels that the new gNB chose, for forwarded packets and for those from the UPF.
const FORWARDED: u32 = 0x88;
pub(crate) const DIRECT: u32 = 0x89;
const RELAY: u16 = 3;

pub(crate) const fn at_new_gnb(teid: u32) -> OuterHeaderCreation {
    OuterHeaderCreation(Tunnel {
        teid: Teid(teid),
        addresses: Addresses::V4(NEW_ADDRESS),
    })
}

/// Wants a tunnel to the new gNB.
fn wants_relay() -> SessionModificationRequest {
    with(modification(), |request| {
        let mut rule = pdr(RELAY, Some(choose(None)));
        rule.far = Some(FarId(RELAY.into()));
        request.create_pdrs = vec![rule];
        let mut far = far(RELAY.into());
        let mut there = forwarding(DestinationInterface::Access);
        there.outer_header = Some(at_new_gnb(FORWARDED));
        far.action = ApplyAction::FORW;
        far.forwarding = Some(there);
        request.create_fars = vec![far];
    })
}

/// A UPF that knows two gNBs and distrusts others, and its tunnel from the old one to the new one.
fn relaying() -> (Running, Teid) {
    let bench = Bench::associated_with(|config| {
        config.checks_senders = true;
        config.gnbs = Gnbs::Listed([(GNB_ADDRESS, GNB), (NEW_ADDRESS, NEW_GNB)].into());
    });
    let mut upf = Running::on(bench, session(PHONE));
    let id = upf.id;
    let response = upf.bench.modify(id, wants_relay());
    assert_eq!(response.cause, Cause::RequestAccepted);
    let tunnel = response.created_pdrs[0].tunnel.unwrap();
    assert_eq!(tunnel.addresses, Addresses::V4(N3));
    assert_ne!(tunnel.teid, upf.tunnel);
    (upf, tunnel.teid)
}

fn flow() -> Downlink {
    Downlink::new(Qfi::new(9).unwrap())
}

fn left_behind(tunnel: Teid) -> Vec<u8> {
    let container = Some(PduSessionContainer::Downlink(flow()));
    in_tunnel(tunnel, container, TunnelMessage::Data(&to_phone()))
}

pub(crate) fn from_phone_in(tunnel: Teid) -> Vec<u8> {
    let container = Some(PduSessionContainer::Uplink(Uplink::new(flow().qfi)));
    let packet = udp((PHONE, 40_000), (SERVER, HTTPS));
    in_tunnel(tunnel, container, TunnelMessage::Data(&packet))
}

/// What the new gNB gets.
fn forwarded(octets: Vec<u8>) -> (NodeId, Message) {
    (NEW_GNB, Message::N3(TunnelDatagram::new(octets)))
}

fn end(tunnel: Teid) -> Vec<u8> {
    in_tunnel(tunnel, None, TunnelMessage::EndMarker)
}

/// The phone is at the new gNB.
pub(crate) fn move_phone(upf: &mut Running) {
    let request = with(modification(), |request| {
        let mut new = new_forwarding();
        new.outer_header = Some(at_new_gnb(DIRECT));
        new.flags = ModificationFlags::SNDEM;
        request.update_fars = vec![update_far(DOWNLINK.into(), Some(new))];
    });
    assert_eq!(upf.change(request).len(), 1);
}

/// Packets keep their flow, and count only once.
#[test]
fn packets_and_their_end_go_from_the_old_gnb_to_the_new_one() {
    let (mut upf, tunnel) = relaying();
    upf.forwards_downlink(to_phone(), AT_GNB, 9);
    let before = upf.traffic();
    for is_moved in [false, true] {
        if is_moved {
            // The old gNB still sends what it has.
            move_phone(&mut upf);
        }
        let sent = upf.n3(left_behind(tunnel));
        assert_eq!(sent, [forwarded(left_behind(Teid(FORWARDED)))]);
        assert_eq!(upf.bench.events, []);
    }
    let sent = upf.n3(end(tunnel));
    assert_eq!(sent, [forwarded(end(Teid(FORWARDED)))]);
    assert_eq!(upf.traffic(), before);

    let amount = Amount {
        packets: 5,
        octets: 500,
    };
    let stands_for = Some(amount.into());
    let datagram = |octets| {
        let mut datagram = TunnelDatagram::new(octets);
        datagram.stands_for = stands_for;
        Message::N3(datagram)
    };
    let sent = upf.bench.input(Input::Message {
        from: GNB,
        message: datagram(left_behind(tunnel)),
    });
    let there = datagram(left_behind(Teid(FORWARDED)));
    assert_eq!(sent, [(NEW_GNB, there)]);
}

#[test]
fn a_stranger_cannot_send_to_the_phone() {
    let (mut upf, tunnel) = relaying();
    assert_eq!(upf.n3_from(STRANGER, left_behind(tunnel)), []);
    upf.dropped(Some(upf.id), DropReason::WrongSender, to_phone().len());
    assert_eq!(upf.n3_from(STRANGER, end(tunnel)), []);
    assert_eq!(upf.bench.events, [Event::Ignored]);

    // Once the phone has left, its old gNB can only use this tunnel.
    move_phone(&mut upf);
    let packet = from_phone_in(upf.tunnel);
    assert_eq!(upf.n3(packet), []);
    upf.has_kept(32);
    upf.gives_up(1);
}

/// The new gNB sends what comes from the phone as soon as that is there, before the SMF knows.
#[test]
fn the_new_gnb_can_send_before_the_phone_has_moved() {
    let (mut upf, _) = relaying();
    let packet = from_phone_in(upf.tunnel);
    assert_eq!(upf.n3_from(NEW_GNB, packet).len(), 1);
}

#[test]
fn the_smf_can_end_the_tunnel() {
    let (mut upf, tunnel) = relaying();
    let request = with(modification(), |request| {
        request.remove_pdrs = vec![RemovePdr { id: PdrId(RELAY) }];
        request.remove_fars = vec![RemoveFar {
            id: FarId(RELAY.into()),
        }];
    });
    assert_eq!(upf.change(request), []);
    assert_eq!(upf.n3(end(tunnel)), []);
    assert_eq!(upf.bench.events, [Event::Ignored]);
    assert_eq!(upf.n3(left_behind(tunnel)), []);
    upf.dropped(None, DropReason::UnknownTunnel, 32);
}

/// The phone did not go to the second gNB, but to a third one. The second one never had it.
#[test]
fn only_gnbs_that_had_the_phone_can_use_the_tunnel() {
    const THIRD_GNB: NodeId = NodeId::new(3, 3);
    let third = Ipv4Addr::new(192, 0, 2, 12);
    let gnbs = [
        (GNB_ADDRESS, GNB),
        (NEW_ADDRESS, NEW_GNB),
        (third, THIRD_GNB),
    ];
    let bench = Bench::associated_with(|config| {
        config.checks_senders = true;
        config.gnbs = Gnbs::Listed(gnbs.into());
    });
    let mut upf = Running::on(bench, session(PHONE));
    let id = upf.id;
    upf.bench.modify(id, wants_relay());
    let next = |teid| {
        with(wants_relay(), |request| {
            request.remove_pdrs = vec![RemovePdr { id: PdrId(RELAY) }];
            request.remove_fars = vec![RemoveFar {
                id: FarId(RELAY.into()),
            }];
            let far = request.create_fars[0].forwarding.as_mut().unwrap();
            far.outer_header = Some(OuterHeaderCreation(Tunnel {
                teid: Teid(teid),
                addresses: Addresses::V4(third),
            }));
        })
    };
    let response = upf.bench.modify(id, next(FORWARDED));
    let tunnel = response.created_pdrs[0].tunnel.unwrap().teid;
    assert_eq!(upf.n3_from(NEW_GNB, left_behind(tunnel)), []);
    upf.dropped(Some(id), DropReason::WrongSender, 32);
    assert_eq!(upf.n3(left_behind(tunnel)).len(), 1);

    // What the UPF knows of a tunnel goes with it.
    let size = |upf: &Running| {
        let (_, session) = upf.bench.upf.sessions().next().unwrap();
        serde_json::to_string(session).unwrap().len()
    };
    let before = size(&upf);
    for _ in 0..50 {
        upf.bench.modify(id, next(FORWARDED));
    }
    assert!(size(&upf) < before + 200, "{} {before}", size(&upf));
}

#[test]
fn a_gnb_without_a_way_there_loses_the_packet() {
    let mut upf = Running::with(|_| {});
    let id = upf.id;
    let response = upf.bench.modify(id, wants_relay());
    let tunnel = response.created_pdrs[0].tunnel.unwrap().teid;
    assert_eq!(upf.n3(left_behind(tunnel)), []);
    upf.dropped(Some(id), DropReason::NoRoute, 32);
    let dropped = Amount {
        packets: 1,
        octets: 32,
    };
    let expected = Traffic {
        dropped,
        ..Traffic::default()
    };
    assert_eq!(upf.traffic(), expected);
}

/// Other rules decided about these packets already.
#[test]
fn a_relay_has_no_further_rules() {
    let mut upf = Running::with(|_| {});
    let (id, uplink) = (upf.id, upf.tunnel);
    let changes: [fn(&mut SessionModificationRequest, Teid); 7] = [
        |request, _| request.create_pdrs[0].qers = vec![QerId(1)],
        |request, _| request.create_pdrs[0].detection.flows = vec![flow().qfi],
        |request, _| {
            request.create_pdrs[0].detection.filters =
                vec![filter("permit out ip from any to any")];
        },
        |request, _| request.create_pdrs[0].outer_header_removal = None,
        |request, _| {
            let forwarding = request.create_fars[0].forwarding.as_mut().unwrap();
            forwarding.transport_level_marking = Some(Dscp(46));
        },
        |request, _| request.create_pdrs[0].detection.tunnel = None,
        // The phone sends there.
        |request, uplink| {
            let own = LocalTunnel::Given(Tunnel {
                teid: uplink,
                addresses: Addresses::V4(N3),
            });
            request.create_pdrs[0].detection.tunnel = Some(own);
        },
    ];
    for change in changes {
        let request = with(wants_relay(), |request| change(request, uplink));
        let response = upf.bench.modify(id, request);
        assert_eq!(response.cause, FAILURE);
        let rule = Some(FailedRuleId::Pdr(PdrId(RELAY)));
        let shared = Some(FailedRuleId::Pdr(PdrId(1)));
        assert!([rule, shared].contains(&response.failed_rule));
    }
}
