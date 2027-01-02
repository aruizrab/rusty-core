//! Phones that rest at one gNB and come back at another (TS 38.423 §8.2.4 to §8.2.6).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use core::time::Duration;

use common::{
    AMF, Bench, Did, GNB, OTHER_GNB, OTHER_PHONE, PHONE, THIRD_GNB, amf_id, config, connect,
    downlink_nas, good, handover_request, session, set_up,
    xn::{
        self, CAPABILITIES, FIRST_KEY, FROM_GNB, HERE, NEXT_HOP, after, connected, connected_as,
        for_the_phone, from_phone, from_upf, not_connected, radio, slice_rates, switch_request,
        switched, unexpected, unknown_tunnel, with_session,
    },
};
use rusty_core_codec::{
    gtpu::Packet,
    ngap::{
        self, CellIdentity, ChainingCount, InactiveAssistance, InitialContextSetupRequest, KGnb,
        PagingDrx, PeriodicUpdate, Tunnel, TunnelAddress, UeContextReleaseCommand, UeNgapIds,
    },
    rrc::{self, InactiveRnti},
    xnap::{
        self, AddressForSession, AnyCell, CalledArea, CalledPhone, CauseRadioNetwork, Forwarding,
        RanPaging, RestedContext, RestedPhone, ResumeCode, RetrieveUeContextFailure,
        RetrieveUeContextRequest, RetrieveUeContextResponse, UeContextRelease, UeXnapId,
        XnUAddressIndication,
    },
};
use rusty_core_crypto::{TargetCell, key};
use rusty_core_gnb::{
    Command, Config, Downlink, DropReason, Event, Message, ReleaseReason, ResumeCause, Uplink,
    WhyNoHandover, cell_identity,
};
use rusty_core_node::{NodeId, Time};
use rusty_core_types::{GnbId, Qfi, STmsi, Teid};

/// The area of this gNB, and that of the others.
const AREAS: [&str; 2] = ["999-70-000001", "999-70-000002"];
/// What the last gNB calls the phone.
const LAST: UeXnapId = UeXnapId(9);
const CODE: [u8; 2] = [0x12, 0x34];

fn rested(phone: u32) -> InactiveRnti {
    InactiveRnti::new(2, phone)
}

fn come(cause: ResumeCause) -> Uplink {
    Uplink::Resume {
        identity: rested(5),
        cause,
        code: Some(CODE),
    }
}

/// What the gNB asks the last one of the phone, which it calls so.
fn asks(here: UeXnapId) -> [Did; 2] {
    asks_at(OTHER_GNB, here)
}

fn asks_at(gnb: NodeId, here: UeXnapId) -> [Did; 2] {
    let request = RetrieveUeContextRequest {
        target_id: here,
        phone: RestedPhone {
            identity: rested(5),
            c_rnti: rrc::c_rnti(here.0),
            pci: 1,
        },
        code: ResumeCode(CODE),
        cell: AnyCell(cell(1)),
    };
    [
        Did::ToGnb(gnb, request.into()),
        Did::Reported(Event::RestingPhoneWanted {
            phone: PHONE,
            from: gnb,
        }),
    ]
}

fn cell(gnb: u32) -> CellIdentity {
    cell_identity(GnbId::new(gnb, 24).unwrap())
}

fn cannot() -> [Did; 2] {
    [
        Did::ToPhone(PHONE, Downlink::CannotResume),
        Did::Reported(Event::PhoneNotResumed { phone: PHONE }),
    ]
}

/// The gNB has asked the last one.
fn asking(cause: ResumeCause) -> Bench {
    asking_from(connected(), cause)
}

fn asking_from(mut bench: Bench, cause: ResumeCause) -> Bench {
    assert_eq!(bench.phone(PHONE, come(cause)), asks(UeXnapId(0)));
    bench.save_and_load();
    bench
}

fn answer() -> RetrieveUeContextResponse {
    let request = handover_request();
    RetrieveUeContextResponse {
        target_id: UeXnapId(0),
        source_id: LAST,
        guami: request.guami,
        context: RestedContext(request.context),
        diagnostics: None,
    }
}

fn address() -> Forwarding {
    Forwarding {
        flows: vec![Qfi::new(1).unwrap()],
        downlink: Some(Tunnel {
            address: TunnelAddress::V4(config().n3_address),
            teid: FROM_GNB,
        }),
    }
}

