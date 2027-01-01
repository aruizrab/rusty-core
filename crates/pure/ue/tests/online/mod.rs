//! A phone with data sessions, and a way to play the SMF.
#![allow(
    clippy::allow_attributes,
    dead_code,
    reason = "every test file uses a part of it"
)]

use std::net::Ipv4Addr;

use rusty_core_codec::{
    nas::{
        DlNasTransport, NasContainer,
        sm::{
            self, Body, Direction, EstablishmentAccept, FlowDescription, Matches, PacketFilter,
            PduAddress, QosRule, Transaction,
        },
    },
    session::{Ambr, BitRate, FiveQi, SessionType, SscMode},
    traffic::IpPacket,
};
use rusty_core_types::{PduSessionId, Qfi};
use rusty_core_ue::{Command, Config, Downlink, Message};

use crate::common::{Bench, Did, USER, config};

pub(crate) const HOST: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
pub(crate) const PHONE_ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);

pub(crate) fn id(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}

/// The network offers a session whose packets are in flow 5.
pub(crate) fn accept() -> EstablishmentAccept {
    let flow = Qfi::new(5).unwrap();
    EstablishmentAccept {
        session_type: SessionType::Ipv4,
        ssc_mode: SscMode::Mode1,
        qos_rules: vec![QosRule {
            id: 1,
            default: true,
            filters: vec![PacketFilter {
                id: 0,
                direction: Direction::Both,
                matches: Matches::All,
            }],
            precedence: 255,
            flow,
        }],
        ambr: Ambr {
            downlink: BitRate::new(2_000_000).unwrap(),
            uplink: BitRate::new(1_000_000).unwrap(),
        },
        cause: None,
        address: Some(PduAddress::V4(PHONE_ADDRESS)),
        slice: None,
        flows: vec![FlowDescription {
            flow,
            five_qi: FiveQi::new(9).unwrap(),
            rates: None,
        }],
        dnn: None,
    }
}

impl Bench {
    pub(crate) fn tell(&mut self, command: Command) -> Vec<Did> {
        self.send(USER, Message::Command(command))
    }

    pub(crate) fn open(&mut self, session: u8, transaction: u8, accept: EstablishmentAccept) {
        self.tell(Command::OpenSession {
            session: id(session),
            session_type: accept.session_type,
            dnn: None,
        });
        self.smf(session, transaction, accept);
        let mut sessions = self.phone().data_sessions();
        assert!(sessions.any(|(open, _)| open == id(session)));
    }

    /// The SMF sends a message about a session.
    pub(crate) fn smf(&mut self, session: u8, transaction: u8, body: impl Into<Body>) {
        self.smf_says(session, transaction, body);
    }

    /// The same, to see what the phone does then.
    pub(crate) fn smf_says(
        &mut self,
        session: u8,
        transaction: u8,
        body: impl Into<Body>,
    ) -> Vec<Did> {
        let message = sm::Message {
            session: Some(id(session)),
            transaction: Transaction::new(transaction),
            body: body.into(),
        };
        self.protected(DlNasTransport {
            session: id(session),
            payload: NasContainer(message.encode().unwrap()),
            cause: None,
            back_off: None,
        })
    }

    /// A phone with session 1.
    pub(crate) fn online() -> Self {
        Self::online_with(config())
    }

    pub(crate) fn online_with(config: Config) -> Self {
        let mut bench = Self::registered_with(config);
        bench.open(1, 1, accept());
        bench
    }

    /// A packet arrives from the network.
    pub(crate) fn packet(&mut self, session: u8, octets: Vec<u8>) -> Vec<Did> {
        self.radio(Downlink::Data {
            session: id(session),
            flow: Qfi::new(1).unwrap(),
            packet: IpPacket {
                octets,
                stands_for: None,
                departure: None,
            },
        })
    }
}
