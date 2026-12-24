//! A gNB on its own, and a way to say what the AMF and phones tell it.

#![allow(
    clippy::allow_attributes,
    dead_code,
    reason = "not every test uses everything"
)]

use rusty_core_codec::ngap::{self, AmfUeNgapId, NasPdu, RrcEstablishmentCause};
use rusty_core_gnb::{Config, Downlink, Event, Gnb, Message, Timer, Uplink};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::GnbId;

pub(crate) const AMF: NodeId = NodeId::new(0, 0);
pub(crate) const GNB: NodeId = NodeId::new(1, 0);
pub(crate) const PHONE: NodeId = NodeId::new(2, 0);
pub(crate) const OTHER_PHONE: NodeId = NodeId::new(2, 1);

/// What the gNB did, in order.
#[derive(Debug, PartialEq)]
pub(crate) enum Did {
    ToAmf(ngap::Message),
    ToPhone(NodeId, Downlink),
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
                Message::Downlink(downlink) => Did::ToPhone(to, downlink.clone()),
                Message::Uplink(_) => panic!("a gNB sent {message:?}"),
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
        amf: AMF,
        name: "gnb-1".try_into().expect("a valid name"),
        id: GnbId::new(1, 24).expect("a valid identity"),
        plmn: "999-70".parse().expect("a valid network"),
        tracking_area: "000001".parse().expect("a valid area"),
        slices: vec!["1".parse().expect("a valid slice")],
        n3_address: [192, 0, 2, 1].into(),
    }
}

/// A simulation in which only the gNB exists. The test plays everyone else.
pub(crate) struct Bench(pub Sim<Gnb>);

impl Bench {
    /// A gNB that has not started.
    pub(crate) fn new() -> Self {
        let mut sim = Sim::new(1);
        let gnb = Gnb::new(config()).expect("a valid configuration");
        sim.insert(GNB, gnb, Time::ZERO).expect("the only node");
        Self(sim)
    }

    /// A gNB that the AMF accepted.
    pub(crate) fn ready() -> Self {
        let mut bench = Self::new();
        bench.run_until(Time::ZERO);
        bench.amf(setup_response());
        assert!(bench.gnb().is_ready());
        bench
    }

    /// A gNB with a phone that both sides have a number for.
    pub(crate) fn with_phone(amf_id: u64) -> Self {
        let mut bench = Self::ready();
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
