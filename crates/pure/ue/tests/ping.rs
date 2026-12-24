//! The pings of a phone against a scripted network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::net::Ipv4Addr;
use std::time::Duration;

use common::{Bench, Did, GNB, USER};
use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    nas::{
        DlNasTransport, NasContainer,
        sm::{
            self, Body, Direction, EstablishmentAccept, FlowDescription, Matches, PacketFilter,
            PduAddress, QosRule, ReleaseCommand, SmCause, Transaction,
        },
    },
    session::{Ambr, BitRate, FiveQi, SessionType, SscMode},
    traffic::IpPacket,
};
use rusty_core_sim::Sim;
use rusty_core_types::{PduSessionId, Qfi};
use rusty_core_ue::{Command, Downlink, Event, Message, Phone, PingFailure};

const NOTHING: [Did; 0] = [];
const HOST: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
const PHONE_ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
/// How long a phone waits for an answer.
const PATIENCE: Duration = Duration::from_secs(10);

fn id(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}

/// The network offers a session whose packets are in flow 5.
fn accept() -> EstablishmentAccept {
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
        }],
        dnn: None,
    }
}

fn answered(session: u8, after: Duration) -> Did {
    Did::Reported(Event::PingAnswered {
        session: id(session),
        by: HOST,
        after,
    })
}

fn not_answered(session: u8) -> Did {
    Did::Reported(Event::PingNotAnswered {
        session: id(session),
        by: HOST,
    })
}

fn not_sent(session: u8, reason: PingFailure) -> Did {
    Did::Reported(Event::PingNotSent {
        session: id(session),
        reason,
    })
}

fn dropped(session: u8) -> Did {
    Did::Reported(Event::PacketDropped {
        session: id(session),
    })
}

/// The ping that the phone sent, and nothing else.
fn sent(did: &[Did]) -> Echo<'_> {
    let [Did::Packet(_, _, packet)] = did else {
        panic!("no ping: {did:?}");
    };
    Echo::decode(&packet.octets).unwrap()
}

impl Bench {
    fn tell(&mut self, command: Command) -> Vec<Did> {
        self.send(USER, Message::Command(command))
    }

    fn ping(&mut self, session: u8) -> Vec<Did> {
        self.tell(Command::Ping {
            session: id(session),
            to: HOST,
        })
    }

    fn open(&mut self, session: u8, transaction: u8, accept: EstablishmentAccept) {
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
    fn smf(&mut self, session: u8, transaction: u8, body: impl Into<Body>) {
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
        });
    }

    /// A phone with session 1.
    fn online() -> Self {
        let mut bench = Self::registered();
        bench.open(1, 1, accept());
        bench
    }

    /// A packet arrives from the network.
    fn packet(&mut self, session: u8, octets: Vec<u8>) -> Vec<Did> {
        self.radio(Downlink::Data {
            session: id(session),
            packet: IpPacket {
                octets,
                stands_for: None,
            },
        })
    }

    fn echo(&mut self, session: u8, echo: &Echo<'_>) -> Vec<Did> {
        self.packet(session, echo.encode().unwrap())
    }
}

#[test]
fn a_ping_leaves_in_the_flow_of_the_session_and_its_answer_counts() {
    let mut bench = Bench::online();
    let did = bench.ping(1);

    let ping = sent(&did);
    assert!(matches!(did[..], [Did::Packet(session, flow, _)]
        if session == id(1) && flow.get() == 5));
    assert_eq!(ping.kind, EchoKind::Request);
    assert_eq!((ping.source, ping.destination), (PHONE_ADDRESS, HOST));
    assert_eq!(bench.phone().answered_pings(), 0);

    let time = Duration::from_millis(20);
    assert_eq!(bench.wait(time), NOTHING);
    let answer = ping.reply();
    assert_eq!(bench.echo(1, &answer), [answered(1, time)]);
    assert_eq!(bench.phone().answered_pings(), 1);

    // Only once, and nothing is left to wait for.
    assert_eq!(bench.echo(1, &answer), [dropped(1)]);
    assert_eq!(bench.phone().answered_pings(), 1);
    assert_eq!(bench.wait(2 * PATIENCE), NOTHING);
}

#[test]
fn a_phone_takes_nothing_but_the_right_answer() {
    let mut bench = Bench::online();
    bench.open(2, 2, accept());
    let did = bench.ping(1);
    let request = sent(&did);
    let answer = request.reply();
    let other = Ipv4Addr::new(198, 51, 100, 2);
    for wrong in [
        request,
        Echo {
            kind: EchoKind::Request,
            ..answer
        },
        Echo {
            source: other,
            ..answer
        },
        Echo {
            destination: other,
            ..answer
        },
        Echo {
            identifier: answer.identifier + 1,
            ..answer
        },
        Echo {
            sequence: answer.sequence + 1,
            ..answer
        },
        Echo {
            data: &answer.data[1..],
            ..answer
        },
    ] {
        assert_eq!(bench.echo(1, &wrong), [dropped(1)], "{wrong:?}");
    }
    let mut damaged = answer.encode().unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    assert_eq!(bench.packet(1, damaged), [dropped(1)]);
    assert_eq!(bench.packet(1, vec![]), [dropped(1)]);
    // In the wrong session, and in one that does not exist.
    assert_eq!(bench.echo(2, &answer), [dropped(2)]);
    assert_eq!(bench.echo(3, &answer), [dropped(3)]);
    assert_eq!(bench.phone().answered_pings(), 0);

    assert_eq!(bench.echo(1, &answer), [answered(1, Duration::ZERO)]);
}

