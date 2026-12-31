//! Packets that reach the old gNB of a phone go on to the new one (TS 38.300 §9.2.3.2.3).

#![expect(clippy::unwrap_used, reason = "a failed test may panic")]

mod common;

use common::{
    AMF, Bench, Did, OTHER_GNB, PHONE, THIRD_GNB, UPF, config, handover_request, release, session,
    xn::{
        BETTER, FROM_GNB, accept, after, arrive, arrived, connected, done_there, is_switched,
        ready, sent_away, switched, unexpected, with_session, xn,
    },
};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{self, NasPdu, Tunnel, TunnelAddress},
    pfcp::Dscp,
    traffic::{Amount, Example, IpPacket, TunnelDatagram},
    xnap::{self, Forwarding, HandoverRequestAcknowledge},
};
use rusty_core_gnb::{Downlink, DropReason, Event, Message, Uplink};
use rusty_core_node::NodeId;
use rusty_core_types::{Qfi, Teid};

/// The tunnel from the UPF, the first of this gNB.
const FROM_UPF: Teid = Teid(1);
/// The tunnel in the other gNB.
const THERE: Teid = Teid(77);
const LOST: Did = Did::Reported(Event::PacketDropped(DropReason::BetweenGnbs));
const UNKNOWN: Did = Did::Reported(Event::PacketDropped(DropReason::UnknownTunnel));

fn flow(number: u8) -> Qfi {
    Qfi::new(number).unwrap()
}

/// A packet of one octet to the phone.
fn packet(teid: Teid, number: u8) -> TunnelDatagram {
    packet_in(flow(1), teid, number)
}

fn packet_in(flow: Qfi, teid: Teid, number: u8) -> TunnelDatagram {
    let packet = Packet {
        teid,
        sequence: None,
        container: Some(PduSessionContainer::Downlink(gtpu::Downlink::new(flow))),
        message: gtpu::Message::Data(&[number]),
    };
    TunnelDatagram::new(packet.encode().unwrap())
}

fn end(teid: Teid) -> TunnelDatagram {
    let marker = Packet {
        teid,
        sequence: None,
        container: None,
        message: gtpu::Message::EndMarker,
    };
    TunnelDatagram::new(marker.encode().unwrap())
}

/// What the end of a tunnel that does not exist answers (TS 29.281 §7.3.1).
fn no_such_tunnel(teid: Teid) -> TunnelDatagram {
    let address = config().n3_address.into();
    about_tunnels(gtpu::Message::ErrorIndication { teid, address })
}

fn about_tunnels(message: gtpu::Message<'_>) -> TunnelDatagram {
    let packet = Packet {
        teid: Teid(0),
        sequence: Some(0),
        container: None,
        message,
    };
    TunnelDatagram::new(packet.encode().unwrap())
}

const fn ended(teid: Teid) -> Did {
    Did::Reported(Event::TunnelEnded(teid))
}

const fn not_ended(teid: Teid) -> Did {
    Did::Reported(Event::TunnelNotEnded(teid))
}

fn to_phone(number: u8) -> Did {
    let packet = IpPacket {
        octets: vec![number],
        stands_for: None,
    };
    let session = session(5);
    Did::ToPhone(
        PHONE,
        Downlink::Data {
            session,
            flow: flow(1),
            packet,
        },
    )
}

const fn packets(number: u64) -> Amount {
    Amount {
        packets: number,
        octets: number,
    }
}

impl Bench {
    fn upf(&mut self, datagram: TunnelDatagram) -> Vec<Did> {
        self.send(UPF, Message::N3(datagram))
    }

    fn gnb_sends(&mut self, from: NodeId, datagram: TunnelDatagram) -> Vec<Did> {
        self.send(from, Message::XnU(datagram))
    }

    fn lost(&self) -> Vec<(NodeId, Amount)> {
        self.gnb().lost_between_gnbs().collect()
    }
}

/// The other gNB wants the packets of these flows in a tunnel.
fn wants(flows: Vec<Qfi>, teid: Option<Teid>) -> HandoverRequestAcknowledge {
    let mut answer = ready(1);
    answer.admitted.as_mut().unwrap()[0].forwarding = Some(Forwarding {
        flows,
        downlink: teid.map(|teid| Tunnel {
            address: TunnelAddress::V4([192, 0, 2, 2].into()),
            teid,
        }),
    });
    answer
}

