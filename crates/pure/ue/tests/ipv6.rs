//! How a phone gets an IPv6 address and uses it, against a scripted network.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
mod online;

use std::{
    net::{IpAddr, Ipv6Addr},
    time::Duration,
};

use common::{Bench, Did};
use online::{HOST, PHONE_ADDRESS, accept, id};
use rusty_core_codec::{
    icmp::Echo,
    load::{Burst, LoadPacket},
    nas::sm::{EstablishmentAccept, PduAddress, ReleaseCommand, SmCause},
    router::{Advertisement, Solicitation},
    session::SessionType,
};
use rusty_core_node::Time;
use rusty_core_types::Qfi;
use rusty_core_ue::{Command, Downlink, Event, Host, SendFailure, Timing, Traffic};

const NOTHING: [Did; 0] = [];
const SECOND: Duration = Duration::from_secs(1);
const MOMENT: Duration = Duration::from_nanos(1);
const INTERFACE: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 2];
const ROUTER: Ipv6Addr = Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 1);
const LINK_LOCAL: Ipv6Addr = Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 2);
const PREFIX: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0x0A00, 1, 0, 0, 0, 0);
const ADDRESS: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0x0A00, 1, 0, 0, 0, 2);
const HOST_V6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xDB8, 0xC633, 0x6401, 0, 0, 0, 1);
const EITHER: Host = Host::Either {
    ipv4: HOST,
    ipv6: HOST_V6,
};

fn only_ipv6() -> EstablishmentAccept {
    EstablishmentAccept {
        session_type: SessionType::Ipv6,
        address: Some(PduAddress::V6(INTERFACE)),
        ..accept()
    }
}

fn both() -> EstablishmentAccept {
    EstablishmentAccept {
        session_type: SessionType::Ipv4v6,
        address: Some(PduAddress::V4v6(PHONE_ADDRESS, INTERFACE)),
        ..accept()
    }
}

fn answer() -> Advertisement {
    Advertisement {
        source: ROUTER,
        destination: LINK_LOCAL,
        prefix: PREFIX,
    }
}

fn configured() -> Did {
    Did::Reported(Event::AddressConfigured {
        session: id(1),
        address: ADDRESS,
    })
}

fn not_sent(reason: SendFailure) -> Did {
    let session = id(1);
    Did::Reported(Event::PingNotSent { session, reason })
}

fn dropped() -> Did {
    let session = id(1);
    Did::Reported(Event::PacketDropped { session })
}

/// Whether this is only a question for the prefix, in flow 5 of session 1.
fn is_question(did: &[Did]) -> bool {
    let [Did::Packet(session, flow, packet)] = did else {
        return false;
    };
    let question = Solicitation::decode(&packet.octets);
    (*session, flow.get()) == (id(1), 5) && question == Some(Solicitation { source: LINK_LOCAL })
}

/// The addresses of the ping that the phone sent, and nothing else.
fn ping_in(did: &[Did]) -> (IpAddr, IpAddr) {
    let [Did::Packet(_, _, packet)] = did else {
        panic!("no ping: {did:?}");
    };
    let ping = Echo::decode(&packet.octets).unwrap();
    (ping.source, ping.destination)
}

impl Bench {
    /// A phone that asked for its prefix.
    fn asking(accept: EstablishmentAccept) -> Self {
        let mut bench = Self::registered();
        let session = id(1);
        let session_type = accept.session_type;
        bench.tell(Command::OpenSession {
            session,
            session_type,
            dnn: None,
        });
        let did = bench.smf_did(1, 1, accept);
        assert!(is_question(&did[1..]), "{did:?}");
        bench
    }

    /// A phone with an IPv6 address.
    fn with_address(accept: EstablishmentAccept) -> Self {
        let mut bench = Self::asking(accept);
        assert_eq!(bench.advertise(answer()), [configured()]);
        bench
    }

    fn advertise(&mut self, answer: Advertisement) -> Vec<Did> {
        self.packet(1, answer.encode().unwrap())
    }

    fn ping(&mut self, to: impl Into<Host>) -> Vec<Did> {
        let to = to.into();
        self.tell(Command::Ping { session: id(1), to })
    }

    fn address(&self) -> Option<Ipv6Addr> {
        let mut sessions = self.phone().data_sessions();
        sessions.next().unwrap().1.ipv6_address()
    }

    fn ready(&mut self) -> Vec<Did> {
        self.radio(Downlink::SessionReady { session: id(1) })
    }
}

#[test]
fn a_phone_makes_its_address_from_the_prefix() {
    let mut bench = Bench::asking(only_ipv6());
    assert_eq!(bench.address(), None);
    assert_eq!(bench.advertise(answer()), [configured()]);
    assert_eq!(bench.address(), Some(ADDRESS));
    // It asks no more, and takes no other prefix.
    assert_eq!(bench.advertise(answer()), [dropped()]);
    assert_eq!(bench.wait(5000 * SECOND), NOTHING);
    assert_eq!(bench.address(), Some(ADDRESS));
}

