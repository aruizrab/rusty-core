//! A gNB on its own, and a way to say what the AMF and phones tell it.

#![allow(
    clippy::allow_attributes,
    clippy::unwrap_used,
    dead_code,
    reason = "not every test uses everything"
)]

pub(crate) mod xn;

use rusty_core_codec::{
    ngap::{
        self, AmfUeNgapId, Cause, CauseNas, CellIdentity, CellSize, GlobalCell, KGnb, NasPdu,
        PduSessionResourceReleaseCommand, PduSessionResourceSetupRequest, QosFlow, RanUeNgapId,
        ReleaseCommandTransfer, RrcEstablishmentCause, SessionItem, SessionToSetUp,
        SetupRequestTransfer, Transfer, Tunnel, TunnelAddress, UeSecurityCapabilities, VisitedCell,
    },
    rrc,
    session::{Ambr, Arp, ArpPriority, BitRate, FiveQi, FlowRates, Protected, SessionType},
    traffic::TunnelDatagram,
    xnap::{self, CauseRadioNetwork, HandoverRequest, History, UeContext},
};
use rusty_core_crypto::key;
use rusty_core_gnb::{
    Capacity, Cell, Config, Downlink, Event, Gnb, Message, Neighbor, Timer, Uplink,
};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{GnbId, PduSessionId, Qfi, Teid};

pub(crate) const AMF: NodeId = NodeId::new(0, 0);
pub(crate) const GNB: NodeId = NodeId::new(1, 0);
pub(crate) const PHONE: NodeId = NodeId::new(2, 0);
pub(crate) const OTHER_PHONE: NodeId = NodeId::new(2, 1);
pub(crate) const UPF: NodeId = NodeId::new(3, 0);

pub(crate) const OTHER_GNB: NodeId = NodeId::new(1, 1);
pub(crate) const THIRD_GNB: NodeId = NodeId::new(1, 2);

pub(crate) fn neighbor() -> Neighbor {
    Neighbor {
        plmn: "999-70".parse().expect("a valid network"),
        id: GnbId::new(2, 24).expect("a valid identity"),
        cell: Cell {
            pci: 2,
            arfcn: 632_628,
        },
        tracking_area: "000002".parse().expect("a valid area"),
        has_xn: false,
    }
}

/// What the gNB did, in order.
#[derive(Debug, PartialEq)]
pub(crate) enum Did {
    ToAmf(ngap::Message),
    ToPhone(NodeId, Downlink),
    ToUpf(TunnelDatagram),
    ToGnb(NodeId, xnap::Message),
    /// In a tunnel to another gNB, or about one.
    Forwarded(NodeId, TunnelDatagram),
    Reported(Event),
}

#[derive(Default)]
struct Recorder(Vec<Did>);

impl Observer<Gnb> for Recorder {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if event.node != GNB {
            return;
        }
        self.0.push(match event.kind {
            EventKind::Sent { to, message } => match message.with_keys() {
                Message::N2(octets) => {
                    assert_eq!(to, AMF);
                    Did::ToAmf(decode(octets))
                }
                Message::N3(datagram) => {
                    assert_eq!(to, UPF);
                    Did::ToUpf(datagram.clone())
                }
                Message::Downlink(downlink) => Did::ToPhone(to, downlink.clone()),
                Message::Xn(octets) => {
                    let received = xnap::Message::decode(octets).expect("a valid message");
                    Did::ToGnb(to, received.message)
                }
                Message::XnU(datagram) => Did::Forwarded(to, datagram.clone()),
                Message::N2Lost
                | Message::Uplink(_)
                | Message::NotSent(_)
                | Message::Command(_) => {
                    panic!("a gNB sent {message:?}")
                }
            },
            EventKind::Reported(event) => Did::Reported(event.clone()),
            _ => return,
        });
    }
}

pub(crate) fn decode(octets: &[u8]) -> ngap::Message {
    let received = ngap::Message::decode(octets).expect("a valid message");
    assert_eq!(received.ignored, None);
    received.message
}

pub(crate) fn config() -> Config {
    Config {
        rest_after: None,
        enforces_rates: false,
        protects: Protected {
            integrity: true,
            ciphering: true,
        },
        amf: AMF,
        amf_address: TunnelAddress::V4([192, 0, 2, 3].into()),
        cell: Cell {
            pci: 1,
            arfcn: 632_628,
        },
        name: "gnb-1".try_into().expect("a valid name"),
        id: GnbId::new(1, 24).expect("a valid identity"),
        plmn: "999-70".parse().expect("a valid network"),
        tracking_area: "000001".parse().expect("a valid area"),
        slices: vec!["1".parse().expect("a valid slice")],
        n3_address: [192, 0, 2, 1].into(),
        upfs: [([192, 0, 2, 100].into(), UPF)].into(),
        inactivity_timer: None,
        most_phones: None,
        capacity: Capacity::default(),
        neighbors: [(OTHER_GNB, neighbor()), (THIRD_GNB, neighbor())].into(),
    }
}

