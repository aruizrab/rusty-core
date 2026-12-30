//! Packets from a gNB of which the SMF has not told the UPF yet.

use rusty_core_codec::{
    pfcp::{ApplyAction, Body, Cause, SessionDeletionRequest, SessionModificationRequest},
    traffic::{Amount, Example, TunnelDatagram},
};
use rusty_core_node::{Input, NodeId};
use rusty_core_upf::{DropReason, Event, Gnbs, Message, Timer};

use crate::{bench::*, forwarding::*, relays::*};

/// Knows two gNBs, but distrusts them until the phone is there.
fn upf() -> Running {
    let bench = Bench::associated_with(|config| {
        config.checks_senders = true;
        config.gnbs = Gnbs::Listed([(GNB_ADDRESS, GNB), (NEW_ADDRESS, NEW_GNB)].into());
    });
    Running::on(bench, session(PHONE))
}

fn sends(upf: &mut Running, from: NodeId) -> Vec<(NodeId, Message)> {
    let packet = from_phone_in(upf.tunnel);
    upf.n3_from(from, packet)
}

/// The phone is at the new gNB now.
fn moved() -> SessionModificationRequest {
    with(modification(), |request| {
        let mut new = new_forwarding();
        new.outer_header = Some(at_new_gnb(DIRECT));
        request.update_fars = vec![update_far(DOWNLINK.into(), Some(new))];
    })
}

/// What is forwarded in the order in which it came, before anything that comes later.
#[test]
fn what_a_phone_sends_right_after_it_moved_waits_for_the_smf() {
    let mut upf = upf();
    assert_eq!(sends(&mut upf, NEW_GNB), []);
    upf.has_kept(32);
    assert_eq!(upf.bench.timers, [Timer::Early(upf.id)]);
    assert_eq!(sends(&mut upf, NEW_GNB), []);
    upf.has_kept(32);
    // One is enough for all of them.
    assert_eq!(upf.bench.timers, []);

    let sent = upf.change(moved());
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|(to, _)| *to == INTERNET));
    assert_eq!(upf.traffic().uplink, packets(2));
    upf.gives_up(0);
    assert_eq!(sends(&mut upf, NEW_GNB).len(), 1);
}

/// Until the SMF tells the tunnel of the gNB, nobody can be known as the gNB.
#[test]
fn what_a_phone_sends_right_after_its_session_opened_waits_for_the_smf() {
    let request = with(session(PHONE), |request| {
        request.fars[1].action = ApplyAction::DROP;
        request.fars[1].forwarding = None;
    });
    let mut upf = Running::on(careful(), request.clone());
    assert_eq!(sends(&mut upf, GNB), []);
    upf.has_kept(32);
    let named = with(modification(), |request| {
        let mut new = new_forwarding();
        new.outer_header = Some(to_gnb(AT_GNB));
        request.update_fars = vec![update_far(DOWNLINK.into(), Some(new))];
    });
    assert_eq!(upf.change(named).len(), 1);

    // Without strangers, there is no reason to wait.
    let mut upf = Running::on(Bench::associated(), request);
    assert_eq!(sends(&mut upf, GNB).len(), 1);
}

#[test]
fn a_stranger_gains_nothing_when_the_phone_moves() {
    let mut upf = upf();
    for from in [STRANGER, NEW_GNB, STRANGER] {
        assert_eq!(sends(&mut upf, from), []);
    }
    assert_eq!(upf.change(moved()).len(), 1);
    // The others go on waiting for the end of their time.
    upf.gives_up(2);
    assert_eq!(upf.traffic().uplink, packets(1));
    assert_eq!(upf.traffic().dropped, packets(2));
}

#[test]
fn a_change_that_names_no_gnb_leaves_them_waiting() {
    let mut upf = upf();
    sends(&mut upf, NEW_GNB);
    assert_eq!(upf.change(modification()), []);
    assert_eq!(upf.change(moved()).len(), 1);
}

#[test]
fn only_a_few_wait() {
    let mut upf = upf();
    for _ in 0..32 {
        sends(&mut upf, STRANGER);
        upf.has_kept(32);
    }
    sends(&mut upf, STRANGER);
    upf.dropped(Some(upf.id), DropReason::WrongSender, 32);

    // Of other sessions, too.
    let mut waiting = 32;
    for number in 0..40 {
        let phone = std::net::Ipv4Addr::from_bits(PHONE.to_bits() + 1 + number);
        let response = upf.bench.establish(session(phone));
        let tunnel = response.created_pdrs[0].tunnel.unwrap().teid;
        for _ in 0..32 {
            upf.n3_from(STRANGER, from_phone_in(tunnel));
            let is_kept = matches!(upf.bench.events[..], [Event::Buffered { .. }]);
            assert_eq!(is_kept, waiting < 1024, "{waiting}");
            waiting += u32::from(is_kept);
        }
    }
    assert_eq!(waiting, 1024);
}

/// It only measures a delay, which is over.
#[test]
fn a_packet_without_content_does_not_wait() {
    let mut upf = upf();
    let empty = in_tunnel(upf.tunnel, None, rusty_core_codec::gtpu::Message::Data(&[]));
    assert_eq!(upf.n3_from(NEW_GNB, empty), []);
    upf.dropped(Some(upf.id), DropReason::WrongSender, 0);
}

#[test]
fn nothing_waits_longer_than_the_session() {
    let mut deleted = upf();
    sends(&mut deleted, NEW_GNB);
    let id = deleted.id;
    let answer = deleted.bench.ask(SMF, Some(id), SessionDeletionRequest {});
    assert!(
        matches!(answer, Body::SessionDeletionResponse(it) if it.cause == Cause::RequestAccepted)
    );

    let mut lost = upf();
    sends(&mut lost, NEW_GNB);
    // The SMF starts anew.
    lost.bench.associate(SMF, "smf.example");

    for mut upf in [deleted, lost] {
        let is_dropped = |event: &Event| {
            let reason = DropReason::WrongSender;
            matches!(event, Event::Dropped { reason: it, .. } if *it == reason)
        };
        assert!(upf.bench.events.iter().any(is_dropped));
        upf.gives_up(0);
    }
}

/// Its packets came one after the other, and go on together.
#[test]
fn a_burst_that_waited_goes_on_at_once() {
    let mut upf = upf();
    let amount = Amount {
        packets: 5,
        octets: 500,
    };
    let mut datagram = TunnelDatagram::new(from_phone_in(upf.tunnel));
    datagram.stands_for = Some(Example {
        over_ns: 1000,
        ..amount.into()
    });
    let message = Message::N3(datagram);
    let from = NEW_GNB;
    assert_eq!(upf.bench.input(Input::Message { from, message }), []);
    let sent = upf.change(moved());
    let [(INTERNET, Message::N6(packet))] = &sent[..] else {
        panic!("{sent:?}");
    };
    assert_eq!(packet.stands_for, Some(amount.into()));
}