fn addresses() -> XnUAddressIndication {
    XnUAddressIndication {
        target_id: UeXnapId(0),
        source_id: LAST,
        sessions: vec![AddressForSession {
            session: session(5),
            forwarding: Some(address()),
        }],
    }
}

fn is_back(cause: ResumeCause) -> Vec<Did> {
    vec![
        Did::ToPhone(PHONE, Downlink::Resumed),
        Did::Reported(Event::PhoneResumed {
            phone: PHONE,
            cause,
            from: Some(OTHER_GNB),
        }),
        Did::Reported(Event::SessionSetUp {
            protected: None,
            wanted: None,
            phone: PHONE,
            session: session(5),
        }),
        Did::ToGnb(OTHER_GNB, addresses().into()),
        switch_request(),
    ]
}

fn has_left() -> UeContextRelease {
    UeContextRelease {
        source_id: LAST,
        target_id: UeXnapId(0),
    }
}

#[test]
fn a_phone_comes_from_another_gnb() {
    let mut bench = asking(ResumeCause::Data);
    // The phone asks again before the answer is there.
    assert_eq!(bench.phone(PHONE, come(ResumeCause::Data)), []);
    let did = xn::xn(&mut bench, OTHER_GNB, answer());
    assert_eq!(did, is_back(ResumeCause::Data));
    bench.save_and_load();
    // What waited comes from the last gNB.
    let datagram = match from_upf(FROM_GNB.0) {
        Message::N3(datagram) => datagram,
        other => panic!("{other:?}"),
    };
    let did = bench.send(OTHER_GNB, Message::XnU(datagram));
    assert_eq!(did, [for_the_phone(5)]);
    let did = bench.phone(PHONE, from_phone(5));
    assert!(matches!(did[..], [Did::ToUpf(_)]), "{did:?}");
    let expected = [
        Did::ToGnb(OTHER_GNB, has_left().into()),
        Did::Reported(Event::PathSwitched { phone: PHONE }),
    ];
    assert_eq!(bench.amf(switched()), expected);
    // Nobody is asked any more.
    let not_ended = Did::Reported(Event::TunnelNotEnded(FROM_GNB));
    assert_eq!(bench.run_until(after(100)), [not_ended]);
    let did = xn::xn(&mut bench, OTHER_GNB, answer());
    assert_eq!(did, [unexpected(OTHER_GNB)]);
}

/// The gNB keeps to the rates that the last one had for its slices (TS 38.423 §8.2.4.2), and passes them on.
#[test]
fn a_phone_brings_the_rates_of_its_slices() {
    let mut bench = asking(ResumeCause::Data);
    let mut answer = answer();
    answer.context.0.slice_rates = slice_rates();
    xn::xn(&mut bench, OTHER_GNB, answer);
    bench.amf(switched());
    let did = bench.phone(PHONE, xn::BETTER);
    let request = did.iter().find_map(|did| match did {
        Did::ToGnb(_, xnap::Message::HandoverRequest(request)) => Some(request),
        _ => None,
    });
    assert_eq!(
        request.expect("a handover").context.slice_rates,
        slice_rates()
    );
}

/// Then it connects anew.
#[test]
fn a_phone_whose_last_gnb_cannot_be_asked_does_not_come_back() {
    let with = |identity, code| Uplink::Resume {
        identity,
        cause: ResumeCause::Data,
        code,
    };
    let nobody = InactiveRnti::new(4, 5);
    for uplink in [with(nobody, Some(CODE)), with(rested(5), None)] {
        assert_eq!(connected().phone(PHONE, uplink), cannot());
    }
    let mut alone = not_connected(None);
    assert_eq!(alone.phone(PHONE, come(ResumeCause::Data)), cannot());
    let mut without_core = connected();
    without_core.send(AMF, Message::N2Lost);
    assert_eq!(without_core.phone(PHONE, come(ResumeCause::Data)), cannot());
}

fn small() -> Bench {
    connected_as(Config {
        most_phones: Some(1),
        ..config()
    })
}