/// A simulation in which only the gNB exists. The test plays everyone else.
pub(crate) struct Bench(pub Sim<Gnb>);

impl Bench {
    /// A gNB that has not started.
    pub(crate) fn new() -> Self {
        Self::with(config())
    }

    pub(crate) fn with(config: Config) -> Self {
        let mut sim = Sim::new(1);
        let gnb = Gnb::new(config).expect("a valid configuration");
        sim.insert(GNB, gnb, Time::ZERO).expect("the only node");
        Self(sim)
    }

    /// A gNB that the AMF accepted.
    pub(crate) fn ready() -> Self {
        Self::ready_with(config())
    }

    pub(crate) fn ready_with(config: Config) -> Self {
        let mut bench = Self::with(config);
        bench.run_until(Time::ZERO);
        bench.amf(setup_response());
        assert!(bench.gnb().is_ready());
        bench
    }

    /// A gNB with a phone that both sides have a number for.
    pub(crate) fn with_phone(amf_id: u64) -> Self {
        Self::with_phone_and(amf_id, config())
    }

    pub(crate) fn with_phone_and(amf_id: u64, config: Config) -> Self {
        let mut bench = Self::ready_with(config);
        bench.phone(PHONE, connect());
        bench.amf(downlink_nas(amf_id, 0));
        bench
    }

    pub(crate) fn gnb(&self) -> &Gnb {
        self.0.node(GNB).expect("the gNB exists")
    }

    pub(crate) fn run_until(&mut self, end: Time) -> Vec<Did> {
        let mut recorder = Recorder::default();
        self.0.run_until(end, &mut recorder);
        recorder.0
    }

    /// Goes on from a saved copy.
    pub(crate) fn save_and_load(&mut self) {
        let saved = serde_json::to_string(&self.0).expect("can be saved");
        self.0 = serde_json::from_str(&saved).expect("can be read");
    }

    pub(crate) fn send(&mut self, from: NodeId, message: Message) -> Vec<Did> {
        self.0.send(from, GNB, message, &mut ());
        self.run_until(self.0.now())
    }

    pub(crate) fn amf(&mut self, message: impl Into<ngap::Message>) -> Vec<Did> {
        let octets = message.into().encode().expect("a valid message");
        self.send(AMF, Message::N2(octets))
    }

    pub(crate) fn phone(&mut self, phone: NodeId, uplink: Uplink) -> Vec<Did> {
        self.send(phone, Message::Uplink(uplink))
    }
}

pub(crate) fn nas(octet: u8) -> NasPdu {
    NasPdu(vec![0x7E, 0, octet])
}

pub(crate) fn amf_id(id: u64) -> AmfUeNgapId {
    id.try_into().expect("a number of 40 bits")
}

pub(crate) fn connect() -> Uplink {
    Uplink::Connect {
        cause: RrcEstablishmentCause::MoSignalling,
        s_tmsi: Some("004100000001".parse().expect("a valid identity")),
        nas: nas(0x41),
        attempt: None,
        can_use_two: true,
    }
}

pub(crate) fn setup_response() -> ngap::NgSetupResponse {
    let plmn = config().plmn;
    ngap::NgSetupResponse {
        name: "amf-1".try_into().expect("a valid name"),
        served_guamis: vec![ngap::ServedGuami {
            guami: "999-70-010041".parse().expect("a valid identity"),
            backup_amf: None,
        }],
        relative_capacity: Some(255),
        plmns: vec![ngap::PlmnSupport {
            plmn,
            slices: config().slices,
        }],
        diagnostics: None,
    }
}

pub(crate) fn downlink_nas(amf: u64, ran: u32) -> ngap::DownlinkNasTransport {
    ngap::DownlinkNasTransport {
        amf_ue_id: amf_id(amf),
        ran_ue_id: ran.into(),
        nas: nas(0x56),
        allowed_slices: None,
    }
}

pub(crate) fn session(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}

pub(crate) fn flow(id: u8, five_qi: u8) -> QosFlow {
    QosFlow {
        priority: None,
        id: Qfi::new(id).unwrap(),
        five_qi: FiveQi::new(five_qi).unwrap(),
        rates: None,
        notifies: false,
        arp: Arp {
            priority: ArpPriority::new(8).unwrap(),
            may_preempt: false,
            preemptable: true,
        },
    }
}

/// A flow that says how much it needs.
pub(crate) fn guaranteed(id: u8, five_qi: u8) -> QosFlow {
    let rate = |rate| BitRate::new(rate).unwrap();
    QosFlow {
        rates: Some(FlowRates {
            guaranteed_downlink: rate(1),
            guaranteed_uplink: rate(2),
            maximum_downlink: rate(3),
            maximum_uplink: rate(4),
        }),
        ..flow(id, five_qi)
    }
}

