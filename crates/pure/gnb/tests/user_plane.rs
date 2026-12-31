//! The packets of phones, in tunnels between the gNB and a UPF.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use common::{
    AMF, Bench, Did, OTHER_PHONE, PHONE, UPF, amf_id, flow, good, item, nas, release, session,
    set_up, wanted,
};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{
        self, Cause, CauseTransport, PduSessionResourceReleaseCommand, RanUeNgapId,
        ReleaseCommandTransfer,
    },
    traffic::{Amount, Example, IpPacket, TunnelDatagram},
};
use rusty_core_gnb::{Downlink, DropReason, Event, Gnb, Message, Uplink};
use rusty_core_sim::Sim;
use rusty_core_types::{Qfi, Teid};

const NOTHING: [Did; 0] = [];
/// The tunnel of the UPF in [`wanted`].
const TO_UPF: Teid = Teid(500);
/// The gNB numbers its tunnels from here on.
const TO_GNB: Teid = Teid(1);

fn qfi(number: u8) -> Qfi {
    Qfi::new(number).unwrap()
}

/// What an example can stand for.
const MANY: Option<Example> = Some(Example {
    amount: Amount {
        packets: 1000,
        octets: 60_000,
    },
    before: 0,
    over_ns: 0,
});

/// The gNB carries anything and does not look into it.
fn ip(octets: &[u8]) -> IpPacket {
    IpPacket {
        octets: octets.into(),
        stands_for: None,
        departure: None,
    }
}

fn from_phone(number: u8, in_flow: u8, packet: IpPacket) -> Uplink {
    Uplink::Data {
        session: session(number),
        flow: qfi(in_flow),
        packet,
    }
}

/// A packet in the tunnel to the gNB.
fn for_phone(teid: Teid, in_flow: u8, octets: &[u8]) -> Packet<'_> {
    let about = gtpu::Downlink::new(qfi(in_flow));
    Packet {
        teid,
        sequence: None,
        container: Some(PduSessionContainer::Downlink(about)),
        message: gtpu::Message::Data(octets),
    }
}

fn dropped(reason: DropReason) -> Did {
    Did::Reported(Event::PacketDropped(reason))
}

impl Bench {
    /// A phone with session 1, which has flow 1.
    fn with_session() -> Self {
        let mut bench = Self::with_phone(7);
        bench.amf(set_up(vec![good(1)]));
        assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);
        bench
    }

    fn upf(&mut self, packet: &Packet<'_>) -> Vec<Did> {
        self.upf_octets(packet.encode().unwrap())
    }

    fn upf_octets(&mut self, octets: Vec<u8>) -> Vec<Did> {
        self.send(UPF, Message::N3(TunnelDatagram::new(octets)))
    }
}

/// What the gNB told the UPF, without the reports.
fn answers(did: &[Did]) -> Vec<Packet<'_>> {
    let sent = did.iter().filter_map(|did| match did {
        Did::ToUpf(datagram) => Some(Packet::decode(&datagram.octets).unwrap()),
        _ => None,
    });
    sent.collect()
}

/// TS 38.415 §5.5.2.2 wants the flow in every packet to the UPF.
#[test]
fn a_packet_of_a_phone_goes_into_the_tunnel_of_its_session() {
    let mut bench = Bench::with_session();
    let packet = IpPacket {
        octets: b"packet".to_vec(),
        stands_for: MANY,
        departure: None,
    };

    let did = bench.phone(PHONE, from_phone(1, 1, packet.clone()));

    let [Did::ToUpf(datagram)] = &did[..] else {
        panic!("{did:?}");
    };
    assert_eq!(datagram.stands_for, packet.stands_for);
    let expected = Packet {
        teid: TO_UPF,
        sequence: None,
        container: Some(PduSessionContainer::Uplink(gtpu::Uplink::new(qfi(1)))),
        message: gtpu::Message::Data(b"packet"),
    };
    assert_eq!(Packet::decode(&datagram.octets), Ok(expected));
}

