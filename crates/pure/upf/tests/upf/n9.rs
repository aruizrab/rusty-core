//! The UPF passes packets between a gNB and another UPF (TS 23.501 §4.2.7).

use std::{
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};

use rusty_core_codec::{
    gtpu::{self, Downlink, Message as TunnelMessage, PagingPolicyIndicator, PduSessionContainer},
    pfcp::{
        Addresses, ApplyAction, Cause, CreateFar, DestinationInterface, FarId, Message as Pfcp,
        OuterHeaderCreation, PdrId, Seid, SessionDeletionRequest, SessionEstablishmentRequest,
        SourceInterface, Tunnel, delivery::Datagram,
    },
    traffic::{Departure, TunnelDatagram},
};
use rusty_core_node::{Input, NodeId, Time};
use rusty_core_types::Teid;
use rusty_core_upf::{DropReason, Event, Message, Role, Timer};

use crate::{bench::*, buffering::report, forwarding::*};

/// The UPF at the data network, and one that has nothing to do with the session.
const ANCHOR: NodeId = NodeId::new(5, 1);
const OTHER: NodeId = NodeId::new(5, 2);
const ANCHOR_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 21);
const OTHER_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 22);
/// The tunnel that the anchor chose.
const AT_ANCHOR: u32 = 0x99;

const fn to_anchor() -> OuterHeaderCreation {
    OuterHeaderCreation(Tunnel {
        teid: Teid(AT_ANCHOR),
        addresses: Addresses::V4(ANCHOR_ADDRESS),
    })
}

fn far_to(id: u32, destination: DestinationInterface, header: OuterHeaderCreation) -> CreateFar {
    with(far(id), |far| {
        far.action = ApplyAction::FORW;
        far.forwarding = Some(with(forwarding(destination), |it| {
            it.outer_header = Some(header);
        }));
    })
}

/// A session between the gNB and the anchor, in flow 9.
fn between() -> SessionEstablishmentRequest {
    let rule = |id, source| {
        with(pdr(id, Some(choose(None))), |pdr| {
            pdr.detection.source = source;
            pdr.detection.flows = vec![qfi(9)];
            pdr.far = Some(FarId(id.into()));
        })
    };
    with(establishment(), |request| {
        request.pdrs = vec![
            rule(1, SourceInterface::Access),
            rule(DOWNLINK, SourceInterface::Core),
        ];
        request.fars = vec![
            far_to(1, DestinationInterface::Core, to_anchor()),
            far_to(
                DOWNLINK.into(),
                DestinationInterface::Access,
                to_gnb(AT_GNB),
            ),
        ];
    })
}

fn knows_upfs() -> Bench {
    Bench::associated_with(|config| {
        config.checks_senders = true;
        config.upfs = [(ANCHOR_ADDRESS, ANCHOR), (OTHER_ADDRESS, OTHER)].into();
    })
}

/// A UPF with that session, and its tunnel for packets to the phone.
fn passing() -> (Running, Teid) {
    passing_with(between())
}

fn passing_with(request: SessionEstablishmentRequest) -> (Running, Teid) {
    let mut bench = knows_upfs();
    let response = bench.establish(request);
    assert_eq!(response.cause, Cause::RequestAccepted);
    let tunnel = |rule: usize| response.created_pdrs[rule].tunnel.unwrap().teid;
    let upf = Running {
        id: response.up_seid.unwrap().seid,
        tunnel: tunnel(0),
        bench,
    };
    (upf, tunnel(1))
}

fn n9(octets: Vec<u8>) -> Message {
    Message::N9(TunnelDatagram::new(octets))
}

fn n9_from(upf: &mut Running, from: NodeId, octets: Vec<u8>) -> Vec<(NodeId, Message)> {
    let message = n9(octets);
    upf.bench.input(Input::Message { from, message })
}

fn downlink(flow: u8) -> Downlink {
    Downlink {
        reflective: true,
        paging_policy: Some(PagingPolicyIndicator::new(3).unwrap()),
        ..Downlink::new(qfi(flow))
    }
}

fn data(teid: Teid, container: PduSessionContainer, packet: &[u8]) -> Vec<u8> {
    in_tunnel(teid, Some(container), TunnelMessage::Data(packet))
}