/// What it does not say when it comes back, it hears when it connects.
#[test]
fn a_phone_finds_no_room() {
    let mut bench = small();
    bench.phone(OTHER_PHONE, connect());
    let did = bench.phone(PHONE, come(ResumeCause::Data));
    assert_eq!(did[..2], [Event::Full, Event::Refused].map(Did::Reported));
    assert_eq!(did[2..], cannot());
    // The core or a packet waits for this one.
    let did = bench.phone(PHONE, come(ResumeCause::Called));
    assert_eq!(did, asks(UeXnapId(1)));

    // One that is on its way counts too.
    let mut bench = asking_from(small(), ResumeCause::Data);
    let did = bench.phone(OTHER_PHONE, connect());
    assert_eq!(did[..2], [Event::Full, Event::Refused].map(Did::Reported));
    let rejected = matches!(did[2], Did::ToPhone(_, Downlink::Reject { .. }));
    assert!(rejected, "{did:?}");
}

#[test]
fn a_last_gnb_that_does_not_answer_is_not_waited_for() {
    let mut bench = asking(ResumeCause::Data);
    let second = Time::ZERO.after(Duration::from_secs(1));
    let just_before = Time::ZERO.after(Duration::from_millis(999));
    assert_eq!(bench.run_until(just_before), []);
    assert_eq!(bench.run_until(second), cannot());
    let did = xn::xn(&mut bench, OTHER_GNB, answer());
    assert_eq!(did, [unexpected(OTHER_GNB)]);
    assert_eq!(bench.gnb().known_phones(), 0);
}

#[test]
fn a_last_gnb_can_refuse() {
    let failure = RetrieveUeContextFailure {
        target_id: UeXnapId(0),
        cause: Some(radio(CauseRadioNetwork::UeContextIdNotKnown)),
        diagnostics: None,
    };
    let mut bench = asking(ResumeCause::Data);
    // Nobody asked this one.
    let did = xn::xn(&mut bench, THIRD_GNB, failure.clone());
    assert_eq!(did, [unexpected(THIRD_GNB)]);
    let did = xn::xn(&mut bench, OTHER_GNB, failure.clone());
    assert_eq!(did, cannot());
    let did = xn::xn(&mut bench, OTHER_GNB, failure);
    assert_eq!(did, [unexpected(OTHER_GNB)]);
    // It may ask again.
    let did = bench.phone(PHONE, come(ResumeCause::Data));
    assert_eq!(did, asks(UeXnapId(1)));
}

/// The identity of a phone has only the last 20 bits of the number of its gNB.
#[test]
fn several_gnbs_can_be_the_last_one() {
    let failure = RetrieveUeContextFailure {
        target_id: UeXnapId(0),
        cause: Some(radio(CauseRadioNetwork::UeContextIdNotKnown)),
        diagnostics: None,
    };
    let refused_once = || {
        let mut bench = asking_from(xn::with_similar_neighbors(true), ResumeCause::Data);
        let did = xn::xn(&mut bench, OTHER_GNB, failure.clone());
        assert_eq!(did, asks_at(THIRD_GNB, UeXnapId(0)));
        // It has said so already.
        let did = xn::xn(&mut bench, OTHER_GNB, failure.clone());
        assert_eq!(did, [unexpected(OTHER_GNB)]);
        bench
    };

    let mut bench = refused_once();
    let did = xn::xn(&mut bench, THIRD_GNB, answer());
    assert!(did.contains(&Did::ToPhone(PHONE, Downlink::Resumed)));
    assert_eq!(bench.gnb().known_phones(), 1);

    let mut bench = refused_once();
    let did = xn::xn(&mut bench, THIRD_GNB, failure.clone());
    assert_eq!(did, cannot());
    assert_eq!(bench.run_until(after(2)), []);

    // The phone waits for all of them together.
    let mut bench = refused_once();
    assert_eq!(bench.run_until(after(1)), cannot());

    // One that is not connected is not asked.
    let mut bench = asking_from(xn::with_similar_neighbors(false), ResumeCause::Data);
    assert_eq!(xn::xn(&mut bench, OTHER_GNB, failure.clone()), cannot());
}

#[test]
fn an_answer_of_another_gnb_does_not_count() {
    let mut bench = asking(ResumeCause::Data);
    let did = xn::xn(&mut bench, THIRD_GNB, answer());
    assert_eq!(did, [unexpected(THIRD_GNB)]);
    let did = xn::xn(&mut bench, OTHER_GNB, answer());
    assert_eq!(did, is_back(ResumeCause::Data));
}

/// Such a phone hears no answer any more.
#[test]
fn a_phone_that_does_something_else_is_not_fetched() {
    for uplink in [connect(), Uplink::Silence, Uplink::Release] {
        let mut bench = asking(ResumeCause::Data);
        bench.phone(PHONE, uplink.clone());
        let did = xn::xn(&mut bench, OTHER_GNB, answer());
        assert_eq!(did, [unexpected(OTHER_GNB)], "{uplink:?}");
        assert_eq!(bench.run_until(after(2)), []);
    }
}