/// The phone was told to go to a gNB that wants its packets.
fn followed() -> Bench {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    let done = xn(&mut bench, OTHER_GNB, wants(vec![flow(1)], Some(THERE)));
    assert_eq!(done.len(), 2);
    bench.save_and_load();
    bench
}

#[test]
fn packets_follow_the_phone_until_the_upf_says_that_there_are_no_more() {
    let mut bench = followed();
    let mut first = packet(FROM_UPF, 1);
    first.marking = Some(Dscp(46));
    first.stands_for = Some(packets(10).into());
    let expected = TunnelDatagram {
        octets: packet(THERE, 1).octets,
        ..first.clone()
    };
    assert_eq!(bench.upf(first), [Did::Forwarded(OTHER_GNB, expected)]);
    assert_eq!(bench.lost(), []);

    // The session does not have this flow any more.
    let did = bench.upf(packet_in(flow(2), FROM_UPF, 2));
    assert_eq!(did, [Did::Forwarded(OTHER_GNB, packet(THERE, 2))]);
    assert_eq!(bench.lost(), []);

    assert_eq!(
        bench.upf(end(FROM_UPF)),
        [ended(FROM_UPF), Did::Forwarded(OTHER_GNB, end(THERE)),]
    );
    assert_eq!(bench.upf(packet(FROM_UPF, 3)), [LOST]);
    assert_eq!(bench.lost(), [(PHONE, packets(1))]);
}

/// The session has this flow, so its packets do not go on in another one.
#[test]
fn a_flow_that_the_other_gnb_does_not_want_is_lost() {
    let mut bench = with_session();
    bench.phone(PHONE, BETTER);
    xn(&mut bench, OTHER_GNB, wants(vec![flow(2)], Some(THERE)));
    assert_eq!(bench.upf(packet(FROM_UPF, 1)), [LOST]);
}

/// The radio gives back what it had not sent when the phone left.
fn not_sent(of: Qfi, number: u8) -> Message {
    Message::NotSent(Downlink::Data {
        session: session(5),
        flow: of,
        packet: IpPacket {
            octets: vec![number],
            stands_for: Some(packets(10).into()),
        },
    })
}

#[test]
fn what_was_not_sent_follows_the_phone() {
    let mut bench = followed();
    let expected = TunnelDatagram {
        stands_for: Some(packets(10).into()),
        ..packet(THERE, 1)
    };
    assert_eq!(
        bench.send(PHONE, not_sent(flow(1), 1)),
        [Did::Forwarded(OTHER_GNB, expected)]
    );
    // The session does not have this flow any more.
    let expected = TunnelDatagram {
        stands_for: Some(packets(10).into()),
        ..packet(THERE, 2)
    };
    assert_eq!(
        bench.send(PHONE, not_sent(flow(2), 2)),
        [Did::Forwarded(OTHER_GNB, expected)]
    );
    assert_eq!(bench.lost(), []);
    let nas = NasPdu(vec![3]);
    let Did::ToAmf(ngap::Message::NasNonDeliveryIndication(told)) = bench
        .send(PHONE, Message::NotSent(Downlink::Nas(nas.clone())))
        .remove(0)
    else {
        panic!("the AMF is not told");
    };
    let cause = ngap::CauseRadioNetwork::XnHandoverTriggered;
    assert_eq!(
        (told.nas, told.cause),
        (Some(nas), Some(ngap::Cause::RadioNetwork(cause)))
    );
    // For the rest it is too late.
    let page = Message::NotSent(Downlink::Arrived);
    assert_eq!(bench.send(PHONE, page), []);
}

#[test]
fn what_was_not_sent_is_lost_without_another_gnb() {
    let mut away = sent_away();
    assert_eq!(away.send(PHONE, not_sent(flow(1), 1)), [LOST]);
    assert_eq!(away.lost(), [(PHONE, packets(10))]);
    let lost = Did::Reported(Event::PacketDropped(DropReason::NotSent));
    let mut here = with_session();
    assert_eq!(here.send(PHONE, not_sent(flow(1), 1)), [lost]);
    assert_eq!(here.lost(), []);
}