/// What the packets say about their flow goes on with them (TS 23.501 §5.7.1.1).
#[test]
fn packets_go_on_to_the_next_upf_and_to_the_gnb() {
    let (mut upf, for_phone) = passing();
    let there = data(upf.tunnel, uplink_flow(9), &from_phone());
    let on = data(Teid(AT_ANCHOR), uplink_flow(9), &from_phone());
    assert_eq!(upf.n3(there), [(ANCHOR, n9(on))]);
    assert_eq!(upf.bench.events, []);

    let container = PduSessionContainer::Downlink(downlink(9));
    let back = data(for_phone, container, &to_phone());
    let expected = on_n3(AT_GNB, downlink(9), &to_phone());
    assert_eq!(n9_from(&mut upf, ANCHOR, back), [expected]);
    assert_eq!(upf.bench.events, []);
    let traffic = upf.traffic();
    assert_eq!((traffic.uplink, traffic.downlink), (packets(1), packets(1)));

    // Not in another flow, and not without one.
    for flow in [Some(downlink(8)), None] {
        let container = flow.map(PduSessionContainer::Downlink);
        let packet = to_phone();
        let back = in_tunnel(for_phone, container, TunnelMessage::Data(&packet));
        assert_eq!(n9_from(&mut upf, ANCHOR, back), []);
        upf.dropped(Some(upf.id), DropReason::NoMatch, packet.len());
    }
}

/// Each tunnel is for one direction, and for the one that the SMF named at its other end.
#[test]
fn nobody_else_can_use_the_tunnels() {
    let (mut upf, for_phone) = passing();
    let container = PduSessionContainer::Downlink(downlink(9));
    for from in [GNB, OTHER, STRANGER] {
        let packet = data(for_phone, container, &to_phone());
        assert_eq!(n9_from(&mut upf, from, packet), []);
        upf.dropped(Some(upf.id), DropReason::WrongSender, to_phone().len());
        let end = in_tunnel(for_phone, None, TunnelMessage::EndMarker);
        assert_eq!(n9_from(&mut upf, from, end), []);
        assert_eq!(upf.bench.events, [Event::Ignored]);
    }
}

/// TS 23.501 §5.8.2.9.1.
#[test]
fn an_end_marker_goes_on_to_the_gnb() {
    let (mut upf, for_phone) = passing();
    let end = in_tunnel(for_phone, None, TunnelMessage::EndMarker);
    let onward = in_tunnel(Teid(AT_GNB), None, TunnelMessage::EndMarker);
    let expected = Message::N3(TunnelDatagram::new(onward));
    assert_eq!(n9_from(&mut upf, ANCHOR, end), [(GNB, expected)]);

    // One from the gNB says nothing about packets to the phone.
    let end = in_tunnel(upf.tunnel, None, TunnelMessage::EndMarker);
    assert_eq!(upf.n3(end), []);
    assert_eq!(upf.bench.events, [Event::Ignored]);
}

/// TS 29.281 §7.3.1.
#[test]
fn upfs_tell_each_other_about_tunnels_that_do_not_exist() {
    let (mut upf, for_phone) = passing();
    let indication = |teid, address| {
        let packet = gtpu::Packet {
            teid: Teid(0),
            sequence: Some(0),
            container: None,
            message: TunnelMessage::ErrorIndication {
                teid,
                address: IpAddr::V4(address),
            },
        };
        packet.encode().unwrap()
    };
    upf.bench.now = upf.bench.now.after(SILENCE);
    let unknown = Teid(for_phone.0 ^ 1);
    let container = PduSessionContainer::Downlink(downlink(9));
    let packet = data(unknown, container, &to_phone());
    let answer = n9(indication(unknown, N3));
    assert_eq!(n9_from(&mut upf, ANCHOR, packet), [(ANCHOR, answer)]);

    let teid = Teid(AT_ANCHOR);
    let address = ANCHOR_ADDRESS;
    let lost = indication(teid, address);
    assert_eq!(n9_from(&mut upf, OTHER, lost.clone()), []);
    assert_eq!(upf.bench.events, [Event::Ignored]);
    assert_eq!(n9_from(&mut upf, ANCHOR, lost), []);
    let address = IpAddr::V4(address);
    assert_eq!(upf.bench.events, [Event::TunnelLost { teid, address }]);
}