/// The tunnel end in the UPF.
pub(crate) fn uplink() -> Tunnel {
    Tunnel {
        address: TunnelAddress::V4([192, 0, 2, 100].into()),
        teid: Teid(500),
    }
}

pub(crate) fn wanted() -> SetupRequestTransfer {
    let rate = BitRate::new(1_000_000).unwrap();
    SetupRequestTransfer {
        security: None,
        ambr: Some(Ambr {
            downlink: rate,
            uplink: rate,
        }),
        uplink: uplink(),
        session_type: SessionType::Ipv4,
        flows: vec![flow(1, 9)],
    }
}

pub(crate) fn item(number: u8, transfer: Transfer) -> SessionToSetUp {
    SessionToSetUp {
        session: session(number),
        nas: Some(nas(number)),
        slice: "1".parse().unwrap(),
        transfer,
    }
}

pub(crate) fn good(number: u8) -> SessionToSetUp {
    item(number, wanted().encode().unwrap())
}

pub(crate) fn set_up(sessions: Vec<SessionToSetUp>) -> PduSessionResourceSetupRequest {
    PduSessionResourceSetupRequest {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        nas: None,
        sessions,
        ue_ambr: None,
    }
}

pub(crate) fn release(numbers: &[u8]) -> PduSessionResourceReleaseCommand {
    let cause = Cause::Nas(CauseNas::NormalRelease);
    let transfer = ReleaseCommandTransfer { cause }.encode().unwrap();
    let item = |number: &u8| SessionItem {
        session: session(*number),
        transfer: transfer.clone(),
    };
    PduSessionResourceReleaseCommand {
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        nas: Some(nas(0xD3)),
        sessions: numbers.iter().map(item).collect(),
    }
}

/// Another gNB asks this one to take over a phone with session 5.
pub(crate) fn handover_request() -> HandoverRequest {
    let SetupRequestTransfer {
        ambr,
        uplink,
        session_type,
        flows,
        security,
    } = wanted();
    let algorithms = 0xC000;
    HandoverRequest {
        source_id: xnap::UeXnapId(9),
        cause: xnap::Cause::RadioNetwork(CauseRadioNetwork::HandoverDesirableForRadioReasons),
        target: GlobalCell {
            plmn: config().plmn,
            cell: CellIdentity::new(config().id, 1).unwrap(),
        },
        guami: "999-70-010041".parse().unwrap(),
        context: UeContext {
            amf_ue_id: amf_id(7),
            amf_address: TunnelAddress::V4([192, 0, 2, 3].into()),
            security_capabilities: UeSecurityCapabilities {
                nr_encryption: algorithms,
                nr_integrity: algorithms,
                eutra_encryption: 0,
                eutra_integrity: 0,
            },
            key: KGnb::from_bytes([0xAB; 32]),
            chaining_count: 0.try_into().unwrap(),
            ambr: ambr.unwrap(),
            sessions: vec![xnap::SessionToSetUp {
                security,
                session: session(5),
                slice: config().slices[0],
                ambr,
                uplink,
                session_type,
                flows,
                forwarding: vec![Qfi::new(1).unwrap()],
            }],
            rrc: Transfer(rrc::handover_preparation(true).to_vec()),
            slice_rates: None,
        },
        history: Some(History(vec![VisitedCell {
            cell: GlobalCell {
                plmn: config().plmn,
                cell: CellIdentity::new(config().id, 1).unwrap(),
            },
            size: CellSize::Large,
            seconds: 10,
        }])),
    }
}

/// The phone comes from another gNB, and has this key.
pub(crate) fn arrive_with(identity: u16, key: &key::KGnb) -> Uplink {
    Uplink::Arrive {
        identity,
        code: *rrc::arrival_code(key).as_bytes(),
        stays: false,
    }
}

/// Gives an element that the receiver must understand a number that nobody uses.
pub(crate) fn with_unknown_element(mut octets: Vec<u8>, id: u8) -> Vec<u8> {
    let at = octets.windows(3).position(|part| part == [0, id, 0]);
    let at = at.expect("the element is there and not optional");
    octets[at..at + 2].copy_from_slice(&[0x7F, 0xFF]);
    octets
}

/// Appends an element that nobody knows and whose sender wants to be told so.
pub(crate) fn with_ignored_element(message: impl Into<ngap::Message>) -> Message {
    let mut octets = message.into().encode().expect("a valid message");
    // Choice and procedure, criticality, length, extension bit, count, elements.
    assert!(octets[3] < 0x7B, "the length must fit in one octet");
    octets[3] += 5;
    octets[6] += 1;
    // Identifier 65000, criticality "notify", one octet of content.
    octets.extend([0xFD, 0xE8, 0x80, 1, 0]);
    Message::N2(octets)
}