#[test]
fn a_phone_with_ipv4_alone_asks_for_nothing() {
    let mut bench = Bench::online();
    assert_eq!(bench.advertise(answer()), [dropped()]);
    assert_eq!(bench.address(), None);
    assert_eq!(bench.wait(10 * SECOND), NOTHING);
    assert_eq!(bench.ping(HOST_V6), [not_sent(SendFailure::NoIpv6Address)]);
    let used = (PHONE_ADDRESS.into(), HOST.into());
    assert_eq!(ping_in(&bench.ping(EITHER)), used);
}

#[test]
fn takes_only_the_answer_to_its_question() {
    let mut bench = Bench::asking(only_ipv6());
    let other = Advertisement {
        destination: ADDRESS,
        ..answer()
    };
    assert_eq!(bench.advertise(other), [dropped()]);
    assert_eq!(bench.address(), None);
    // The other session has no prefix to ask for.
    bench.open(2, 2, accept());
    let did = bench.packet(2, answer().encode().unwrap());
    let session = id(2);
    assert_eq!(did, [Did::Reported(Event::PacketDropped { session })]);
    assert_eq!(bench.advertise(answer()), [configured()]);
}

#[test]
fn asks_again_and_waits_longer_each_time() {
    let mut bench = Bench::asking(only_ipv6());
    let pauses: [u64; 13] = [
        4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 3600, 3600, 3600,
    ];
    for pause in pauses {
        let almost = Duration::from_nanos(pause * 1_000_000_000 - 1);
        assert_eq!(bench.wait(almost), NOTHING, "{pause}");
        assert!(is_question(&bench.wait(MOMENT)), "{pause}");
    }
    assert_eq!(bench.advertise(answer()), [configured()]);
}

#[test]
fn a_ping_waits_for_the_first_answer() {
    let mut bench = Bench::asking(both());
    assert_eq!(bench.wait(SECOND), NOTHING);
    assert_eq!(bench.ping(EITHER), NOTHING);
    // What needs no prefix does not wait.
    let used = (PHONE_ADDRESS.into(), HOST.into());
    assert_eq!(ping_in(&bench.ping(HOST)), used);
    assert_eq!(bench.wait(SECOND), NOTHING);

    let did = bench.advertise(answer());
    assert_eq!(did[0], configured());
    let used = (ADDRESS.into(), HOST_V6.into());
    assert_eq!(ping_in(&did[1..]), used);
    let Did::Packet(.., packet) = &did[1] else {
        panic!("unexpected {did:?}");
    };
    let reply = Echo::decode(&packet.octets).unwrap().reply();
    let answered = Event::PingAnswered {
        session: id(1),
        by: HOST_V6.into(),
        after: SECOND,
    };
    let did = bench.packet(1, reply.encode().unwrap());
    assert_eq!(did, [Did::Reported(answered)]);
}

#[test]
fn a_ping_does_not_wait_for_a_silent_network() {
    let mut bench = Bench::asking(both());
    assert_eq!(bench.ping(EITHER), NOTHING);
    let did = bench.wait(4 * SECOND);
    let given_up = not_sent(SendFailure::NoIpv6Address);
    let [question, Did::Reported(..)] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    assert!(is_question(core::slice::from_ref(question)));
    assert_eq!(did[1], given_up);
    // Neither does the next one.
    assert_eq!(bench.ping(EITHER), [given_up]);
    assert_eq!(bench.advertise(answer()), [configured()]);
    assert_eq!(ping_in(&bench.ping(EITHER)).0, IpAddr::V6(ADDRESS));
}

#[test]
fn a_session_without_ipv4_cannot_ping_ipv4() {
    let mut bench = Bench::with_address(only_ipv6());
    assert_eq!(bench.ping(HOST), [not_sent(SendFailure::NoIpv4Address)]);
    let used = (ADDRESS.into(), HOST_V6.into());
    assert_eq!(ping_in(&bench.ping(HOST_V6)), used);
}

#[test]
fn asks_as_soon_as_the_user_plane_is_back() {
    let mut bench = Bench::asking(only_ipv6());
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    // It does not leave its rest for this.
    assert_eq!(bench.wait(100 * SECOND), NOTHING);
    // What arrives now is not from the network.
    assert_eq!(bench.advertise(answer()), [dropped()]);
    let did = bench.ping(HOST_V6);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    assert!(is_question(&bench.ready()));
    // The pause starts anew.
    assert_eq!(bench.wait(3 * SECOND), NOTHING);
    let did = bench.advertise(answer());
    assert_eq!(did[0], configured());
    assert_eq!(ping_in(&did[1..]).0, IpAddr::V6(ADDRESS));

    // With an address there is nothing to ask.
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    let did = bench.ping(HOST_V6);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    assert_eq!(ping_in(&bench.ready()).0, IpAddr::V6(ADDRESS));
}