/// TS 38.423 §8.2.7.2: also after the old gNB may forget the phone.
#[test]
fn packets_still_follow_a_phone_that_has_arrived() {
    let mut bench = followed();
    assert_eq!(xn(&mut bench, OTHER_GNB, done_there(1)).len(), 1);
    assert_eq!(bench.gnb().known_phones(), 0);
    bench.save_and_load();
    let forwarded = |datagram| Did::Forwarded(OTHER_GNB, datagram);
    assert_eq!(
        bench.upf(packet(FROM_UPF, 1)),
        [forwarded(packet(THERE, 1))]
    );
    assert_eq!(
        bench.upf(packet_in(flow(2), FROM_UPF, 2)),
        [forwarded(packet(THERE, 2))]
    );
    assert_eq!(bench.lost(), []);
    assert_eq!(
        bench.upf(end(FROM_UPF)),
        [ended(FROM_UPF), forwarded(end(THERE))]
    );
    assert_eq!(bench.upf(end(FROM_UPF)), []);
    let done = bench.upf(packet(FROM_UPF, 3));
    assert_eq!(done, [UNKNOWN, Did::ToUpf(no_such_tunnel(FROM_UPF))]);
    // No timer is left.
    assert_eq!(bench.run_until(after(60)), []);
}

#[test]
fn a_gnb_does_not_forward_for_ever() {
    let mut bench = followed();
    xn(&mut bench, OTHER_GNB, done_there(1));
    assert_eq!(bench.run_until(after(4)), []);
    assert_eq!(bench.run_until(after(5)), [not_ended(FROM_UPF)]);
    assert_eq!(bench.upf(packet(FROM_UPF, 1))[0], UNKNOWN);
}

#[test]
fn a_gnb_that_does_not_want_packets_gets_none() {
    for answer in [ready(1), wants(vec![flow(1)], None)] {
        let mut bench = with_session();
        bench.phone(PHONE, BETTER);
        xn(&mut bench, OTHER_GNB, answer);
        assert_eq!(bench.upf(packet(FROM_UPF, 1)), [LOST]);
        assert_eq!(bench.upf(end(FROM_UPF)), [ended(FROM_UPF)]);
    }
    assert_eq!(sent_away().upf(packet(FROM_UPF, 1)), [LOST]);
}

/// TS 29.281 §7.3.1.
#[test]
fn a_gnb_that_has_forgotten_the_tunnel_gets_no_more() {
    let mut bench = followed();
    xn(&mut bench, OTHER_GNB, done_there(1));
    // Neither another one nor another tunnel counts.
    assert_eq!(bench.gnb_sends(THIRD_GNB, no_such_tunnel(THERE)), []);
    assert_eq!(bench.gnb_sends(OTHER_GNB, no_such_tunnel(Teid(78))), []);
    assert_eq!(bench.upf(packet(FROM_UPF, 1)).len(), 1);
    assert_eq!(
        bench.gnb_sends(OTHER_GNB, no_such_tunnel(THERE)),
        [Did::Reported(Event::TunnelLost(THERE))]
    );
    assert_eq!(bench.upf(packet(FROM_UPF, 1))[0], UNKNOWN);
    assert_eq!(bench.run_until(after(60)), []);
}

/// It is not at the other gNB, or its session is gone.
#[test]
fn nothing_follows_a_phone_that_did_not_get_there() {
    let mut late = followed();
    late.run_until(after(10));
    let mut closed = followed();
    let command = ngap::PduSessionResourceReleaseCommand {
        nas: None,
        ..release(&[5])
    };
    closed.amf(command);
    for mut bench in [late, closed] {
        assert_eq!(bench.upf(packet(FROM_UPF, 1))[0], UNKNOWN);
    }
}