/// While the phone sleeps, the UPF at its gNB keeps the packets.
#[test]
fn packets_from_another_upf_wait_in_their_flow() {
    let (mut upf, for_phone) = passing();
    let change = |action, header| {
        with(modification(), |request| {
            let update = update_far(DOWNLINK.into(), header);
            request.update_fars = vec![with(update, |far| far.action = Some(action))];
        })
    };
    upf.bench.modify(upf.id, change(ApplyAction::BUFF, None));
    let container = PduSessionContainer::Downlink(downlink(9));
    let packet = data(for_phone, container, &to_phone());
    assert_eq!(n9_from(&mut upf, ANCHOR, packet), []);
    upf.has_kept(to_phone().len());

    let there = with(new_forwarding(), |it| it.outer_header = Some(to_gnb(5)));
    let request = change(ApplyAction::FORW, Some(there));
    let octets = upf.bench.encoded(Some(upf.id), request);
    let message = Message::N4(Datagram(octets));
    let sent = upf.bench.input(Input::Message { from: SMF, message });
    let expected = on_n3(5, Downlink::new(qfi(9)), &to_phone());
    assert!(sent.contains(&expected), "{sent:?}");
}

/// The SMF hears for which flow it has to call the phone (TS 29.244 §7.5.8.2).
#[test]
fn the_report_names_the_flow_of_another_upf() {
    let (mut upf, for_phone) = passing();
    let request = with(modification(), |request| {
        let action = ApplyAction::BUFF | ApplyAction::NOCP;
        let update = update_far(DOWNLINK.into(), None);
        request.update_fars = vec![with(update, |far| far.action = Some(action))];
    });
    upf.bench.modify(upf.id, request);
    let container = PduSessionContainer::Downlink(downlink(9));
    let packet = data(for_phone, container, &to_phone());
    let sent = n9_from(&mut upf, ANCHOR, packet);
    let [(SMF, Message::N4(Datagram(octets)))] = &sent[..] else {
        panic!("{sent:?}");
    };
    let message = Pfcp::decode(octets).unwrap().message;
    assert_eq!(message.body, report(DOWNLINK, 9).into());
}

/// A phone can be faster than the SMF, which says only then where it is.
#[test]
fn a_packet_that_comes_early_goes_on_in_its_flow() {
    let mut bench = knows_upfs();
    let waits = with(between(), |request| {
        request.fars[1].action = ApplyAction::BUFF;
        request.fars[1].forwarding = None;
    });
    let response = bench.establish(waits);
    let mut upf = Running {
        id: response.up_seid.unwrap().seid,
        tunnel: response.created_pdrs[0].tunnel.unwrap().teid,
        bench,
    };
    let packet = data(upf.tunnel, uplink_flow(9), &from_phone());
    // When it left the phone goes on with it.
    let datagram = |octets| TunnelDatagram {
        departure: Some(Box::new(noted(GNB))),
        ..TunnelDatagram::new(octets)
    };
    let message = Message::N3(datagram(packet));
    assert_eq!(upf.bench.input(Input::Message { from: GNB, message }), []);
    upf.has_kept(from_phone().len());

    let there = with(new_forwarding(), |it| {
        it.destination = Some(DestinationInterface::Access);
        it.outer_header = Some(to_gnb(AT_GNB));
    });
    let request = with(modification(), |request| {
        let update = update_far(DOWNLINK.into(), Some(there));
        request.update_fars = vec![with(update, |far| far.action = Some(ApplyAction::FORW))];
    });
    let octets = upf.bench.encoded(Some(upf.id), request);
    let message = Message::N4(Datagram(octets));
    let sent = upf.bench.input(Input::Message { from: SMF, message });
    let on = data(Teid(AT_ANCHOR), uplink_flow(9), &from_phone());
    assert!(
        sent.contains(&(ANCHOR, Message::N9(datagram(on)))),
        "{sent:?}"
    );
}