/// What waits for the address needs a new user plane, if the connection ends before the answer.
#[test]
fn a_ping_survives_a_connection_that_ends_before_the_answer() {
    let mut bench = Bench::asking(both());
    assert_eq!(bench.ping(EITHER), NOTHING);
    let did = bench.radio(Downlink::Release);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    assert!(is_question(&bench.ready()));
    let did = bench.advertise(answer());
    assert_eq!(did[0], configured());
    assert_eq!(ping_in(&did[1..]).0, IpAddr::V6(ADDRESS));

    // It is given up only if the network does not serve the phone.
    let mut bench = Bench::asking(both());
    assert_eq!(bench.ping(EITHER), NOTHING);
    let did = bench.radio(Downlink::Release);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    let did = bench.wait(5000 * SECOND);
    let given_up = not_sent(SendFailure::NoUserPlane);
    assert_eq!(
        did.iter().filter(|did| **did == given_up).count(),
        1,
        "{did:?}"
    );
}

/// Otherwise, the phone would also ask when the first pause ends.
#[test]
fn only_the_newest_question_counts() {
    let mut bench = Bench::asking(only_ipv6());
    assert_eq!(bench.radio(Downlink::Release), NOTHING);
    assert_eq!(bench.wait(2 * SECOND), NOTHING);
    let did = bench.ping(HOST_V6);
    assert!(matches!(did[..], [Did::Connected(..)]), "{did:?}");
    assert!(is_question(&bench.ready()));
    assert_eq!(bench.wait(3 * SECOND), NOTHING);
    assert!(is_question(&bench.wait(SECOND)[..1]));
}

#[test]
fn asks_no_more_when_the_session_ends() {
    let mut bench = Bench::asking(only_ipv6());
    let cause = SmCause::RegularDeactivation;
    bench.smf(
        1,
        0,
        ReleaseCommand {
            cause,
            back_off: None,
        },
    );
    assert_eq!(bench.phone().data_sessions().count(), 0);
    // A new session with its number asks for its own prefix, at its own times.
    assert_eq!(bench.wait(2 * SECOND), NOTHING);
    bench.open(1, 2, only_ipv6());
    assert_eq!(bench.wait(3 * SECOND), NOTHING);
    assert!(is_question(&bench.wait(SECOND)));
}

#[test]
fn does_not_ask_while_the_session_closes() {
    let mut bench = Bench::asking(only_ipv6());
    bench.tell(Command::CloseSession(id(1)));
    assert_eq!(bench.wait(5 * SECOND), NOTHING);
    assert_eq!(bench.advertise(answer()), [dropped()]);
}

#[test]
fn traffic_goes_over_ipv6() {
    let mut bench = Bench::asking(both());
    let burst = |packets, octets| Burst::new(packets, octets).unwrap();
    let traffic = Traffic {
        every: SECOND,
        timing: Timing::Steady,
        uplink: burst(1, 32),
        downlink: Some(burst(2, 200)),
        real: true,
    };
    let session = id(1);
    let start = Command::StartTraffic {
        session,
        to: EITHER,
        traffic,
        until: Time::MAX,
    };
    assert_eq!(bench.tell(start), NOTHING);
    // The first burst waits for the address.
    assert_eq!(bench.wait(SECOND), NOTHING);
    let did = bench.advertise(answer());
    let [first, Did::Packet(_, _, packet), Did::Reported(sent)] = &did[..] else {
        panic!("unexpected {did:?}");
    };
    assert_eq!(first, &configured());
    let Event::BurstSent { amount, .. } = sent else {
        panic!("unexpected {sent:?}");
    };
    // As small as a test packet can be.
    assert_eq!((amount.packets, amount.octets), (1, 52));
    let load = LoadPacket::decode(&packet.octets).unwrap();
    let ends = (load.source, load.destination);
    assert_eq!(ends, (ADDRESS.into(), HOST_V6.into()));
    assert_eq!(load.wanted, Some(burst(2, 200)));

    let reply = LoadPacket {
        source: HOST_V6.into(),
        destination: ADDRESS.into(),
        wanted: None,
    };
    for packet in burst(2, 200).send(reply, true) {
        let did = bench.radio(Downlink::Data {
            session,
            flow: Qfi::new(1).unwrap(),
            packet,
        });
        assert!(matches!(
            did[..],
            [Did::Reported(Event::TrafficReceived { .. })]
        ));
    }
}