/// The phone gets first what the old gNB sends, also if it was sent before the phone was here.
#[test]
fn packets_from_the_old_gnb_come_first() {
    let mut bench = connected();
    let identity = accept(&mut bench);
    assert_eq!(bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 1)), []);
    assert_eq!(bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 2)), []);
    bench.save_and_load();
    let done = bench.phone(PHONE, arrive(identity));
    assert_eq!(done[0], Did::ToPhone(PHONE, Downlink::Arrived));
    assert_eq!(done[done.len() - 2..], [to_phone(1), to_phone(2)]);

    assert_eq!(bench.upf(packet(FROM_UPF, 5)), []);
    assert_eq!(bench.upf(packet(FROM_UPF, 6)), []);
    assert_eq!(
        bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 3)),
        [to_phone(3)]
    );
    assert_eq!(bench.amf(switched()), is_switched());
    assert_eq!(bench.upf(packet(FROM_UPF, 7)), []);
    bench.save_and_load();
    assert_eq!(
        bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 4)),
        [to_phone(4)]
    );
    assert_eq!(
        bench.gnb_sends(OTHER_GNB, end(FROM_GNB)),
        [ended(FROM_GNB), to_phone(5), to_phone(6), to_phone(7)]
    );
    assert_eq!(bench.upf(packet(FROM_UPF, 8)), [to_phone(8)]);
    assert_eq!(bench.lost(), []);

    // The tunnel between the gNBs is gone.
    let refused = Did::Forwarded(OTHER_GNB, no_such_tunnel(FROM_GNB));
    let done = bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 9));
    assert_eq!(done, [UNKNOWN, refused]);
    assert_eq!(bench.gnb_sends(OTHER_GNB, end(FROM_GNB)), []);
    assert_eq!(bench.run_until(after(60)), []);
}

/// Its packets came one after the other, and go on together.
#[test]
fn a_burst_that_waited_goes_on_at_once() {
    let mut bench = connected();
    let identity = accept(&mut bench);
    let mut many = packet(FROM_GNB, 1);
    many.stands_for = Some(Example {
        over_ns: 1000,
        ..packets(10).into()
    });
    assert_eq!(bench.gnb_sends(OTHER_GNB, many), []);
    let done = bench.phone(PHONE, arrive(identity));
    let Some(Did::ToPhone(PHONE, Downlink::Data { packet, .. })) = done.last() else {
        panic!("{done:?}");
    };
    assert_eq!(packet.stands_for, Some(packets(10).into()));
}

#[test]
fn an_end_that_comes_before_the_phone_waits_too() {
    let mut bench = connected();
    let identity = accept(&mut bench);
    for datagram in [packet(FROM_GNB, 1), end(FROM_GNB)] {
        assert_eq!(bench.gnb_sends(OTHER_GNB, datagram), []);
    }
    let done = bench.phone(PHONE, arrive(identity));
    assert_eq!(done[done.len() - 2..], [to_phone(1), ended(FROM_GNB)]);
    assert_eq!(bench.upf(packet(FROM_UPF, 2)), [to_phone(2)]);
}

/// The end marker is lost, or the UPF sends none.
#[test]
fn a_phone_does_not_wait_long_for_its_packets() {
    let mut bench = arrived();
    // The gNB does not wait for it before the AMF has answered.
    assert_eq!(bench.run_until(after(2)), []);
    assert_eq!(bench.amf(switched()), is_switched());
    assert_eq!(bench.upf(packet(FROM_UPF, 1)), []);
    let done = bench.run_until(after(3));
    assert_eq!(done, [not_ended(FROM_GNB), to_phone(1)]);
    assert_eq!(bench.upf(packet(FROM_UPF, 2)), [to_phone(2)]);
    // What is late still gets through, but not for ever.
    assert_eq!(
        bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 3)),
        [to_phone(3)]
    );
    bench.save_and_load();
    let mut without =
        Bench(serde_json::from_str(&serde_json::to_string(&bench.0).unwrap()).unwrap());
    assert_eq!(bench.gnb_sends(OTHER_GNB, end(FROM_GNB)), [ended(FROM_GNB)]);
    assert_eq!(bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 3))[0], UNKNOWN);
    assert_eq!(without.run_until(after(7)), []);
    assert_eq!(
        without.gnb_sends(OTHER_GNB, packet(FROM_GNB, 3)),
        [to_phone(3)]
    );
    assert_eq!(without.run_until(after(60)), []);
    assert_eq!(
        without.gnb_sends(OTHER_GNB, packet(FROM_GNB, 3))[0],
        UNKNOWN
    );
}