#[test]
fn a_gnb_does_not_take_every_phone() {
    // Of an AMF that this gNB is not connected to.
    let mut other_group = answer();
    other_group.guami = "999-70-020041".parse().unwrap();
    // Without a session that it can serve.
    let mut other_slice = answer();
    other_slice.context.0.sessions[0].slice = "2".parse().unwrap();
    for answer in [other_group, other_slice] {
        let mut bench = asking(ResumeCause::Data);
        assert_eq!(xn::xn(&mut bench, OTHER_GNB, answer), cannot());
        assert_eq!(bench.gnb().known_phones(), 0);
    }
    // The connection to the AMF broke meanwhile.
    let mut bench = asking(ResumeCause::Data);
    bench.send(AMF, Message::N2Lost);
    assert_eq!(xn::xn(&mut bench, OTHER_GNB, answer()), cannot());
    // The AMF knows another phone here by this number.
    let mut bench = connected();
    bench.phone(OTHER_PHONE, connect());
    bench.amf(downlink_nas(7, 0));
    assert_eq!(
        bench.phone(PHONE, come(ResumeCause::Data)),
        asks(UeXnapId(1))
    );
    let mut answer = answer();
    answer.target_id = UeXnapId(1);
    assert_eq!(xn::xn(&mut bench, OTHER_GNB, answer), cannot());
}

/// The phone may come before the operator switches the gNB off, or only then.
#[test]
fn a_gnb_that_is_being_switched_off_fetches_no_phone() {
    let switch_off = || Message::Command(Command::SwitchOff);
    let with_another = || {
        let mut bench = connected();
        bench.phone(OTHER_PHONE, connect());
        bench.amf(downlink_nas(8, 0));
        bench
    };
    let mut bench = with_another();
    bench.send(NodeId::new(0, 0), switch_off());
    assert_eq!(bench.phone(PHONE, come(ResumeCause::Data)), cannot());

    let mut bench = with_another();
    assert_eq!(
        bench.phone(PHONE, come(ResumeCause::Data)),
        asks(UeXnapId(1))
    );
    bench.send(NodeId::new(0, 0), switch_off());
    let mut answer = answer();
    answer.target_id = UeXnapId(1);
    assert_eq!(xn::xn(&mut bench, OTHER_GNB, answer), cannot());
}

/// The phone does not know that by itself.
#[test]
fn a_session_can_stay_behind() {
    let mut answer = answer();
    let sessions = &mut answer.context.0.sessions;
    let mut other = sessions[0].clone();
    other.session = session(6);
    other.slice = "2".parse().unwrap();
    sessions.push(other);
    let mut bench = asking(ResumeCause::Data);
    let did = xn::xn(&mut bench, OTHER_GNB, answer);
    let mut expected = is_back(ResumeCause::Data);
    let released = Downlink::SessionReleased {
        session: session(6),
    };
    expected.insert(1, Did::ToPhone(PHONE, released));
    // The AMF hears it too.
    assert_eq!(did[..5], expected[..5]);
    let [Did::ToAmf(ngap::Message::PathSwitchRequest(request))] = &did[5..] else {
        panic!("{did:?}");
    };
    let failed = request.failed.as_ref().unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].session, session(6));
}

/// What the gNB knew about it before is out of date.
#[test]
fn a_phone_that_was_here_before_comes_back() {
    let mut bench = connected();
    bench.phone(PHONE, connect());
    bench.amf(downlink_nas(8, 0));
    let did = bench.phone(PHONE, come(ResumeCause::Data));
    assert_eq!(did, asks(UeXnapId(1)));
    let mut answer = answer();
    answer.target_id = UeXnapId(1);
    let did = xn::xn(&mut bench, OTHER_GNB, answer);
    let released = Event::PhoneReleased {
        phone: PHONE,
        ran_ue_id: HERE,
        reason: ReleaseReason::Reconnected,
    };
    assert!(did.contains(&Did::Reported(released)), "{did:?}");
    assert!(did.contains(&Did::ToPhone(PHONE, Downlink::Resumed)));
}

