//! The UPF drops what is above the maximum rates of its rules (TS 29.244 §5.4.4).

use std::time::Duration;

use rusty_core_codec::{
    gtpu::{Downlink, Message as TunnelMessage},
    pfcp::{
        ApplyAction, BitRates, Cause, CreateQer, GateStatus, PdrId, QerId, RemoveQer,
        SessionEstablishmentRequest, UpdateQer, delivery::Datagram,
    },
    rate::Way,
    traffic::{Amount, Example, IpPacket, TunnelDatagram},
};
use rusty_core_node::{Input, NodeId};
use rusty_core_upf::{Event, Message, Traffic};

use crate::{bench::*, forwarding::*};

/// In kbit/s. Two seconds have room for 15 packets of 32 octets from the phone, and for 23 to it.
const RATES: BitRates = BitRates {
    uplink: 2,
    downlink: 3,
};

fn limited(id: u32, rates: BitRates) -> CreateQer {
    with(qer(id, 9), |qer| qer.maximum = Some(rates))
}

/// The two rules of the session share one limit in each direction.
fn running(rates: BitRates) -> Running {
    running_with(|request| request.qers = vec![limited(1, rates)])
}

fn running_with(change: impl FnOnce(&mut SessionEstablishmentRequest)) -> Running {
    let bench = Bench::associated_with(|config| config.enforces_rates = true);
    Running::on(bench, with(session(PHONE), change))
}

fn wait(upf: &mut Running, millis: u64) {
    upf.bench.now = upf.bench.now.after(Duration::from_millis(millis));
}

/// A message for so many packets of 32 octets.
fn many(number: u64) -> Example {
    Example {
        before: 3,
        over_ns: 5,
        ..packets(number).into()
    }
}

fn sends_uplink(upf: &mut Running, stands_for: Example) -> Vec<(NodeId, Message)> {
    let data = from_phone();
    let octets = in_tunnel(upf.tunnel, Some(uplink_flow(9)), TunnelMessage::Data(&data));
    let message = Message::N3(TunnelDatagram {
        stands_for: Some(stands_for),
        ..TunnelDatagram::new(octets)
    });
    let from = GNB;
    upf.bench.input(Input::Message { from, message })
}

fn sends_downlink(upf: &mut Running, stands_for: Example) -> Vec<(NodeId, Message)> {
    let octets = to_phone();
    let stands_for = Some(stands_for);
    let message = Message::N6(IpPacket {
        octets,
        stands_for,
        departure: None,
    });
    let from = INTERNET;
    upf.bench.input(Input::Message { from, message })
}

fn above(upf: &Running, way: Way, amount: Amount) -> Event {
    Event::AboveRate {
        session: upf.id,
        phone: Some(PHONE),
        way,
        flow: None,
        amount,
    }
}

/// Nothing of this packet goes on.
#[track_caller]
fn refuses(upf: &mut Running, way: Way, packet: Vec<u8>) {
    let amount = Amount {
        packets: 1,
        octets: packet.len() as u64,
    };
    let sent = match way {
        Way::Uplink => upf.uplink(&packet),
        Way::Downlink => upf.downlink(packet),
    };
    assert_eq!(sent, []);
    assert_eq!(upf.bench.events, [above(upf, way, amount)]);
}

/// So many of the packets of a message that came last were dropped, and the others went on in a message to the
/// network or the gNB.
#[track_caller]
fn passed(upf: &Running, way: Way, sent: &[(NodeId, Message)], expected: u64, dropped: u64) {
    let stands_for = match sent {
        [] => None,
        [
            (
                _,
                Message::N3(TunnelDatagram { stands_for, .. })
                | Message::N6(IpPacket { stands_for, .. }),
            ),
        ] => *stands_for,
        other => panic!("{other:?}"),
    };
    assert_eq!(stands_for, (expected > 0).then(|| many(expected)));
    let events = (dropped > 0).then(|| above(upf, way, packets(dropped)));
    assert_eq!(upf.bench.events, Vec::from_iter(events));
}