#[test]
fn a_packet_in_a_tunnel_goes_to_its_phone() {
    let mut bench = Bench::with_session();
    let datagram = TunnelDatagram {
        octets: for_phone(TO_GNB, 1, b"packet").encode().unwrap(),
        marking: None,
        stands_for: MANY,
        departure: None,
    };
    let expected = Downlink::Data {
        session: session(1),
        flow: qfi(1),
        packet: IpPacket {
            octets: b"packet".to_vec(),
            stands_for: datagram.stands_for,
            departure: None,
        },
    };
    let did = bench.send(UPF, Message::N3(datagram));
    assert_eq!(did, [Did::ToPhone(PHONE, expected)]);
}

#[test]
fn a_phone_can_only_use_its_own_sessions_and_flows() {
    let mut bench = Bench::with_session();
    for (phone, number, in_flow, reason) in [
        (PHONE, 2, 1, DropReason::UnknownSession),
        (PHONE, 1, 2, DropReason::UnknownFlow),
    ] {
        let mut did = bench.phone(phone, from_phone(number, in_flow, ip(b"packet")));
        assert_eq!(did.pop(), Some(dropped(reason)));
        // It missed that this one has no radio any more, if it ever had.
        let told = (reason == DropReason::UnknownSession).then(|| no_radio(number));
        assert_eq!(did, Vec::from_iter(told));
    }
}

#[test]
fn a_packet_that_does_not_fit_in_a_tunnel_is_dropped() {
    let mut bench = Bench::with_session();
    let long = vec![0; usize::from(u16::MAX)];
    let did = bench.phone(PHONE, from_phone(1, 1, ip(&long)));
    assert_eq!(did, [dropped(DropReason::TooLong)]);
}

/// TS 29.281 §7.3.1, which also wants silence about the tunnel 0.
#[test]
fn the_upf_learns_that_a_tunnel_does_not_exist() {
    let mut bench = Bench::with_session();
    let unknown = Teid(77);
    let did = bench.upf(&for_phone(unknown, 1, b"packet"));
    let expected = Packet {
        teid: Teid(0),
        sequence: Some(0),
        container: None,
        message: gtpu::Message::ErrorIndication {
            teid: unknown,
            address: [192, 0, 2, 1].into(),
        },
    };
    assert_eq!(answers(&did), [expected]);
    assert!(did.contains(&dropped(DropReason::UnknownTunnel)));

    let did = bench.upf(&for_phone(Teid(0), 1, b"packet"));
    assert_eq!(did, [dropped(DropReason::UnknownTunnel)]);
}

fn no_radio(session: u8) -> Did {
    let session = common::session(session);
    Did::ToPhone(PHONE, Downlink::SessionReleased { session })
}

/// TS 38.413 §8.2.2.2. If the session ends, the NAS message of the core says so.
#[test]
fn tells_the_phone_that_a_session_has_no_radio() {
    let mut bench = Bench::with_session();
    let command = PduSessionResourceReleaseCommand {
        nas: None,
        ..release(&[1])
    };
    assert!(bench.amf(command.clone()).contains(&no_radio(1)));
    // It does not have it any more.
    assert!(!bench.amf(command).contains(&no_radio(1)));

    let mut bench = Bench::with_session();
    let did = bench.amf(release(&[1]));
    assert!(!did.contains(&no_radio(1)));
    assert!(did.contains(&Did::ToPhone(PHONE, Downlink::Nas(nas(0xD3)))));
}

/// The phone missed that the gNB let it go, or it is not at this gNB.
#[test]
fn a_phone_without_a_connection_learns_that_its_packet_is_lost() {
    let mut bench = Bench::with_session();
    let did = bench.phone(OTHER_PHONE, from_phone(1, 1, ip(b"packet")));
    let told = Did::ToPhone(OTHER_PHONE, Downlink::NoConnection);
    assert_eq!(did, [told, dropped(DropReason::UnknownSession)]);
}