/// TS 38.300 §9.2.2.5, but it has its radio back for a moment.
#[test]
fn a_phone_that_only_says_where_it_is_rests_on() {
    let restful = || {
        connected_as(Config {
            rest_after: Some(Duration::from_secs(20)),
            ..config()
        })
    };
    let mut switched = switched();
    switched.assistance = Some(assistance(&AREAS));
    let rests = |did: &[Did]| {
        let is_rest = |did: &&Did| matches!(did, Did::Reported(Event::PhoneRests { .. }));
        did.iter().filter(is_rest).count()
    };
    let mut bench = asking_from(restful(), ResumeCause::Update);
    xn::xn(&mut bench, OTHER_GNB, answer());
    bench.save_and_load();
    assert_eq!(rests(&bench.amf(switched.clone())), 1);
    // Its new identity, and the key of the AMF that it has to use next.
    let resume = Uplink::Resume {
        identity: InactiveRnti::new(1, 0),
        cause: ResumeCause::Data,
        code: None,
    };
    let did = bench.phone(PHONE, resume.clone());
    assert_eq!(did[0], Did::ToPhone(PHONE, Downlink::Resumed));
    // It rests once after 20 s, however often it has come and gone.
    assert_eq!(rests(&bench.run_until(after(60))), 1);
    bench.phone(PHONE, resume);
    assert_eq!(rests(&bench.run_until(after(100))), 1);

    // Something came or went meanwhile.
    let mut bench = asking_from(restful(), ResumeCause::Update);
    xn::xn(&mut bench, OTHER_GNB, answer());
    bench.run_until(after(1));
    bench.phone(PHONE, from_phone(1));
    assert_eq!(rests(&bench.amf(switched.clone())), 0);
    assert_eq!(rests(&bench.run_until(after(20))), 0);
    assert_eq!(rests(&bench.run_until(after(60))), 1);

    let mut bench = asking_from(restful(), ResumeCause::Called);
    xn::xn(&mut bench, OTHER_GNB, answer());
    assert_eq!(rests(&bench.amf(switched)), 0);
    assert_eq!(rests(&bench.run_until(after(60))), 1);
}

fn assistance(areas: &[&str]) -> InactiveAssistance {
    let identity: STmsi = "004100000001".parse().unwrap();
    InactiveAssistance {
        index: identity.into(),
        drx: None,
        periodic_update: PeriodicUpdate::Seconds(3600),
        areas: areas.iter().map(|area| area.parse().unwrap()).collect(),
    }
}

/// The identity of the phone at this gNB.
fn rnti() -> InactiveRnti {
    InactiveRnti::new(1, 0)
}

fn context(assistance: InactiveAssistance) -> InitialContextSetupRequest {
    InitialContextSetupRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        guami: "999-70-010041".parse().unwrap(),
        allowed_slices: config().slices,
        security_capabilities: CAPABILITIES,
        key: KGnb::from_bytes(FIRST_KEY),
        nas: None,
        assistance: Some(assistance),
        reports: None,
        slice_rates: slice_rates(),
    }
}

/// A phone that rests here since 2 s after the start.
fn resting_with(bench: Bench, assistance: InactiveAssistance) -> (Bench, Vec<NodeId>) {
    let mut bench = bench;
    bench.phone(PHONE, connect());
    bench.amf(downlink_nas(7, 0));
    bench.amf(context(assistance));
    bench.amf(set_up(vec![good(5)]));
    let did = bench.run_until(after(2));
    let [
        Did::ToPhone(
            PHONE,
            Downlink::Rest {
                neighbors,
                chaining_count,
                ..
            },
        ),
        _,
    ] = &did[..]
    else {
        panic!("{did:?}");
    };
    assert_eq!(*chaining_count, ChainingCount::default());
    bench.save_and_load();
    let neighbors = neighbors.clone();
    (bench, neighbors)
}

fn restful() -> Config {
    Config {
        rest_after: Some(Duration::from_secs(2)),
        ..config()
    }
}

fn resting() -> Bench {
    resting_with(connected_as(restful()), assistance(&AREAS)).0
}

fn code_for(identity: InactiveRnti, gnb: u32) -> ResumeCode {
    let key = key::KGnb::from_bytes(FIRST_KEY);
    ResumeCode(*rrc::resume_code(&key, 1, cell(gnb), identity).as_bytes())
}

/// The phone wants to come back at the other gNB.
fn wants() -> RetrieveUeContextRequest {
    RetrieveUeContextRequest {
        target_id: UeXnapId(40),
        phone: RestedPhone {
            identity: rnti(),
            c_rnti: 1,
            pci: 2,
        },
        code: code_for(rnti(), 2),
        cell: AnyCell(cell(2)),
    }
}