#[test]
fn packets_for_a_phone_that_does_not_come_are_lost() {
    let mut bench = connected();
    accept(&mut bench);
    let mut many = packet(FROM_GNB, 1);
    many.stands_for = Some(packets(10).into());
    bench.gnb_sends(OTHER_GNB, many);
    bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 2));
    bench.gnb_sends(OTHER_GNB, end(FROM_GNB));
    let done = bench.run_until(after(15));
    assert_eq!(done.iter().filter(|did| **did == LOST).count(), 2);
    assert_eq!(bench.gnb().lost_before_arrival(), packets(11));
    assert_eq!(bench.lost(), []);
    assert_eq!(bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 3))[0], UNKNOWN);
}

#[test]
fn packets_that_wait_are_lost_with_the_session() {
    let mut bench = arrived();
    assert_eq!(bench.amf(switched()), is_switched());
    bench.upf(packet(FROM_UPF, 1));
    let done = bench.phone(PHONE, Uplink::Release);
    assert!(done.contains(&LOST), "{done:?}");
    assert_eq!(bench.lost(), [(PHONE, packets(1))]);
    // The gNB does not wait for the end marker any more.
    assert!(!bench.run_until(after(4)).contains(&not_ended(FROM_GNB)));
    assert_eq!(bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 3))[0], UNKNOWN);
}

#[test]
fn only_so_many_packets_wait() {
    let mut bench = connected();
    let identity = accept(&mut bench);
    for _ in 0..1024 {
        assert_eq!(bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 1)), []);
    }
    assert_eq!(bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 1)), [LOST]);
    assert_eq!(bench.gnb().lost_before_arrival(), packets(1));
    let done = bench.phone(PHONE, arrive(identity));
    assert_eq!(done.iter().filter(|did| **did == to_phone(1)).count(), 1024);
    // Now it is known whose packet was lost.
    assert_eq!(bench.lost(), [(PHONE, packets(1))]);
    assert_eq!(bench.gnb().lost_before_arrival(), packets(0));
}

/// The UPF is not to send anything here before the phone is there, but that is no reason to keep
/// it all.
#[test]
fn only_so_many_packets_of_the_upf_wait_for_the_phone() {
    let mut bench = connected();
    accept(&mut bench);
    for _ in 0..1024 {
        assert_eq!(bench.upf(packet(FROM_UPF, 1)), []);
    }
    assert_eq!(bench.upf(packet(FROM_UPF, 1)), [LOST]);
    assert_eq!(bench.gnb().lost_before_arrival(), packets(1));
}

/// The end marker may be lost, and the phone is there.
#[test]
fn packets_get_out_of_order_rather_than_lost() {
    let mut bench = arrived();
    assert_eq!(bench.amf(switched()), is_switched());
    for _ in 0..1024 {
        assert_eq!(bench.upf(packet(FROM_UPF, 2)), []);
    }
    let mut all: Vec<_> = (0..1024).map(|_| to_phone(2)).collect();
    all.push(to_phone(3));
    assert_eq!(bench.upf(packet(FROM_UPF, 3)), all);
    // Both ways are open from now on.
    assert_eq!(bench.upf(packet(FROM_UPF, 4)), [to_phone(4)]);
    assert_eq!(
        bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 1)),
        [to_phone(1)]
    );
    assert_eq!(bench.lost(), []);
    let mut without =
        Bench(serde_json::from_str(&serde_json::to_string(&bench.0).unwrap()).unwrap());
    assert_eq!(bench.gnb_sends(OTHER_GNB, end(FROM_GNB)), [ended(FROM_GNB)]);
    assert_eq!(bench.run_until(after(60)), []);
    assert_eq!(without.run_until(after(60)), [not_ended(FROM_GNB)]);
    assert_eq!(without.upf(packet(FROM_UPF, 5)), [to_phone(5)]);
}