/// What a packet says about the other direction means nothing.
#[test]
fn a_flow_of_the_wrong_direction_does_not_go_on() {
    let any_flow = with(between(), |request| {
        for pdr in &mut request.pdrs {
            pdr.detection.flows.clear();
        }
    });
    let mut upf = Running::on(knows_upfs(), any_flow);
    let container = PduSessionContainer::Downlink(downlink(9));
    let packet = data(upf.tunnel, container, &from_phone());
    let on = in_tunnel(Teid(AT_ANCHOR), None, TunnelMessage::Data(&from_phone()));
    assert_eq!(upf.n3(packet), [(ANCHOR, n9(on))]);
}

/// A rule without a tunnel is for packets from the data network.
#[test]
fn packets_from_another_upf_match_only_rules_with_a_tunnel() {
    let request = with(between(), |request| {
        let mut from_network = session(PHONE).pdrs.remove(1);
        from_network.id = PdrId(9);
        from_network.precedence = 0;
        from_network.far = Some(FarId(9));
        from_network.qers.clear();
        request.pdrs.push(from_network);
        request
            .fars
            .push(with(far(9), |far| far.action = ApplyAction::DROP));
    });
    let (mut upf, for_phone) = passing_with(request);
    let container = PduSessionContainer::Downlink(downlink(9));
    let back = data(for_phone, container, &to_phone());
    let expected = on_n3(AT_GNB, downlink(9), &to_phone());
    assert_eq!(n9_from(&mut upf, ANCHOR, back), [expected]);
}

/// For the anchor, the other UPF is like a gNB.
#[test]
fn the_anchor_sends_to_the_next_upf() {
    let request = with(session(PHONE), |request| {
        let forwarding = request.fars[1].forwarding.as_mut().unwrap();
        forwarding.outer_header = Some(to_anchor());
    });
    let mut upf = Running::on(knows_upfs(), request);
    let container = PduSessionContainer::Downlink(Downlink::new(qfi(9)));
    let expected = data(Teid(AT_ANCHOR), container, &to_phone());
    assert_eq!(upf.downlink(to_phone()), [(ANCHOR, n9(expected))]);
    let packet = data(upf.tunnel, uplink_flow(9), &from_phone());
    let sent = n9_from(&mut upf, ANCHOR, packet);
    assert!(matches!(sent[..], [(INTERNET, Message::N6(_))]), "{sent:?}");
}

fn echo(message: TunnelMessage<'_>, sequence: u16) -> Vec<u8> {
    let packet = gtpu::Packet {
        teid: Teid(0),
        sequence: Some(sequence),
        container: None,
        message,
    };
    packet.encode().unwrap()
}

/// TS 28.552 §5.4.4.1, with echoes at most once a minute (TS 29.281 §7.2.1).
#[test]
fn the_way_to_another_upf_is_measured_while_a_session_uses_it() {
    let question = |sequence| (ANCHOR, n9(echo(TunnelMessage::EchoRequest, sequence)));
    let answer = |sequence| echo(TunnelMessage::EchoResponse, sequence);
    let measured = |role, round_trip| Event::PathMeasured {
        upf: ANCHOR,
        role,
        round_trip,
    };
    let (mut upf, _) = passing();
    let first = asked(&upf);
    let next = first.wrapping_add(1);
    let round_trip = Duration::from_millis(7);
    upf.bench.now = upf.bench.now.after(round_trip);
    // Neither another one nor another number counts, and an answer only once.
    for (from, sequence, expected) in [
        (OTHER, first, Event::Ignored),
        (ANCHOR, next, Event::Ignored),
        (ANCHOR, first, measured(Role::Intermediate, round_trip)),
        (ANCHOR, first, Event::Ignored),
    ] {
        assert_eq!(n9_from(&mut upf, from, answer(sequence)), []);
        assert_eq!(upf.bench.events, [expected]);
    }

    // Neither does it ask before the SMF says that there is another UPF.
    let mut alone = Running::on(knows_upfs(), session(PHONE));
    assert_eq!(alone.bench.questions, []);
    let there = with(new_forwarding(), |it| it.outer_header = Some(to_anchor()));
    let request = with(modification(), |request| {
        request.update_fars = vec![update_far(DOWNLINK.into(), Some(there))];
    });
    alone.bench.modify(alone.id, request);
    asked(&alone);

    // A second session does not ask again. This one ends here.
    let ends_here = with(session(PHONE), |request| {
        let forwarding = request.fars[1].forwarding.as_mut().unwrap();
        forwarding.outer_header = Some(to_anchor());
    });
    let second = upf.bench.establish(ends_here.clone()).up_seid.unwrap().seid;
    assert_eq!(upf.bench.questions, []);
    upf.bench.now = upf.bench.now.after(Duration::from_mins(1));
    let timer = || Input::Timer(Timer::Path(ANCHOR));
    assert_eq!(upf.bench.input(timer()), [question(next)]);
    assert_eq!(upf.bench.timers, [Timer::Path(ANCHOR)]);
    n9_from(&mut upf, ANCHOR, answer(next));
    let both = [Role::Anchor, Role::Intermediate].map(|role| measured(role, Duration::ZERO));
    assert_eq!(upf.bench.events, both);

    for id in [upf.id, second] {
        delete(&mut upf, id);
    }
    assert_eq!(upf.bench.input(timer()), []);
    assert_eq!(upf.bench.timers, []);

    // If a session uses the path again, an old answer does not fit to the new question.
    upf.bench.establish(ends_here);
    let again = asked(&upf);
    for old in [first, next] {
        n9_from(&mut upf, ANCHOR, answer(old));
        assert_eq!(upf.bench.events, [Event::Ignored]);
    }
    n9_from(&mut upf, ANCHOR, answer(again));
    assert_eq!(upf.bench.events, [measured(Role::Anchor, Duration::ZERO)]);
}