#[test]
fn a_phone_does_not_wait_forever() {
    let mut bench = Bench::online();
    let first = bench.ping(1);
    bench.wait(Duration::from_secs(1));
    let second = bench.ping(1);
    assert_ne!(sent(&first).sequence, sent(&second).sequence);

    let answer = sent(&second).reply();
    let after = Duration::from_secs(1);
    assert_eq!(bench.wait(after), NOTHING);
    assert_eq!(bench.echo(1, &answer), [answered(1, after)]);
    // Two seconds have passed.
    assert_eq!(bench.wait(Duration::from_millis(7999)), NOTHING);
    let moment = Duration::from_millis(1);
    assert_eq!(bench.wait(moment), [not_answered(1)]);
    // Too late.
    let answer = sent(&first).reply();
    assert_eq!(bench.echo(1, &answer), [dropped(1)]);
    assert_eq!(bench.phone().answered_pings(), 1);
    assert_eq!(bench.wait(2 * PATIENCE), NOTHING);
}

#[test]
fn a_phone_that_cannot_send_a_ping_says_why() {
    let mut new = Bench::new();
    assert_eq!(new.ping(1), [not_sent(1, PingFailure::NotConnected)]);
    let mut registering = Bench::registering();
    assert_eq!(
        registering.ping(1),
        [not_sent(1, PingFailure::NotConnected)]
    );
    let mut without = Bench::registered();
    assert_eq!(without.ping(1), [not_sent(1, PingFailure::NotOpen)]);
    let mut idle = Bench::online();
    idle.radio(Downlink::Release);
    assert_eq!(idle.ping(1), [not_sent(1, PingFailure::NotConnected)]);

    let mut bench = Bench::online();
    assert_eq!(bench.ping(2), [not_sent(2, PingFailure::NotOpen)]);
    let v6 = EstablishmentAccept {
        session_type: SessionType::Ipv6,
        address: Some(PduAddress::V6([1; 8])),
        ..accept()
    };
    bench.open(2, 2, v6);
    assert_eq!(bench.ping(2), [not_sent(2, PingFailure::NoIpv4Address)]);
    for mut bench in [new, registering, without, idle, bench] {
        assert_eq!(bench.phone().answered_pings(), 0);
        let late = bench.wait(PATIENCE);
        let is_ping = |did: &Did| matches!(did, Did::Reported(Event::PingNotAnswered { .. }));
        assert!(!late.iter().any(is_ping), "{late:?}");
    }
}

#[test]
fn a_ping_is_not_answered_once_its_session_is_closed() {
    let mut bench = Bench::online();
    let did = bench.ping(1);
    let cause = SmCause::RegularDeactivation;
    let command = ReleaseCommand {
        cause,
        back_off: None,
    };
    bench.smf(1, 0, command);
    assert_eq!(bench.phone().data_sessions().count(), 0);
    let answer = sent(&did).reply();
    assert_eq!(bench.echo(1, &answer), [dropped(1)]);
    assert_eq!(bench.ping(1), [not_sent(1, PingFailure::NotOpen)]);
    assert_eq!(bench.wait(PATIENCE), [not_answered(1)]);
}

/// The number has 16 bits, so it comes back while the first ping still waits.
#[test]
fn numbers_of_pings_start_again() {
    let mut bench = Bench::online();
    let first = sent(&bench.ping(1)).sequence;
    for _ in 0..u16::MAX {
        assert_eq!(bench.ping(1).len(), 1);
    }
    let did = bench.ping(1);
    let [silent, ping @ Did::Packet(_, _, _)] = &did[..] else {
        panic!("{did:?}");
    };
    assert_eq!(*silent, not_answered(1));
    let ping = sent(std::slice::from_ref(ping));
    assert_eq!(ping.sequence, first);
    let answer = ping.reply();
    assert_eq!(bench.echo(1, &answer), [answered(1, Duration::ZERO)]);
    assert_eq!(bench.wait(PATIENCE).len(), usize::from(u16::MAX));
}

#[test]
fn a_saved_phone_still_waits_for_its_answer() {
    let mut bench = Bench::online();
    let did = bench.ping(1);
    let saved = serde_json::to_string(&bench.sim).unwrap();
    let restored: Sim<Phone> = serde_json::from_str(&saved).unwrap();
    bench.sim = restored;
    let answer = sent(&did).reply();
    assert_eq!(bench.echo(1, &answer), [answered(1, Duration::ZERO)]);
    assert_eq!(bench.phone().answered_pings(), 1);
}

#[test]
fn only_the_gnb_can_deliver_packets() {
    let mut bench = Bench::online();
    let did = bench.ping(1);
    let packet = IpPacket {
        octets: sent(&did).reply().encode().unwrap(),
        stands_for: None,
    };
    let session = id(1);
    let packet = Message::Downlink(Downlink::Data { session, packet });
    let did = bench.send(USER, packet.clone());
    assert_eq!(did, [Did::Reported(Event::Unexpected { from: USER })]);
    assert_eq!(bench.send(GNB, packet), [answered(1, Duration::ZERO)]);
}