/// The phone goes on to a third gNB before the first one has sent everything.
#[test]
fn packets_follow_a_phone_that_goes_on_at_once() {
    let mut bench = arrived();
    assert_eq!(bench.amf(switched()), is_switched());
    assert_eq!(bench.phone(PHONE, Uplink::HearsBetter(THIRD_GNB)).len(), 2);
    let done = xn(&mut bench, THIRD_GNB, wants(vec![flow(1)], Some(THERE)));
    assert_eq!(done.len(), 2);
    let forwarded = |datagram| Did::Forwarded(THIRD_GNB, datagram);
    let first = bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 1));
    assert_eq!(first, [forwarded(packet(THERE, 1))]);
    assert_eq!(bench.upf(packet(FROM_UPF, 2)), []);
    assert_eq!(bench.upf(end(FROM_UPF)), []);
    bench.save_and_load();

    let mut quick = Bench(serde_json::from_str(&serde_json::to_string(&bench.0).unwrap()).unwrap());
    let rest = [
        forwarded(packet(THERE, 2)),
        ended(FROM_UPF),
        forwarded(end(THERE)),
    ];
    let done = bench.gnb_sends(OTHER_GNB, end(FROM_GNB));
    assert_eq!(done[0], ended(FROM_GNB));
    assert_eq!(done[1..], rest);

    // The third one is ready before the end marker of the first one comes. That still counts.
    assert_eq!(xn(&mut quick, THIRD_GNB, done_there(1)).len(), 1);
    let late = quick.gnb_sends(OTHER_GNB, packet(FROM_GNB, 1));
    assert_eq!(late, [forwarded(packet(THERE, 1))]);
    let mut lost = Bench(serde_json::from_str(&serde_json::to_string(&quick.0).unwrap()).unwrap());
    let done = quick.gnb_sends(OTHER_GNB, end(FROM_GNB));
    assert_eq!(done[0], ended(FROM_GNB));
    assert_eq!(done[1..], rest);
    assert_eq!(quick.run_until(after(60)), []);
    // It gets lost.
    let [data, end_of_upf, end_there] = rest;
    let expected = [not_ended(FROM_GNB), data, end_of_upf, end_there];
    assert_eq!(lost.run_until(after(60)), expected);
}

/// The third one wants none of its packets.
#[test]
fn a_phone_that_goes_on_gets_what_waits_first() {
    let mut bench = arrived();
    assert_eq!(bench.amf(switched()), is_switched());
    assert_eq!(bench.upf(packet(FROM_UPF, 1)), []);
    bench.phone(PHONE, Uplink::HearsBetter(THIRD_GNB));
    let done = xn(&mut bench, THIRD_GNB, ready(1));
    assert_eq!(done[0], to_phone(1));
    assert_eq!(bench.lost(), []);
}

#[test]
fn a_gnb_only_takes_what_the_other_one_offers() {
    let offers = [vec![], vec![flow(2)]];
    for offer in offers {
        let mut bench = connected();
        let mut request = handover_request();
        request.context.sessions[0].forwarding = offer;
        let done = xn(&mut bench, OTHER_GNB, request);
        let [
            Did::ToGnb(_, xnap::Message::HandoverRequestAcknowledge(answer)),
            _,
        ] = &done[..]
        else {
            panic!("{done:?}");
        };
        assert_eq!(answer.admitted.as_ref().unwrap()[0].forwarding, None);
        let command = &answer.container.as_ref().unwrap().0;
        let command = rusty_core_codec::rrc::HandoverCommand::decode(command).unwrap();
        bench.phone(PHONE, arrive(command.identity));
        assert_eq!(bench.upf(packet(FROM_UPF, 1)), [to_phone(1)]);
        assert_eq!(bench.gnb_sends(OTHER_GNB, packet(FROM_GNB, 1))[0], UNKNOWN);
    }
}

/// Each side has its own tunnels.
#[test]
fn a_tunnel_only_works_from_where_it_was_made_for() {
    let mut bench = arrived();
    let done = bench.gnb_sends(OTHER_GNB, packet(FROM_UPF, 1));
    assert_eq!(done[0], UNKNOWN);
    assert_eq!(bench.upf(packet(FROM_GNB, 1))[0], UNKNOWN);
    for from in [AMF, UPF, PHONE] {
        assert_eq!(
            bench.gnb_sends(from, packet(FROM_GNB, 1)),
            [unexpected(from)]
        );
    }
}

#[test]
fn a_gnb_answers_another_one_where_it_asked() {
    let mut bench = connected();
    let done = bench.gnb_sends(OTHER_GNB, about_tunnels(gtpu::Message::EchoRequest));
    let answer = about_tunnels(gtpu::Message::EchoResponse);
    assert_eq!(done, [Did::Forwarded(OTHER_GNB, answer)]);
}