fn gone() -> Did {
    Did::Reported(Event::RestingPhoneGone {
        phone: PHONE,
        to: OTHER_GNB,
    })
}

fn refused() -> [Did; 1] {
    let failure = RetrieveUeContextFailure {
        target_id: UeXnapId(40),
        cause: Some(radio(CauseRadioNetwork::UeContextIdNotKnown)),
        diagnostics: None,
    };
    [Did::ToGnb(OTHER_GNB, failure.into())]
}

/// The other gNB says where it wants the packets.
fn to_there() -> XnUAddressIndication {
    XnUAddressIndication {
        target_id: UeXnapId(40),
        source_id: UeXnapId(1),
        sessions: vec![AddressForSession {
            session: session(5),
            forwarding: Some(Forwarding {
                flows: vec![Qfi::new(1).unwrap()],
                downlink: Some(Tunnel {
                    address: TunnelAddress::V4([192, 0, 2, 2].into()),
                    teid: Teid(77),
                }),
            }),
        }],
    }
}

fn done() -> UeContextRelease {
    UeContextRelease {
        source_id: UeXnapId(1),
        target_id: UeXnapId(40),
    }
}

fn is_forwarded(did: &Did) -> bool {
    match did {
        Did::Forwarded(OTHER_GNB, datagram) => {
            Packet::decode(&datagram.octets).unwrap().teid == Teid(77)
        }
        _ => false,
    }
}

const fn lost() -> Did {
    Did::Reported(Event::PacketDropped(DropReason::BetweenGnbs))
}

#[test]
fn a_phone_that_rests_goes_to_another_gnb() {
    let mut bench = resting();
    bench.send(common::UPF, from_upf(1));
    let did = xn::xn(&mut bench, OTHER_GNB, wants());
    let [
        Did::ToGnb(OTHER_GNB, xnap::Message::RetrieveUeContextResponse(answer)),
        event,
    ] = &did[..]
    else {
        panic!("{did:?}");
    };
    assert_eq!(event, &gone());
    assert_eq!(
        (answer.target_id, answer.source_id),
        (UeXnapId(40), UeXnapId(1))
    );
    let there = TargetCell::new(2, 632_628).unwrap();
    let key = key::KGnb::from_bytes(FIRST_KEY).for_target(there);
    let context = &answer.context.0;
    assert_eq!(context.key.as_bytes(), key.as_bytes());
    assert_eq!(context.amf_ue_id, amf_id(7));
    assert_eq!(context.sessions.len(), 1);
    assert_eq!(context.slice_rates, slice_rates());
    bench.save_and_load();
    // Until the other gNB says where it wants them, packets wait.
    assert_eq!(bench.send(common::UPF, from_upf(1)), []);
    // Only the right gNB can say that, about the right phone.
    let did = xn::xn(&mut bench, THIRD_GNB, to_there());
    assert_eq!(did, [unexpected(THIRD_GNB)]);
    let mut wrong = to_there();
    wrong.target_id = UeXnapId(41);
    let did = xn::xn(&mut bench, OTHER_GNB, wrong);
    assert_eq!(did, [unexpected(OTHER_GNB)]);
    let did = xn::xn(&mut bench, OTHER_GNB, to_there());
    assert!(did.len() == 2 && did.iter().all(is_forwarded), "{did:?}");
    let did = xn::xn(&mut bench, OTHER_GNB, to_there());
    assert_eq!(did, [unexpected(OTHER_GNB)]);
    let did = bench.send(common::UPF, from_upf(1));
    assert!(did.len() == 1 && is_forwarded(&did[0]), "{did:?}");
    let did = xn::xn(&mut bench, OTHER_GNB, done());
    let released = Event::PhoneReleased {
        phone: PHONE,
        ran_ue_id: HERE,
        reason: ReleaseReason::HandedOver,
    };
    assert_eq!(did, [Did::Reported(released)]);
    let not_ended = Did::Reported(Event::TunnelNotEnded(Teid(1)));
    assert_eq!(bench.run_until(after(10_000)), [not_ended]);
}

