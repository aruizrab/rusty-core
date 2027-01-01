//! What all data sessions of a phone may use together (TS 23.501 §5.7.2.6).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use common::{
    Bench, Did, PHONE, UPF, amf_id, config, flow, good, guaranteed, item, session, set_up, wanted,
};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{PduSessionResourceSetupRequest, QosFlow, RanUeNgapId, UeContextModificationRequest},
    rate::Way,
    session::{Ambr, BitRate, FlowRates},
    traffic::{Amount, Example, IpPacket, TunnelDatagram},
};
use rusty_core_gnb::{Config, Downlink, Event, Message, Rate, Uplink};
use rusty_core_types::Qfi;

/// What passes in two seconds at 1 Mbit/s, the rate of each session here, in packets of 1,000 octets.
const FULL: u64 = 250;

fn both(rate: u64) -> Ambr {
    let rate = BitRate::new(rate).unwrap();
    Ambr {
        downlink: rate,
        uplink: rate,
    }
}

/// An example that stands for so many packets.
fn many(packets: u64) -> Example {
    let octets = packets * 1000;
    Amount { packets, octets }.into()
}

struct Rates(Bench);

/// How many packets went on, and how many did not, because of which rate.
type Passed = (u64, Option<(u64, Rate)>);

impl Rates {
    /// A phone with sessions, all of which may use 1 Mbit/s, and together so much.
    fn new(sessions: &[u8], together: Option<u64>) -> Self {
        let config = Config {
            enforces_rates: true,
            ..config()
        };
        let mut bench = Bench::with_phone_and(7, config);
        bench.amf(PduSessionResourceSetupRequest {
            ue_ambr: together.map(both),
            ..set_up(sessions.iter().map(|number| good(*number)).collect())
        });
        assert_eq!(
            bench.gnb().data_sessions(PHONE).count(),
            sessions.len(),
            "the sessions are there"
        );
        Self(bench)
    }

    fn up(&mut self, number: u8, in_flow: u8, packets: u64) -> Passed {
        let packet = IpPacket {
            octets: b"packet".to_vec(),
            stands_for: Some(many(packets)),
            departure: None,
        };
        let uplink = Uplink::Data {
            session: session(number),
            flow: Qfi::new(in_flow).unwrap(),
            packet,
        };
        let did = self.0.phone(PHONE, uplink);
        passed(&did, number, Way::Uplink)
    }

    fn down(&mut self, number: u8, packets: u64) -> Passed {
        let mut sessions = self.0.gnb().data_sessions(PHONE);
        let found = sessions.find(|(id, _)| *id == session(number));
        let teid = found.unwrap().1.downlink;
        drop(sessions);
        let about = gtpu::Downlink::new(Qfi::new(1).unwrap());
        let packet = Packet {
            teid,
            sequence: None,
            container: Some(PduSessionContainer::Downlink(about)),
            message: gtpu::Message::Data(b"packet"),
        };
        let datagram = TunnelDatagram {
            stands_for: Some(many(packets)),
            ..TunnelDatagram::new(packet.encode().unwrap())
        };
        let did = self.0.send(UPF, Message::N3(datagram));
        passed(&did, number, Way::Downlink)
    }

    fn wait(&mut self, time: Duration) {
        let now = self.0.0.now();
        self.0.run_until(now.after(time));
    }
}

fn passed(did: &[Did], number: u8, direction: Way) -> Passed {
    let mut on = 0;
    let mut dropped = None;
    for did in did {
        match did {
            Did::ToUpf(TunnelDatagram { stands_for, .. }) => {
                on += stands_for.unwrap().amount.packets;
            }
            Did::ToPhone(_, Downlink::Data { packet, .. }) => on += packet.amount().packets,
            Did::Reported(Event::AboveRate {
                phone,
                session: of,
                slice,
                way,
                rate,
                amount,
            }) => {
                assert_eq!(*slice, Some("1".parse().unwrap()));
                assert_eq!((*phone, *of, *way), (PHONE, session(number), direction));
                assert_eq!(amount.octets, amount.packets * 1000);
                assert_eq!(dropped.replace((amount.packets, *rate)), None);
            }
            other => panic!("{other:?}"),
        }
    }
    (on, dropped)
}

#[test]
fn a_phone_gets_what_its_sessions_may_use_together() {
    // More than that, so it does not count.
    for together in [None, Some(5_000_000)] {
        let mut rates = Rates::new(&[1], together);
        let above = Some((50, Rate::Sessions));
        assert_eq!(rates.up(1, 1, FULL + 50), (FULL, above));
        assert_eq!(rates.up(1, 1, 1), (0, Some((1, Rate::Sessions))));
        // The other direction has its own.
        assert_eq!(rates.down(1, FULL + 50), (FULL, above));
        assert_eq!(rates.down(1, 1), (0, Some((1, Rate::Sessions))));
        // Each packet takes 8 ms.
        rates.wait(Duration::from_millis(80));
        assert_eq!(rates.up(1, 1, 11), (10, Some((1, Rate::Sessions))));
        assert_eq!(rates.down(1, 10), (10, None));

        // One session can use what the other one does not. The UPF limits each of them.
        let mut rates = Rates::new(&[1, 2], together);
        assert_eq!(rates.up(1, 1, FULL + 50), (FULL + 50, None));
        assert_eq!(rates.up(2, 1, FULL), (FULL - 50, above));
    }
}

