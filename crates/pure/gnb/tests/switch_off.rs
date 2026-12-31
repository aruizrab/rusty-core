//! A gNB prepares to be switched off (TS 38.300 §15.4.2.1).

mod common;

use std::time::Duration;

use common::{
    AMF, Bench, Did, GNB, OTHER_GNB, OTHER_PHONE, PHONE, amf_id, connect, downlink_nas, good,
    set_up,
};
use rusty_core_codec::ngap::{
    self, Cause, CauseMisc, ListedSession, RanUeNgapId, UeContextReleaseCommand,
    UeContextReleaseRequest, UeNgapIds,
};
use rusty_core_codec::xnap;
use rusty_core_gnb::{Command, Downlink, Event, HandoverCause, Message, ReleaseReason};
use rusty_core_node::{NodeId, Time};

const CAUSE: Cause = Cause::Misc(CauseMisc::OmIntervention);
const LEAVING: Did = Did::Reported(Event::SwitchingOff);
const READY: Did = Did::Reported(Event::ReadyToSwitchOff);

fn switch_off(bench: &mut Bench) -> Vec<Did> {
    bench.send(NodeId::new(0, 0), Message::Command(Command::SwitchOff))
}

fn after(milliseconds: u64) -> Time {
    Time::ZERO.after(Duration::from_millis(milliseconds))
}

fn let_go(amf: u64, ran: u32) -> UeContextReleaseCommand {
    UeContextReleaseCommand {
        ue_ids: UeNgapIds::Pair {
            amf: amf_id(amf),
            ran: RanUeNgapId(ran),
        },
        cause: Some(CAUSE),
    }
}

fn released(phone: NodeId, ran: u32, reason: ReleaseReason) -> [Did; 2] {
    let ran_ue_id = RanUeNgapId(ran);
    [
        Did::Reported(Event::PhoneReleased {
            phone,
            ran_ue_id,
            reason,
        }),
        Did::ToPhone(phone, Downlink::Release),
    ]
}

#[test]
fn the_amf_lets_every_phone_go() {
    let mut bench = Bench::with_phone(7);
    bench.amf(set_up(vec![good(1)]));
    let request = UeContextReleaseRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        sessions: Some(vec![ListedSession(common::session(1))]),
        cause: Some(CAUSE),
    };
    assert_eq!(
        switch_off(&mut bench),
        [LEAVING, Did::ToAmf(request.into())]
    );
    // Nothing new begins.
    assert_eq!(switch_off(&mut bench), []);
    bench.save_and_load();
    let did = bench.phone(OTHER_PHONE, connect());
    assert!(matches!(
        did[..],
        [
            Did::ToPhone(OTHER_PHONE, Downlink::Reject { wait: Some(_) }),
            Did::Reported(Event::PhoneRejected { .. })
        ]
    ));

    let did = bench.amf(let_go(7, 0));
    assert_eq!(
        did[..2],
        released(PHONE, 0, ReleaseReason::Command(Some(CAUSE)))
    );
    assert!(matches!(
        did[2..],
        [Did::ToAmf(ngap::Message::UeContextReleaseComplete(_))]
    ));
    // What it sent can still be under way.
    assert_eq!(bench.run_until(after(99)), []);
    assert_eq!(bench.run_until(after(100)), [READY]);
    assert_eq!(bench.run_until(after(60_000)), []);
}

#[test]
fn it_is_ready_at_once_without_phones() {
    for mut bench in [Bench::new(), Bench::ready()] {
        bench.run_until(Time::ZERO);
        assert_eq!(switch_off(&mut bench), [LEAVING, READY]);
    }
    let mut bench = Bench::ready();
    bench.send(AMF, Message::N2Lost);
    assert_eq!(switch_off(&mut bench), [LEAVING, READY]);
}

/// The AMF does not answer, or has no number for the phone yet.
#[test]
fn it_waits_five_seconds_at_most() {
    let mut bench = Bench::with_phone(7);
    bench.phone(OTHER_PHONE, connect());
    let did = switch_off(&mut bench);
    assert_eq!(
        did[2..],
        released(OTHER_PHONE, 1, ReleaseReason::SwitchedOff)
    );
    assert_eq!(bench.run_until(after(4999)), []);
    assert_eq!(
        bench.run_until(after(5000)),
        released(PHONE, 0, ReleaseReason::SwitchedOff)
    );
    assert_eq!(bench.run_until(after(60_000)), [READY]);
    assert_eq!(bench.gnb().known_phones(), 0);
}

/// Without the AMF, nobody has to let them go.
#[test]
fn it_goes_on_if_the_amf_is_lost_meanwhile() {
    let mut bench = Bench::with_phone(7);
    switch_off(&mut bench);
    bench.send(AMF, Message::N2Lost);
    assert_eq!(bench.run_until(after(100)), [READY]);
}

#[test]
fn it_takes_no_phone_from_another_gnb() {
    let mut bench = Bench::with_phone(7);
    bench.amf(downlink_nas(7, 0));
    switch_off(&mut bench);
    let request = common::handover_request();
    let octets = rusty_core_codec::xnap::Message::from(request)
        .encode()
        .expect("a valid message");
    let did = bench.send(OTHER_GNB, Message::Xn(octets));
    assert!(matches!(
        did[..],
        [
            Did::ToGnb(
                OTHER_GNB,
                rusty_core_codec::xnap::Message::HandoverPreparationFailure(_)
            ),
            Did::Reported(Event::PhoneNotTaken {
                cause: HandoverCause::Xn(xnap::Cause::RadioNetwork(
                    xnap::CauseRadioNetwork::SwitchOffOngoing
                ))
            })
        ]
    ));
    assert_eq!(bench.gnb().known_phones(), 1);
    assert_eq!(GNB.index(), 0);
}