fn update(maximum: BitRates) -> UpdateQer {
    UpdateQer {
        id: QerId(1),
        correlation: None,
        gate: None,
        maximum: Some(maximum),
        guaranteed: None,
        qfi: None,
        reflective: None,
        paging_policy: None,
        averaging_window: None,
    }
}

#[test]
fn packets_above_the_rate_are_dropped_in_their_direction() {
    let mut upf = running(RATES);
    for _ in 0..15 {
        upf.forwards_uplink(&from_phone());
    }
    refuses(&mut upf, Way::Uplink, from_phone());
    for _ in 0..23 {
        upf.forwards_downlink(to_phone(), AT_GNB, 9);
    }
    refuses(&mut upf, Way::Downlink, to_phone());
    // A packet takes 128 ms from the phone.
    wait(&mut upf, 127);
    upf.forwards_uplink(&from_phone());
    refuses(&mut upf, Way::Uplink, from_phone());
    let expected = Traffic {
        uplink: packets(16),
        downlink: packets(23),
        dropped: packets(3),
        ..Traffic::default()
    };
    assert_eq!(upf.traffic(), expected);
}

/// All of today's files: no scenario asks for rates.
#[test]
fn nothing_is_dropped_if_nobody_wants_that() {
    let request = with(session(PHONE), |request| {
        request.qers = vec![limited(1, RATES)];
    });
    let mut upf = Running::on(Bench::associated(), request);
    let sent = sends_uplink(&mut upf, many(9999));
    passed(&upf, Way::Uplink, &sent, 9999, 0);
    let sent = sends_downlink(&mut upf, many(9999));
    passed(&upf, Way::Downlink, &sent, 9999, 0);
}

/// The first ones that fit go on.
#[test]
fn a_message_for_many_packets_goes_on_for_some() {
    let mut upf = running(RATES);
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 15, 85);
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 0, 100);
    wait(&mut upf, 1000);
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 8, 92);
    let sent = sends_downlink(&mut upf, many(23));
    passed(&upf, Way::Downlink, &sent, 23, 0);
    let expected = Traffic {
        uplink: packets(23),
        downlink: packets(23),
        dropped: packets(277),
        ..Traffic::default()
    };
    assert_eq!(upf.traffic(), expected);
}

/// Two kinds of packets from the phone, and one rule for both.
#[test]
fn detection_rules_can_share_a_rate() {
    let mut upf = running_with(|request| {
        request.qers = vec![limited(1, RATES)];
        let mut web = request.pdrs[0].clone();
        web.id = PdrId(9);
        web.precedence = 1;
        web.detection.tunnel = Some(choose(Some(1)));
        request.pdrs[0].detection.tunnel = Some(choose(Some(1)));
        web.detection.filters = vec![filter("permit out 17 from any 443 to assigned")];
        request.pdrs.push(web);
    });
    let web = udp((PHONE, 40_000), (SERVER, HTTPS));
    for _ in 0..7 {
        upf.forwards_uplink(&from_phone());
        upf.forwards_uplink(&web);
    }
    upf.forwards_uplink(&web);
    refuses(&mut upf, Way::Uplink, web.clone());
    refuses(&mut upf, Way::Uplink, from_phone());
}

/// The lowest of several rates counts, and what it drops uses nothing of the others.
#[test]
fn a_packet_keeps_to_all_its_rates() {
    let mut upf = running_with(|request| {
        let higher = BitRates {
            uplink: 4,
            downlink: 4,
        };
        // The third one has no rate, and a rule that is named twice counts once.
        request.qers = vec![limited(1, higher), limited(2, RATES), qer(3, 9)];
        request.pdrs[0].qers = vec![QerId(1), QerId(3), QerId(2), QerId(1)];
    });
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 15, 85);
    // Without the lower one, the higher one still has room for 1,000 - 480 octets.
    let request = with(modification(), |request| {
        request.remove_qers = vec![RemoveQer { id: QerId(2) }];
    });
    let id = upf.id;
    assert_eq!(upf.bench.modify(id, request).cause, Cause::RequestAccepted);
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 16, 84);
}