/// The tunnel ends with its session, and with the connection of the phone.
#[test]
fn a_tunnel_does_not_outlive_its_session() {
    let mut closed = Bench::with_session();
    closed.amf(release(&[1]));
    let mut gone = Bench::with_session();
    gone.phone(PHONE, Uplink::Release);
    for mut bench in [closed, gone] {
        let did = bench.upf(&for_phone(TO_GNB, 1, b"packet"));
        assert_eq!(answers(&did).len(), 1);
        assert!(did.contains(&dropped(DropReason::UnknownTunnel)));
        let did = bench.phone(PHONE, from_phone(1, 1, ip(b"packet")));
        assert!(did.contains(&dropped(DropReason::UnknownSession)));
    }
}

#[test]
fn a_packet_without_a_flow_of_the_session_is_dropped() {
    let mut bench = Bench::with_session();
    let other = for_phone(TO_GNB, 2, b"packet");
    let without = Packet {
        container: None,
        ..other
    };
    let wrong_way = Packet {
        container: Some(PduSessionContainer::Uplink(gtpu::Uplink::new(qfi(1)))),
        ..other
    };
    for packet in [other, without, wrong_way] {
        assert_eq!(bench.upf(&packet), [dropped(DropReason::UnknownFlow)]);
    }
}

#[test]
fn every_session_has_its_own_tunnel() {
    let mut bench = Bench::with_phone(7);
    let mut second = wanted();
    second.uplink.teid = Teid(501);
    second.flows = vec![flow(2, 9)];
    let second = item(2, second.encode().unwrap());
    bench.amf(set_up(vec![good(1), second]));

    for (number, teid) in [(1, 500), (2, 501)] {
        let did = bench.phone(PHONE, from_phone(number, number, ip(b"packet")));
        let [packet] = answers(&did)[..] else {
            panic!("{did:?}");
        };
        assert_eq!(packet.teid, Teid(teid));
        let did = bench.upf(&for_phone(Teid(number.into()), number, b"packet"));
        let expected = Downlink::Data {
            session: session(number),
            flow: qfi(number),
            packet: ip(b"packet"),
        };
        assert_eq!(did, [Did::ToPhone(PHONE, expected)]);
    }
}

#[test]
fn the_gnb_answers_what_is_not_about_a_phone() {
    let mut bench = Bench::ready();
    let about_nothing = |message| Packet {
        teid: Teid(0),
        sequence: Some(9),
        container: None,
        message,
    };
    // TS 29.281 §4.3.1: with the number of the request.
    let did = bench.upf(&about_nothing(gtpu::Message::EchoRequest));
    let expected = about_nothing(gtpu::Message::EchoResponse);
    assert_eq!(answers(&did), [expected]);
    assert_eq!(did.len(), 1);

    let lost = gtpu::Message::ErrorIndication {
        teid: TO_UPF,
        address: [192, 0, 2, 100].into(),
    };
    let did = bench.upf(&about_nothing(lost));
    assert_eq!(did, [Did::Reported(Event::TunnelLost(TO_UPF))]);

    let did = bench.upf(&about_nothing(gtpu::Message::EchoResponse));
    assert_eq!(did, [Did::Reported(Event::Unexpected { from: UPF })]);
}