/// The number of the only question, which goes to the anchor.
fn asked(upf: &Running) -> u16 {
    let [(ANCHOR, Message::N9(datagram))] = &upf.bench.questions[..] else {
        panic!("{:?}", upf.bench.questions);
    };
    let packet = gtpu::Packet::decode(&datagram.octets).unwrap();
    assert_eq!(packet.message, TunnelMessage::EchoRequest);
    packet.sequence.unwrap()
}

fn delete(upf: &mut Running, id: Seid) {
    upf.bench.ask(SMF, Some(id), SessionDeletionRequest {});
}

fn noted(from: NodeId) -> Departure {
    Departure::new(from, None, Time::from_nanos(7), None)
}

/// A simulation notes when a packet left the phone or the anchor. That holds until it arrives, also after it waited here.
#[test]
fn a_packet_under_way_keeps_its_departure() {
    let (mut upf, for_phone) = passing();
    let departures = |sent: Vec<(NodeId, Message)>| {
        let sent = sent.into_iter().filter_map(|(_, message)| match message {
            Message::N3(datagram) | Message::N9(datagram) => Some(datagram.departure),
            _ => None,
        });
        sent.collect::<Vec<_>>()
    };
    let datagram = |octets, from| TunnelDatagram {
        departure: Some(Box::new(noted(from))),
        ..TunnelDatagram::new(octets)
    };

    let message = Message::N3(datagram(
        data(upf.tunnel, uplink_flow(9), &from_phone()),
        GNB,
    ));
    let sent = upf.bench.input(Input::Message { from: GNB, message });
    assert_eq!(departures(sent), [Some(Box::new(noted(GNB)))]);

    let container = PduSessionContainer::Downlink(Downlink::new(qfi(9)));
    let back = data(for_phone, container, &to_phone());
    let back = || Input::Message {
        from: ANCHOR,
        message: Message::N9(datagram(back.clone(), ANCHOR)),
    };
    let sent = upf.bench.input(back());
    assert_eq!(departures(sent), [Some(Box::new(noted(ANCHOR)))]);
    let change = |action, header| {
        with(modification(), |request| {
            let update = update_far(DOWNLINK.into(), header);
            request.update_fars = vec![with(update, |far| far.action = Some(action))];
        })
    };
    upf.bench.modify(upf.id, change(ApplyAction::BUFF, None));
    assert_eq!(departures(upf.bench.input(back())), []);
    let there = with(new_forwarding(), |it| it.outer_header = Some(to_gnb(5)));
    let request = change(ApplyAction::FORW, Some(there));
    let octets = upf.bench.encoded(Some(upf.id), request);
    let message = Message::N4(Datagram(octets));
    let sent = upf.bench.input(Input::Message { from: SMF, message });
    assert_eq!(departures(sent), [Some(Box::new(noted(ANCHOR)))]);
}
