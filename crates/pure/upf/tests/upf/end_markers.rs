//! The UPF tells a gNB that nothing more comes in a tunnel (TS 23.501 §5.8.2.9.1).

use std::net::Ipv4Addr;

use rusty_core_codec::{
    gtpu::{Downlink, Message as TunnelMessage, Packet},
    pfcp::{
        Addresses, ApplyAction, FarId, ModificationFlags, OuterHeaderCreation, PdrId,
        SessionModificationRequest, Tunnel, UpdateFar,
    },
    traffic::TunnelDatagram,
};
use rusty_core_node::NodeId;
use rusty_core_types::{Qfi, Teid};
use rusty_core_upf::Message;

use crate::{bench::*, forwarding::*};

const SECOND: u32 = 0x78;
const NOBODY: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 9);

fn end_of(teid: u32) -> (NodeId, Message) {
    let marker = Packet {
        teid: Teid(teid),
        sequence: None,
        container: None,
        message: TunnelMessage::EndMarker,
    };
    let octets = marker.encode().unwrap();
    (GNB, Message::N3(TunnelDatagram::new(octets)))
}

/// Packets of a rule go to this tunnel from now on.
fn switch(far: u32, header: OuterHeaderCreation, flags: ModificationFlags) -> UpdateFar {
    let mut new = new_forwarding();
    new.outer_header = Some(header);
    new.flags = flags;
    update_far(far, Some(new))
}

fn switches(fars: Vec<UpdateFar>) -> SessionModificationRequest {
    with(modification(), |request| request.update_fars = fars)
}

#[test]
fn the_old_tunnel_ends_when_the_packets_go_elsewhere() {
    let mut upf = Running::with(|_| {});
    let marked = |to| switches(vec![switch(DOWNLINK.into(), to, ModificationFlags::SNDEM)]);
    upf.forwards_downlink(to_phone(), AT_GNB, 9);
    // Nothing more may come there afterwards.
    assert_eq!(upf.change(marked(to_gnb(SECOND))), [end_of(AT_GNB)]);
    upf.forwards_downlink(to_phone(), SECOND, 9);

    // It goes on there.
    assert_eq!(upf.change(marked(to_gnb(SECOND))), []);
    // The SMF does not want it.
    let silent = switch(
        DOWNLINK.into(),
        to_gnb(AT_GNB),
        ModificationFlags::default(),
    );
    assert_eq!(upf.change(switches(vec![silent])), []);
    upf.forwards_downlink(to_phone(), AT_GNB, 9);
}

/// Packets waited in the UPF before the change, so the old gNB does not wait for more.
#[test]
fn a_tunnel_to_which_nothing_went_any_more_does_not_end() {
    let mut upf = Running::waiting(ApplyAction::BUFF);
    assert_eq!(upf.downlink(to_phone()), []);
    let request = switches(vec![switch(
        DOWNLINK.into(),
        to_gnb(SECOND),
        ModificationFlags::SNDEM,
    )]);
    let flow = Downlink::new(Qfi::new(9).unwrap());
    let sent = upf.change(request);
    assert_eq!(sent, [on_n3(SECOND, flow, &to_phone())]);
}

#[test]
fn a_gnb_that_the_upf_does_not_know_gets_nothing() {
    let nowhere = OuterHeaderCreation(Tunnel {
        teid: Teid(AT_GNB),
        addresses: Addresses::V4(NOBODY),
    });
    let mut upf = Running::with(|request| {
        let far = &mut request.fars[1];
        far.forwarding.as_mut().unwrap().outer_header = Some(nowhere);
    });
    let request = switches(vec![switch(
        DOWNLINK.into(),
        to_gnb(SECOND),
        ModificationFlags::SNDEM,
    )]);
    assert_eq!(upf.change(request), []);
}

#[test]
fn a_shared_tunnel_ends_once_with_the_last_rule() {
    let shared = || {
        Running::with(|request| {
            let mut pdr = request.pdrs[1].clone();
            pdr.id = PdrId(3);
            pdr.far = Some(FarId(3));
            request.pdrs.push(pdr);
            let mut far = request.fars[1].clone();
            far.id = FarId(3);
            request.fars.push(far);
        })
    };
    let marked = |far| switch(far, to_gnb(SECOND), ModificationFlags::SNDEM);
    let mut upf = shared();
    assert_eq!(upf.change(switches(vec![marked(2)])), []);
    assert_eq!(upf.change(switches(vec![marked(3)])), [end_of(AT_GNB)]);

    let mut upf = shared();
    let both = switches(vec![marked(2), marked(3)]);
    assert_eq!(upf.change(both), [end_of(AT_GNB)]);

    // A rule that only drops does not use its tunnel.
    let mut upf = shared();
    let drops = UpdateFar {
        action: Some(ApplyAction::DROP),
        ..update_far(3, None)
    };
    assert_eq!(
        upf.change(switches(vec![drops, marked(2)])),
        [end_of(AT_GNB)]
    );
}