#[test]
fn a_new_rate_counts_at_once() {
    let mut upf = running(RATES);
    let id = upf.id;
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 15, 85);
    let faster = BitRates {
        uplink: 200,
        downlink: 0,
    };
    let request = with(modification(), |request| {
        request.update_qers = vec![update(faster)];
    });
    assert_eq!(upf.bench.modify(id, request).cause, Cause::RequestAccepted);
    wait(&mut upf, 1000);
    // A bit more than one second at the new rate, because the packets before did not use all of the two.
    let sent = sends_uplink(&mut upf, many(9999));
    passed(&upf, Way::Uplink, &sent, 843, 9156);
    refuses(&mut upf, Way::Downlink, to_phone());
}

/// The rule can have a window of its own (TS 29.244 §8.2.115).
#[test]
fn a_rule_can_say_how_long_to_measure() {
    let mut upf = running_with(|request| {
        let mut qer = limited(1, RATES);
        qer.averaging_window = Some(500);
        request.qers = vec![qer];
    });
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 3, 97);
}

/// What a closed gate drops does not count.
#[test]
fn only_what_passes_counts() {
    let mut upf = running_with(|request| {
        let mut closed = limited(1, RATES);
        closed.gate.uplink_open = false;
        request.qers = vec![closed];
    });
    let id = upf.id;
    upf.stops(Way::Uplink, from_phone());
    let gate = GateStatus {
        uplink_open: true,
        downlink_open: true,
    };
    let request = with(modification(), |request| {
        request.update_qers = vec![UpdateQer {
            gate: Some(gate),
            ..update(RATES)
        }];
    });
    assert_eq!(upf.bench.modify(id, request).cause, Cause::RequestAccepted);
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 15, 85);
}

/// Packets that waited for a phone count when they go on, not when they come.
#[test]
fn packets_that_waited_keep_to_the_rate() {
    let mut upf = running_with(|request| {
        request.qers = vec![limited(1, RATES)];
        request.fars[1].action = ApplyAction::BUFF;
    });
    let id = upf.id;
    for _ in 0..2 {
        assert_eq!(sends_downlink(&mut upf, many(20)), []);
        assert!(matches!(upf.bench.events[..], [Event::Buffered { .. }]));
    }
    let request = with(modification(), |request| {
        request.update_fars = vec![update_far(DOWNLINK.into(), None)];
    });
    let octets = upf.bench.encoded(Some(id), request);
    let message = Message::N4(Datagram(octets));
    let sent = upf.bench.input(Input::Message { from: SMF, message });
    let to_gnb = |number| {
        let (to, packet) = on_n3(AT_GNB, Downlink::new(qfi(9)), &to_phone());
        let Message::N3(mut datagram) = packet else {
            panic!("{packet:?}");
        };
        datagram.stands_for = Some(many(number).at_once());
        (to, Message::N3(datagram))
    };
    assert_eq!(sent[1..], [to_gnb(20), to_gnb(3)]);
    let expected = [
        Event::SessionModified(id),
        above(&upf, Way::Downlink, packets(17)),
    ];
    assert_eq!(upf.bench.events, expected);
}

/// A rule that comes back is a new one, although it has the same number.
#[test]
fn a_new_rule_starts_anew() {
    let mut upf = running(RATES);
    let id = upf.id;
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 15, 85);
    let remove = with(modification(), |request| {
        request.remove_qers = vec![RemoveQer { id: QerId(1) }];
    });
    assert_eq!(upf.bench.modify(id, remove).cause, Cause::RequestAccepted);
    let create = with(modification(), |request| {
        request.create_qers = vec![limited(1, RATES)];
        request.update_pdrs = vec![with(update_pdr(UPLINK), |pdr| pdr.qers = vec![QerId(1)])];
    });
    assert_eq!(upf.bench.modify(id, create).cause, Cause::RequestAccepted);
    let sent = sends_uplink(&mut upf, many(100));
    passed(&upf, Way::Uplink, &sent, 15, 85);
}