/// TS 23.527 §5.3.3.1.
#[test]
fn a_session_that_the_upf_does_not_know_ends() {
    let unknown = |teid, address: [u8; 4]| Packet {
        teid: Teid(0),
        sequence: Some(0),
        container: None,
        message: gtpu::Message::ErrorIndication {
            teid,
            address: address.into(),
        },
    };
    let mut bench = Bench::with_session();
    // They are about another tunnel.
    for (teid, last) in [(Teid(501), 100), (TO_UPF, 101)] {
        let did = bench.upf(&unknown(teid, [192, 0, 2, last]));
        assert_eq!(did, [Did::Reported(Event::TunnelLost(teid))]);
    }
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);

    let mut did = bench.upf(&unknown(TO_UPF, [192, 0, 2, 100]));
    let Some(Did::ToAmf(ngap::Message::PduSessionResourceNotify(notify))) = did.pop() else {
        panic!("{did:?}");
    };
    let (phone, session) = (PHONE, session(1));
    let expected = [
        Did::Reported(Event::TunnelLost(TO_UPF)),
        Did::Reported(Event::SessionReleased { phone, session }),
        Did::ToPhone(phone, Downlink::SessionReleased { session }),
    ];
    assert_eq!(did, expected);
    assert_eq!(
        (notify.amf_ue_id, notify.ran_ue_id),
        (amf_id(7), RanUeNgapId(0))
    );
    let released = notify.released.unwrap();
    assert_eq!(released.len(), 1);
    assert_eq!(released[0].session, session);
    let transfer = ReleaseCommandTransfer::decode(&released[0].transfer.0).unwrap();
    let cause = CauseTransport::TransportResourceUnavailable;
    assert_eq!(transfer.cause, Cause::Transport(cause));
    assert!(notify.location.is_some());
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 0);

    // Only once, and the core can release it or set it up again as ever.
    let did = bench.upf(&unknown(TO_UPF, [192, 0, 2, 100]));
    assert_eq!(did, [Did::Reported(Event::TunnelLost(TO_UPF))]);
    let did = bench.amf(release(&[1]));
    assert!(matches!(did.last(), Some(Did::ToAmf(_))), "{did:?}");
    bench.amf(set_up(vec![good(1)]));
    assert_eq!(bench.gnb().data_sessions(PHONE).count(), 1);
}

/// TS 29.281 §7.3.2.1.
#[test]
fn an_end_marker_only_counts_in_a_tunnel_that_exists() {
    let end = Packet {
        teid: TO_GNB,
        sequence: None,
        container: None,
        message: gtpu::Message::EndMarker,
    };
    assert_eq!(Bench::ready().upf(&end), []);
    let did = Bench::with_session().upf(&end);
    assert_eq!(did, [Did::Reported(Event::TunnelEnded(TO_GNB))]);
}

/// An extension header that a receiver has to understand (TS 29.281 §5.2.1).
#[test]
fn the_upf_learns_what_the_gnb_can_read() {
    let mut bench = Bench::with_session();
    let unknown = vec![0x34, 255, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0xC1, 1, 0, 0, 0];
    let did = bench.upf_octets(unknown);
    let error = gtpu::DecodeError::NotUnderstood {
        extension: 0xC1,
        answered: true,
    };
    let unreadable = Did::Reported(Event::UnreadableTunnelPacket(error));
    assert!(did.contains(&unreadable), "{did:?}");
    assert!(
        matches!(
            answers(&did)[..],
            [Packet {
                message: gtpu::Message::SupportedExtensionHeaders(_),
                ..
            }]
        ),
        "{did:?}"
    );

    let error = gtpu::DecodeError::TooShort;
    let did = bench.upf_octets(vec![0x30]);
    assert_eq!(did, [Did::Reported(Event::UnreadableTunnelPacket(error))]);
}

#[test]
fn only_a_upf_can_send_in_a_tunnel() {
    let mut bench = Bench::with_session();
    let datagram = TunnelDatagram::new(for_phone(TO_GNB, 1, b"packet").encode().unwrap());
    for from in [AMF, PHONE] {
        let did = bench.send(from, Message::N3(datagram.clone()));
        assert_eq!(did, [Did::Reported(Event::Unexpected { from })]);
    }
}

#[test]
fn a_saved_gnb_still_knows_its_tunnels() {
    let mut bench = Bench::with_session();
    let saved = serde_json::to_string(&bench.0).unwrap();
    let restored: Sim<Gnb> = serde_json::from_str(&saved).unwrap();
    let mut restored = Bench(restored);
    let packet = for_phone(TO_GNB, 1, b"packet");
    let did = bench.upf(&packet);
    assert_ne!(did, NOTHING);
    assert_eq!(restored.upf(&packet), did);
}