#[test]
fn a_phone_gets_no_more_than_the_amf_says() {
    let mut rates = Rates::new(&[1, 2], Some(1_600_000));
    assert_eq!(rates.down(1, 200), (200, None));
    assert_eq!(rates.down(2, 250), (200, Some((50, Rate::Phone))));

    // It counts as if it had taken as long at the new rate.
    let request = UeContextModificationRequest {
        assistance: None,
        reports: None,
        amf_ue_id: amf_id(7),
        ran_ue_id: RanUeNgapId(0),
        ue_ambr: Some(both(1_000_000)),
    };
    rates.0.amf(request);
    assert_eq!(rates.down(2, 1), (0, Some((1, Rate::Phone))));
    rates.wait(Duration::from_secs(1));
    assert_eq!(rates.down(2, 200), (125, Some((75, Rate::Phone))));
}

#[test]
fn a_guaranteed_flow_has_no_part_in_this() {
    let mut rates = Rates::new(&[1], None);
    let mut transfer = wanted();
    let mut voice = guaranteed(2, 1);
    voice.rates.as_mut().unwrap().maximum_uplink = BitRate::new(100_000_000).unwrap();
    transfer.flows = vec![flow(1, 9), voice];
    let with_two = item(2, transfer.encode().unwrap());
    rates.0.amf(set_up(vec![with_two]));

    let above = Some((1, Rate::Sessions));
    assert_eq!(rates.up(2, 2, 1000), (1000, None));
    assert_eq!(rates.up(2, 1, 2 * FULL + 1), (2 * FULL, above));
    assert_eq!(rates.up(2, 2, 1000), (1000, None));
}

/// The most that such a flow may use (TS 23.501 §5.7.1.8).
#[test]
fn a_guaranteed_flow_gets_no_more_than_its_maximum() {
    let mut rates = Rates::new(&[1], None);
    let mut transfer = wanted();
    let rate = |rate| BitRate::new(rate).unwrap();
    let voice = |id, uplink| QosFlow {
        rates: Some(FlowRates {
            guaranteed_downlink: rate(8000),
            guaranteed_uplink: rate(8000),
            maximum_downlink: rate(1_000_000),
            maximum_uplink: rate(uplink),
        }),
        ..flow(id, 1)
    };
    transfer.flows = vec![flow(2, 9), voice(1, 1_000_000), voice(3, 400_000)];
    let with_three = item(2, transfer.encode().unwrap());
    rates.0.amf(set_up(vec![with_three]));

    let above = |packets, flow| Some((packets, Rate::Flow(Qfi::new(flow).unwrap())));
    assert_eq!(rates.up(2, 1, FULL + 50), (FULL, above(50, 1)));
    assert_eq!(rates.up(2, 3, FULL), (100, above(150, 3)));
    assert_eq!(rates.down(2, FULL + 1), (FULL, above(1, 1)));
    rates.0.save_and_load();
    assert_eq!(rates.up(2, 1, 1), (0, above(1, 1)));
    // All this is not part of what the others may use.
    let sessions = Some((1, Rate::Sessions));
    assert_eq!(rates.up(2, 2, 2 * FULL + 1), (2 * FULL, sessions));
}

#[test]
fn single_packets_count_as_their_size() {
    let mut rates = Rates::new(&[1], Some(8000));
    // Two seconds have room for 2,000 octets.
    let mut send = || {
        let packet = IpPacket {
            octets: vec![0; 900],
            stands_for: None,
            departure: None,
        };
        let uplink = Uplink::Data {
            session: session(1),
            flow: Qfi::new(1).unwrap(),
            packet,
        };
        rates.0.phone(PHONE, uplink)
    };
    for _ in 0..2 {
        assert!(matches!(send()[..], [Did::ToUpf(_)]));
    }
    let dropped = Event::AboveRate {
        phone: PHONE,
        session: session(1),
        slice: Some("1".parse().unwrap()),
        way: Way::Uplink,
        rate: Rate::Phone,
        amount: Amount {
            packets: 1,
            octets: 900,
        },
    };
    assert_eq!(send(), [Did::Reported(dropped)]);
}

#[test]
fn what_was_used_is_saved() {
    let mut rates = Rates::new(&[1], None);
    assert_eq!(rates.up(1, 1, FULL), (FULL, None));
    rates.0.save_and_load();
    assert_eq!(rates.up(1, 1, 1), (0, Some((1, Rate::Sessions))));
}

#[test]
fn nobody_is_limited_if_the_gnb_does_not_enforce_rates() {
    let mut bench = Bench::with_phone(7);
    bench.amf(set_up(vec![good(1)]));
    let mut rates = Rates(bench);
    assert_eq!(rates.up(1, 1, 100_000), (100_000, None));
    assert_eq!(rates.down(1, 100_000), (100_000, None));
}