#[test]
fn only_a_phone_that_rests_and_proves_who_it_is_goes() {
    let with = |change: &dyn Fn(&mut RetrieveUeContextRequest)| {
        let mut request = wants();
        change(&mut request);
        request
    };
    let other = InactiveRnti::new(1, 1);
    let of_other_gnb = InactiveRnti::new(3, 0);
    for request in [
        with(&|it| it.code.0[1] ^= 1),
        // The code is right for that cell, but it belongs to another gNB.
        with(&|it| (it.cell, it.code) = (AnyCell(cell(3)), code_for(rnti(), 3))),
        with(&|it| (it.phone.identity, it.code) = (other, code_for(other, 2))),
        with(&|it| (it.phone.identity, it.code) = (of_other_gnb, code_for(of_other_gnb, 2))),
    ] {
        let mut bench = resting();
        assert_eq!(xn::xn(&mut bench, OTHER_GNB, request), refused());
        // It still rests here.
        assert_eq!(xn::xn(&mut bench, OTHER_GNB, wants()).len(), 2);
        // Once.
        assert_eq!(xn::xn(&mut bench, OTHER_GNB, wants()), refused());
    }
    let mut awake = with_session();
    assert_eq!(xn::xn(&mut awake, OTHER_GNB, wants()), refused());
    // Its only session is gone.
    let mut bench = resting();
    bench.send(common::UPF, unknown_tunnel());
    assert_eq!(xn::xn(&mut bench, OTHER_GNB, wants()), refused());
}

/// They cannot reach the phone here any more, and the core and the operator hear that.
#[test]
fn what_else_waited_is_answered() {
    let mut bench = resting();
    bench.amf(downlink_nas(7, 0));
    let command = Command::HandOver {
        phone: PHONE,
        to: OTHER_GNB,
        hears: true,
    };
    bench.send(GNB, Message::Command(command));
    let did = xn::xn(&mut bench, OTHER_GNB, wants());
    let not_started = Event::HandoverNotStarted {
        phone: PHONE,
        to: OTHER_GNB,
        why: WhyNoHandover::Busy,
    };
    assert_eq!(did.len(), 4, "{did:?}");
    assert_eq!(did[1], gone());
    assert!(
        matches!(
            did[2],
            Did::ToAmf(ngap::Message::NasNonDeliveryIndication(_))
        ),
        "{did:?}"
    );
    assert_eq!(did[3], Did::Reported(not_started));
}

/// Our choice, the same as while the phone rests.
#[test]
fn only_so_many_packets_follow() {
    let mut bench = resting();
    xn::xn(&mut bench, OTHER_GNB, wants());
    for _ in 0..32 {
        assert_eq!(bench.send(common::UPF, from_upf(1)), []);
    }
    assert_eq!(bench.send(common::UPF, from_upf(1)), [lost()]);
    let did = xn::xn(&mut bench, OTHER_GNB, to_there());
    assert_eq!(did.iter().filter(|did| is_forwarded(did)).count(), 32);
}

/// The other gNB did not say where it wants them.
#[test]
fn packets_of_a_phone_that_is_gone_are_lost() {
    let command = || {
        ngap::Message::from(UeContextReleaseCommand {
            ue_ids: UeNgapIds::Pair {
                amf: amf_id(7),
                ran: HERE,
            },
            cause: Some(ngap::Cause::Nas(ngap::CauseNas::NormalRelease)),
        })
    };
    for way in 0..3 {
        let mut bench = resting();
        xn::xn(&mut bench, OTHER_GNB, wants());
        bench.send(common::UPF, from_upf(1));
        let did = match way {
            0 => xn::xn(&mut bench, OTHER_GNB, done()),
            1 => bench.amf(command()),
            _ => bench.run_until(after(60)),
        };
        assert!(did.contains(&lost()), "{did:?}");
        assert_eq!(bench.gnb().known_phones(), 0);
        // There is nothing to cancel at the other gNB.
        let cancels = |did: &Did| matches!(did, Did::ToGnb(..));
        assert!(!did.iter().any(cancels), "{did:?}");
    }
}

fn page(gnbs: &[u32], drx: PagingDrx) -> RanPaging {
    let identity: STmsi = "004100000001".parse().unwrap();
    RanPaging {
        index: identity.into(),
        phone: Some(CalledPhone(rnti())),
        drx: Some(drx),
        area: CalledArea {
            plmn: config().plmn,
            cells: gnbs.iter().map(|gnb| cell(*gnb)).collect(),
        },
    }
}

