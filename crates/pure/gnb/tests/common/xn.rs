//! A gNB that is connected to two others over Xn, and phones that go there or come from there.

#![allow(
    clippy::allow_attributes,
    clippy::unwrap_used,
    dead_code,
    reason = "not every test uses everything"
)]

use core::time::Duration;

use super::{
    Bench, Did, GNB, OTHER_GNB, PHONE, THIRD_GNB, amf_id, arrive_with, config, connect,
    downlink_nas, good, handover_request, neighbor, session, set_up, setup_response, wanted,
};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{
        self, InitialContextSetupRequest, KGnb, PathSwitchRequest, PathSwitchRequestAcknowledge,
        PathSwitchTransfer, PathSwitchedTransfer, PlmnSupport, RanUeNgapId, SecurityContext,
        SessionItem, SupportedTa, Transfer, Tunnel, TunnelAddress, UeSecurityCapabilities,
        UserLocation,
    },
    rrc,
    session::{Ambr, BitRate, SliceRate, SliceRates},
    traffic::{IpPacket, TunnelDatagram},
    xnap::{
        self, AdmittedSession, Algorithms, AmfRegion, Bearers, Cause, CauseRadioNetwork,
        Forwarding, HandoverRequestAcknowledge, SNodeAdditionRequest, Sender, SessionToAdd,
        SessionToSetUp, TrackingAreas, UeContextRelease, UeXnapId, XnSetupResponse,
    },
};
use rusty_core_crypto::key;
use rusty_core_gnb::{Cell, Config, Downlink, Event, Gnb, Message, Neighbor, Uplink};
use rusty_core_node::{Node as _, NodeId, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{GnbId, Qfi, Tai, Teid};

pub(crate) const HERE: RanUeNgapId = RanUeNgapId(0);
pub(crate) const BETTER: Uplink = Uplink::HearsBetter(OTHER_GNB);
/// The number that the other gNB gives the phone.
pub(crate) const THERE: UeXnapId = UeXnapId(40);
/// The tunnel for packets from the old gNB of a phone that comes here.
pub(crate) const FROM_GNB: Teid = Teid(2);
pub(crate) const FIRST_KEY: [u8; 32] = [0xAB; 32];
pub(crate) const NEXT_HOP: [u8; 32] = [0xCD; 32];
pub(crate) const CAPABILITIES: UeSecurityCapabilities = UeSecurityCapabilities {
    nr_encryption: 0xC000,
    nr_integrity: 0xC000,
    eutra_encryption: 0,
    eutra_integrity: 0,
};

pub(crate) fn after(seconds: u64) -> Time {
    Time::ZERO.after(Duration::from_secs(seconds))
}

pub(crate) const fn radio(cause: CauseRadioNetwork) -> Cause {
    Cause::RadioNetwork(cause)
}

/// Another gNB, the second or third in the network.
pub(crate) fn other(number: u16) -> Neighbor {
    Neighbor {
        id: GnbId::new(number.into(), 24).unwrap(),
        cell: Cell {
            pci: number,
            arfcn: 632_628,
        },
        has_xn: true,
        ..neighbor()
    }
}

/// This gNB is connected to two others and to the AMF.
pub(crate) fn connected() -> Bench {
    connected_with(None)
}

pub(crate) fn connected_with(inactivity_timer: Option<Duration>) -> Bench {
    connected_as(Config {
        inactivity_timer,
        ..config()
    })
}

pub(crate) fn connected_as(config: Config) -> Bench {
    let mut bench = start(gnb(config));
    for node in [OTHER_GNB, THIRD_GNB] {
        connect_over_xn(&mut bench, node);
    }
    bench
}

/// The numbers of the two others end alike.
pub(crate) fn with_similar_neighbors(is_third_connected: bool) -> Bench {
    let number = 0x10_0002;
    let third = Neighbor {
        id: GnbId::new(number, 24).unwrap(),
        ..other(3)
    };
    let config = Config {
        neighbors: [(OTHER_GNB, other(2)), (THIRD_GNB, third)].into(),
        ..config()
    };
    let mut bench = start(Gnb::new(config).unwrap());
    connect_over_xn(&mut bench, OTHER_GNB);
    if is_third_connected {
        connect_as(number, &mut bench, THIRD_GNB);
    }
    bench
}

/// The other gNBs have not answered yet.
pub(crate) fn not_connected(inactivity_timer: Option<Duration>) -> Bench {
    start(gnb(Config {
        inactivity_timer,
        ..config()
    }))
}

pub(crate) fn alone_as(config: Config) -> Bench {
    start(gnb(config))
}

fn gnb(config: Config) -> Gnb {
    let config = Config {
        neighbors: [(OTHER_GNB, other(2)), (THIRD_GNB, other(3))].into(),
        ..config
    };
    Gnb::new(config).unwrap()
}

fn start(gnb: Gnb) -> Bench {
    let mut sim = Sim::new(1);
    sim.insert(GNB, gnb, Time::ZERO).unwrap();
    let mut bench = Bench(sim);
    bench.run_until(Time::ZERO);
    bench.amf(setup_response());
    bench
}

/// The gNB has crashed and started again, and everybody is connected to it again.
pub(crate) fn restarted(before: &Bench) -> Bench {
    let mut gnb = gnb(config());
    gnb.restart_after(before.gnb());
    let mut bench = start(gnb);
    for node in [OTHER_GNB, THIRD_GNB] {
        connect_over_xn(&mut bench, node);
    }
    bench.save_and_load();
    bench
}

pub(crate) fn connect_over_xn(bench: &mut Bench, node: NodeId) {
    connect_as(if node == OTHER_GNB { 2 } else { 3 }, bench, node);
}

fn connect_as(number: u32, bench: &mut Bench, node: NodeId) {
    let (gnb, tracking_areas, amf_regions) = about(number);
    let response = XnSetupResponse {
        gnb,
        tracking_areas,
        diagnostics: None,
        amf_regions: Some(amf_regions),
    };
    xn(bench, node, response);
    assert!(bench.gnb().has_xn_with(node));
}

pub(crate) fn about(number: u32) -> (Sender, TrackingAreas, Vec<AmfRegion>) {
    let config = config();
    let gnb = Sender(ngap::GlobalGnbId {
        plmn: config.plmn,
        gnb: GnbId::new(number, 24).unwrap(),
    });
    let plmns = vec![PlmnSupport {
        plmn: config.plmn,
        slices: config.slices,
    }];
    let area = SupportedTa {
        tac: config.tracking_area,
        plmns,
    };
    let region = AmfRegion {
        plmn: config.plmn,
        region: 1,
    };
    (gnb, TrackingAreas(vec![area]), vec![region])
}

pub(crate) fn xn(bench: &mut Bench, from: NodeId, message: impl Into<xnap::Message>) -> Vec<Did> {
    let octets = message.into().encode().unwrap();
    bench.send(from, Message::Xn(octets))
}

/// The gNB has a phone with a key, without a session.
pub(crate) fn with_key(bench: Bench) -> Bench {
    with_key_at(bench, HERE)
}

/// The gNB gives the phone this number.
pub(crate) fn with_key_at(mut bench: Bench, ran_ue_id: RanUeNgapId) -> Bench {
    bench.phone(PHONE, connect());
    with_context_at(bench, ran_ue_id)
}

/// The same for a phone that has connected.
pub(crate) fn with_context(bench: Bench) -> Bench {
    with_context_at(bench, HERE)
}

/// What the phone may use in its slice.
pub(crate) fn slice_rates() -> Option<SliceRates> {
    let rate = |rate| BitRate::new(rate).unwrap();
    SliceRates::new([SliceRate {
        slice: "1".parse().unwrap(),
        most: Ambr {
            downlink: rate(800_000),
            uplink: rate(400_000),
        },
    }])
}

fn with_context_at(mut bench: Bench, ran_ue_id: RanUeNgapId) -> Bench {
    bench.amf(downlink_nas(7, ran_ue_id.0));
    bench.amf(InitialContextSetupRequest {
        assistance: None,
        reports: None,
        amf_ue_id: amf_id(7),
        ran_ue_id,
        guami: "999-70-010041".parse().unwrap(),
        allowed_slices: config().slices,
        security_capabilities: CAPABILITIES,
        key: KGnb::from_bytes(FIRST_KEY),
        nas: None,
        slice_rates: slice_rates(),
    });
    bench
}

pub(crate) fn with_session() -> Bench {
    with_session_on(connected())
}

pub(crate) fn with_session_on(bench: Bench) -> Bench {
    let mut bench = with_key(bench);
    bench.amf(set_up(vec![good(5)]));
    bench
}

pub(crate) const fn unexpected(from: NodeId) -> Did {
    Did::Reported(Event::Unexpected { from })
}

/// What the phone has to be told to go to the other gNB.
pub(crate) fn for_phone(identity: u16) -> rrc::HandoverCommand {
    rrc::HandoverCommand {
        identity,
        chaining_count: 0.try_into().unwrap(),
        has_new_key: false,
    }
}

pub(crate) fn command(identity: u16) -> Transfer {
    Transfer(for_phone(identity).encode().to_vec())
}

/// The phone comes with the key of [`handover_request`].
pub(crate) fn arrive(identity: u16) -> Uplink {
    let key = handover_request().context.key;
    arrive_with(identity, &key::KGnb::from_bytes(*key.as_bytes()))
}

pub(crate) fn ready(source_id: u32) -> HandoverRequestAcknowledge {
    HandoverRequestAcknowledge {
        source_id: UeXnapId(source_id),
        target_id: THERE,
        admitted: Some(vec![AdmittedSession {
            session: session(5),
            flows: vec![Qfi::new(1).unwrap()],
            failed_flows: Vec::new(),
            forwarding: None,
        }]),
        not_admitted: None,
        container: Some(command(9)),
        diagnostics: None,
    }
}

/// The phone was told to go. Its try has the number 1.
pub(crate) fn sent_away() -> Bench {
    sent_away_from(with_session())
}

pub(crate) fn sent_away_from(mut bench: Bench) -> Bench {
    bench.phone(PHONE, BETTER);
    let done = xn(&mut bench, OTHER_GNB, ready(1));
    let (phone, to) = (PHONE, OTHER_GNB);
    assert_eq!(
        done,
        [
            Did::ToPhone(
                PHONE,
                Downlink::HandOver {
                    to,
                    command: for_phone(9),
                    without: vec![]
                }
            ),
            Did::Reported(Event::PhoneSentAway { phone, to }),
        ]
    );
    bench
}

/// The answer of a gNB to [`handover_request`], and the identity that the phone has to show.
pub(crate) fn accept(bench: &mut Bench) -> u16 {
    let done = xn(bench, OTHER_GNB, handover_request());
    let [
        Did::ToGnb(OTHER_GNB, xnap::Message::HandoverRequestAcknowledge(answer)),
        report,
    ] = &done[..]
    else {
        panic!("{done:?}");
    };
    let (source_id, target_id) = (UeXnapId(9), UeXnapId(0));
    let container = answer.container.clone();
    let mut expected = HandoverRequestAcknowledge {
        source_id,
        target_id,
        container: container.clone(),
        ..ready(9)
    };
    expected.admitted.as_mut().unwrap()[0].forwarding = Some(Forwarding {
        flows: vec![Qfi::new(1).unwrap()],
        downlink: Some(Tunnel {
            address: TunnelAddress::V4(config().n3_address),
            teid: FROM_GNB,
        }),
    });
    assert_eq!(answer, &expected);
    assert_eq!(
        report,
        &Did::Reported(Event::PhoneExpected { ran_ue_id: HERE })
    );
    let command = rrc::HandoverCommand::decode(&container.unwrap().0).unwrap();
    assert!(!command.has_new_key);
    command.identity
}

pub(crate) fn switch_request() -> Did {
    let config = config();
    let transfer = PathSwitchTransfer {
        security: None,
        downlink: Tunnel {
            address: TunnelAddress::V4(config.n3_address),
            teid: Teid(1),
        },
        flows: vec![Qfi::new(1).unwrap()],
    };
    let request = PathSwitchRequest {
        ran_ue_id: HERE,
        amf_ue_id: amf_id(7),
        location: Some(UserLocation {
            cell_plmn: config.plmn,
            cell: handover_request().target.cell,
            tai: Tai {
                plmn: config.plmn,
                tac: config.tracking_area,
            },
            time_stamp: None,
        }),
        security_capabilities: Some(CAPABILITIES),
        sessions: vec![SessionItem {
            session: session(5),
            transfer: transfer.encode().unwrap(),
        }],
        failed: None,
    };
    Did::ToAmf(request.into())
}

pub(crate) fn switched() -> PathSwitchRequestAcknowledge {
    let transfer = PathSwitchedTransfer {
        security: None,
        uplink: None,
    };
    PathSwitchRequestAcknowledge {
        assistance: None,
        reports: None,
        amf_ue_id: amf_id(7),
        ran_ue_id: HERE,
        security_capabilities: None,
        security_context: SecurityContext {
            chaining_count: 3.try_into().unwrap(),
            next_hop: KGnb::from_bytes(NEXT_HOP),
        },
        has_new_key: false,
        switched: Some(vec![SessionItem {
            session: session(5),
            transfer: transfer.encode().unwrap(),
        }]),
        released: None,
        allowed_slices: config().slices,
        diagnostics: None,
    }
}

/// The phone has arrived from the other gNB, and the AMF was asked.
pub(crate) fn arrived() -> Bench {
    arrived_at(connected())
}

pub(crate) fn arrived_at(mut bench: Bench) -> Bench {
    let identity = accept(&mut bench);
    bench.save_and_load();
    let (phone, session) = (PHONE, session(5));
    assert_eq!(
        bench.phone(PHONE, arrive(identity)),
        [
            Did::ToPhone(PHONE, Downlink::Arrived),
            switch_request(),
            Did::Reported(Event::PhoneArrived {
                phone,
                ran_ue_id: HERE
            }),
            Did::Reported(Event::SessionSetUp {
                protected: None,
                wanted: None,
                phone,
                session
            }),
        ]
    );
    bench.save_and_load();
    bench
}

pub(crate) fn is_switched() -> [Did; 2] {
    let release = UeContextRelease {
        source_id: UeXnapId(9),
        target_id: UeXnapId(0),
    };
    [
        Did::ToGnb(OTHER_GNB, release.into()),
        Did::Reported(Event::PathSwitched { phone: PHONE }),
    ]
}

pub(crate) const fn done_there(source_id: u32) -> UeContextRelease {
    UeContextRelease {
        source_id: UeXnapId(source_id),
        target_id: THERE,
    }
}

pub(crate) const GUEST_KEY: [u8; 32] = [0x11; 32];

/// A session that this gNB can take for a phone of another one.
pub(crate) fn guest_session(number: u8) -> SessionToAdd {
    let wanted = wanted();
    SessionToAdd(SessionToSetUp {
        security: wanted.security,
        session: session(number),
        slice: config().slices[0],
        ambr: wanted.ambr,
        uplink: wanted.uplink,
        session_type: wanted.session_type,
        flows: wanted.flows,
        forwarding: vec![],
    })
}

/// Another gNB wants this one to serve a phone too.
pub(crate) fn guest_request(sessions: Vec<SessionToAdd>) -> SNodeAdditionRequest {
    SNodeAdditionRequest {
        first_id: UeXnapId(9),
        algorithms: Algorithms(CAPABILITIES),
        key: KGnb::from_bytes(GUEST_KEY),
        ambr: Ambr {
            downlink: BitRate::MAX,
            uplink: BitRate::MAX,
        },
        sessions,
        container: Transfer(rrc::SECOND_GNB_REQUEST.to_vec()),
        bearers: Bearers(vec![1]),
    }
}

pub(crate) fn packet() -> IpPacket {
    IpPacket {
        octets: b"packet".to_vec(),
        stands_for: None,
        departure: None,
    }
}

/// A packet of a phone in this session.
pub(crate) fn from_phone(number: u8) -> Uplink {
    Uplink::Data {
        session: session(number),
        flow: Qfi::new(1).unwrap(),
        packet: packet(),
    }
}

/// A packet of the UPF in this tunnel.
pub(crate) fn from_upf(tunnel: u32) -> Message {
    let container = gtpu::Downlink::new(Qfi::new(1).unwrap());
    let packet = Packet {
        teid: Teid(tunnel),
        sequence: None,
        container: Some(PduSessionContainer::Downlink(container)),
        message: gtpu::Message::Data(b"packet"),
    };
    Message::N3(TunnelDatagram::new(packet.encode().unwrap()))
}

/// The UPF does not know the tunnel of [`wanted`] any more.
pub(crate) fn unknown_tunnel() -> Message {
    let packet = Packet {
        teid: Teid(0),
        sequence: Some(0),
        container: None,
        message: gtpu::Message::ErrorIndication {
            teid: wanted().uplink.teid,
            address: [192, 0, 2, 100].into(),
        },
    };
    Message::N3(TunnelDatagram::new(packet.encode().unwrap()))
}

/// The same packet for the phone.
pub(crate) fn for_the_phone(number: u8) -> Did {
    let downlink = Downlink::Data {
        session: session(number),
        flow: Qfi::new(1).unwrap(),
        packet: packet(),
    };
    Did::ToPhone(PHONE, downlink)
}

/// The AMF wants this gNB to take over a phone.
pub(crate) fn request_of_amf(sessions: Vec<ngap::SessionToTakeOver>) -> ngap::HandoverRequest {
    let over_xn = handover_request();
    let container = ngap::SourceContainer {
        rrc: ngap::NasPdu(rrc::handover_preparation(true).to_vec()),
        sessions: vec![],
        target: over_xn.target,
        history: over_xn.history.unwrap().0,
    };
    ngap::HandoverRequest {
        assistance: None,
        reports: None,
        amf_ue_id: amf_id(7),
        handover_type: ngap::HandoverType::Within5g,
        cause: Some(ngap::Cause::RadioNetwork(
            ngap::CauseRadioNetwork::HandoverDesirableForRadioReason,
        )),
        ue_ambr: over_xn.context.ambr,
        security_capabilities: CAPABILITIES,
        security_context: SecurityContext {
            chaining_count: ngap::ChainingCount::default(),
            next_hop: KGnb::from_bytes(NEXT_HOP),
        },
        has_new_key: false,
        nas: None,
        sessions,
        allowed_slices: config().slices,
        container: container.encode().unwrap(),
        guami: over_xn.guami,
        slice_rates: None,
    }
}

/// The core sends the packets where the gNB wants them.
pub(crate) fn confirm_all(
    request: &ngap::PduSessionResourceModifyIndication,
) -> ngap::PduSessionResourceModifyConfirm {
    let modified = request.sessions.iter().map(|item| ngap::SessionItem {
        session: item.session,
        transfer: Transfer(vec![0]),
    });
    let modified: Vec<_> = modified.collect();
    ngap::PduSessionResourceModifyConfirm {
        amf_ue_id: request.amf_ue_id,
        ran_ue_id: request.ran_ue_id,
        modified: (!modified.is_empty()).then_some(modified),
        failed: None,
        diagnostics: None,
    }
}