/// TS 38.423 §8.2.5.2.
#[test]
fn a_phone_is_called_where_it_can_be() {
    let called = |did: Vec<Did>| -> Vec<Did> {
        let is_page = |did: &Did| matches!(did, Did::ToGnb(..));
        did.into_iter().filter(is_page).collect()
    };
    let to = |gnb, page: RanPaging| Did::ToGnb(gnb, page.into());
    let mut slow = assistance(&AREAS);
    slow.drx = Some(PagingDrx::V256);
    for (assistance, drx) in [
        (assistance(&AREAS), PagingDrx::V128),
        (slow, PagingDrx::V256),
    ] {
        let (mut bench, neighbors) = resting_with(connected_as(restful()), assistance);
        assert_eq!(neighbors, [OTHER_GNB, THIRD_GNB]);
        let page = page(&[1, 2, 3], drx);
        let both = [to(OTHER_GNB, page.clone()), to(THIRD_GNB, page)];
        assert_eq!(called(bench.send(common::UPF, from_upf(1))), both);
        // And again if it does not come.
        assert_eq!(called(bench.run_until(after(6))), both);
    }
    // The phone is not registered where the others are.
    let (mut bench, neighbors) =
        resting_with(connected_as(restful()), self::assistance(&AREAS[..1]));
    assert_eq!(neighbors, []);
    assert_eq!(called(bench.send(common::UPF, from_upf(1))), []);
    // Nobody could ask them.
    let mut alone = common::xn::alone_as(restful());
    xn::connect_over_xn(&mut alone, OTHER_GNB);
    let (_, neighbors) = resting_with(alone, self::assistance(&AREAS));
    assert_eq!(neighbors, [OTHER_GNB]);
}

/// The key comes from the AMF if this gNB has one of it (TS 33.501 §6.8.2.1.3).
#[test]
fn a_phone_learns_which_key_comes_next() {
    let mut bench = connected_as(restful());
    bench = xn::arrived_at(bench);
    let mut switched = switched();
    switched.assistance = Some(assistance(&AREAS));
    bench.amf(switched);
    let did = bench.run_until(after(10));
    let count = did.iter().find_map(|did| match did {
        Did::ToPhone(PHONE, Downlink::Rest { chaining_count, .. }) => Some(chaining_count.get()),
        _ => None,
    });
    assert_eq!(count, Some(3));
    let before = *handover_request().context.key.as_bytes();
    let before = key::KGnb::from_bytes(before);
    let mut request = wants();
    request.code = ResumeCode(*rrc::resume_code(&before, 1, cell(2), rnti()).as_bytes());
    let did = xn::xn(&mut bench, OTHER_GNB, request);
    let Did::ToGnb(_, xnap::Message::RetrieveUeContextResponse(answer)) = &did[0] else {
        panic!("{did:?}");
    };
    let there = TargetCell::new(2, 632_628).unwrap();
    let key = key::NextHop::from_bytes(NEXT_HOP).for_target(there);
    assert_eq!(answer.context.0.key.as_bytes(), key.as_bytes());
    assert_eq!(answer.context.0.chaining_count.get(), 3);
}

/// Phones of other gNBs, which rest in this cell.
#[test]
fn a_visitor_is_called() {
    let mut bench = connected();
    let listen = Uplink::ListenForCall(rnti());
    assert_eq!(bench.phone(PHONE, listen.clone()), []);
    bench.phone(OTHER_PHONE, Uplink::ListenForCall(rested(6)));
    bench.save_and_load();
    let called = [
        Did::ToPhone(PHONE, Downlink::CallResting(rnti())),
        Did::Reported(Event::RestingPhoneCalled { phone: PHONE }),
    ];
    let here = page(&[2, 1], PagingDrx::V128);
    let did = xn::xn(&mut bench, OTHER_GNB, here.clone());
    assert_eq!(did, called);
    // Not in this cell, or in one with the same number in another network.
    let elsewhere = page(&[2, 3], PagingDrx::V128);
    assert_eq!(xn::xn(&mut bench, OTHER_GNB, elsewhere), []);
    let mut abroad = here.clone();
    abroad.area.plmn = "999-71".parse().unwrap();
    assert_eq!(xn::xn(&mut bench, OTHER_GNB, abroad), []);
    // It still listens after the gNB has crashed.
    let mut after_crash = xn::restarted(&bench);
    let did = xn::xn(&mut after_crash, OTHER_GNB, here.clone());
    assert_eq!(did, called);
    bench.phone(PHONE, Uplink::StopListeningForCall(rnti()));
    assert_eq!(xn::xn(&mut bench, OTHER_GNB, here), []);
}
