//! What a phone may use in one slice, with all its data sessions and flows there (TS 23.501 §5.7.1.10).

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use std::time::Duration;

use common::{Bench, Did, PHONE, UPF, amf_id, config, flow, item, session, set_up, wanted};
use rusty_core_codec::{
    gtpu::{self, Packet, PduSessionContainer},
    ngap::{
        self, Cause, CauseRadioNetwork, InitialContextSetupRequest, NotifyTransfer, QosFlow,
        RanUeNgapId, SetupResponseTransfer, UeSecurityCapabilities,
    },
    rate::Way,
    session::{Ambr, Arp, ArpPriority, BitRate, FlowRates, SliceRate, SliceRates},
    traffic::{Amount, Example, IpPacket, TunnelDatagram},
};
use rusty_core_gnb::{Config, Downlink, Event, Message, Rate, Room, Uplink};
use rusty_core_types::{Qfi, Snssai};

/// What passes in two seconds at 1 Mbit/s, the rate of each session here, in packets of 1,000 octets.
const FULL: u64 = 250;
fn first() -> Snssai {
    Snssai::new(1, None)
}

fn second() -> Snssai {
    Snssai::new(2, None)
}

fn kilobits(rate: u64) -> BitRate {
    BitRate::new(rate * 1000).unwrap()
}

/// So many kilobits each second to the phone, and from it.
fn rates(all: &[(Snssai, u64, u64)]) -> Option<SliceRates> {
    SliceRates::new(all.iter().map(|&(slice, downlink, uplink)| SliceRate {
        slice,
        most: Ambr {
            downlink: kilobits(downlink),
            uplink: kilobits(uplink),
        },
    }))
}

/// A flow that is guaranteed so many kilobits each second to the phone, and 8 from it. It may use 1 Mbit/s.
fn call(id: u8, importance: u8, downlink: u64) -> QosFlow {
    QosFlow {
        rates: Some(FlowRates {
            guaranteed_downlink: kilobits(downlink),
            guaranteed_uplink: kilobits(8),
            maximum_downlink: kilobits(1000),
            maximum_uplink: kilobits(1000),
        }),
        arp: Arp {
            priority: ArpPriority::new(importance).unwrap(),
            may_preempt: true,
            preemptable: true,
        },
        ..flow(id, 1)
    }
}

/// How many packets went on, and how many did not, because of which rate.
type Passed = (u64, Option<(u64, Rate)>);

struct Phone(Bench);

impl Phone {
    /// A phone that may use so much in these slices.
    fn new(slices: Option<SliceRates>) -> Self {
        let config = Config {
            enforces_rates: true,
            ..config()
        };
        let mut bench = Bench::with_phone_and(7, config);
        bench.amf(InitialContextSetupRequest {
            amf_ue_id: amf_id(7),
            ran_ue_id: RanUeNgapId(0),
            guami: "001-01-010041".parse().unwrap(),
            allowed_slices: vec![first(), second()],
            security_capabilities: UeSecurityCapabilities {
                nr_encryption: 0,
                nr_integrity: 0x8000,
                eutra_encryption: 0,
                eutra_integrity: 0,
            },
            key: ngap::KGnb::from_bytes([0xAB; 32]),
            nas: None,
            assistance: None,
            reports: None,
            slice_rates: slices,
        });
        Self(bench)
    }

    /// Sets a session up with its ordinary flow, 9, and these. Returns those that the gNB refused, and the
    /// events about flows.
    fn session(&mut self, number: u8, slice: Snssai, flows: &[QosFlow]) -> (Vec<u8>, Vec<Event>) {
        let mut transfer = wanted();
        transfer.flows = [&[flow(9, 9)], flows].concat();
        let mut item = item(number, transfer.encode().unwrap());
        item.slice = slice;
        let mut refused = Vec::new();
        let mut events = Vec::new();
        for did in self.0.amf(set_up(vec![item])) {
            match did {
                Did::ToAmf(ngap::Message::PduSessionResourceSetupResponse(response)) => {
                    let item = &response.set_up.unwrap()[0];
                    let transfer = SetupResponseTransfer::decode(&item.transfer.0).unwrap();
                    for (flow, cause) in transfer.failed_flows {
                        let why = CauseRadioNetwork::ResourcesNotAvailableForTheSlice;
                        assert_eq!(cause, Cause::RadioNetwork(why));
                        refused.push(flow.get());
                    }
                }
                Did::ToAmf(ngap::Message::PduSessionResourceNotify(notify)) => {
                    let item = &notify.notified.unwrap()[0];
                    let notice = NotifyTransfer::decode(&item.transfer.0).unwrap();
                    assert_eq!(notice.released.len(), 1);
                }
                Did::Reported(event @ (Event::FlowRefused { .. } | Event::FlowEnded { .. })) => {
                    events.push(event);
                }
                _ => {}
            }
        }
        (refused, events)
    }

    fn up(&mut self, number: u8, in_flow: u8, packets: u64) -> Passed {
        let packet = IpPacket {
            departure: None,
            octets: b"packet".to_vec(),
            stands_for: Some(many(packets)),
        };
        let uplink = Uplink::Data {
            session: session(number),
            flow: qfi(in_flow),
            packet,
        };
        passed(&self.0.phone(PHONE, uplink), Way::Uplink)
    }

    fn down(&mut self, number: u8, in_flow: u8, packets: u64) -> Passed {
        let mut sessions = self.0.gnb().data_sessions(PHONE);
        let found = sessions.find(|(id, _)| *id == session(number));
        let teid = found.unwrap().1.downlink;
        drop(sessions);
        let packet = Packet {
            teid,
            sequence: None,
            container: Some(PduSessionContainer::Downlink(gtpu::Downlink::new(qfi(
                in_flow,
            )))),
            message: gtpu::Message::Data(b"packet"),
        };
        let datagram = TunnelDatagram {
            stands_for: Some(many(packets)),
            ..TunnelDatagram::new(packet.encode().unwrap())
        };
        passed(&self.0.send(UPF, Message::N3(datagram)), Way::Downlink)
    }

    fn wait(&mut self, time: Duration) {
        let now = self.0.0.now();
        self.0.run_until(now.after(time));
    }
}

fn qfi(flow: u8) -> Qfi {
    Qfi::new(flow).unwrap()
}

/// An example that stands for so many packets.
fn many(packets: u64) -> Example {
    let octets = packets * 1000;
    Amount { packets, octets }.into()
}

fn passed(did: &[Did], direction: Way) -> Passed {
    let mut on = 0;
    let mut dropped = None;
    for did in did {
        match did {
            Did::ToUpf(TunnelDatagram { stands_for, .. }) => {
                on += stands_for.unwrap().amount.packets;
            }
            Did::ToPhone(_, Downlink::Data { packet, .. }) => on += packet.amount().packets,
            Did::Reported(Event::AboveRate {
                way, rate, amount, ..
            }) => {
                assert_eq!(*way, direction);
                assert_eq!(dropped.replace((amount.packets, *rate)), None);
            }
            other => panic!("{other:?}"),
        }
    }
    (on, dropped)
}

const fn above(packets: u64) -> (u64, Rate) {
    (packets, Rate::Slice)
}

#[test]
fn all_sessions_in_a_slice_share_its_rate() {
    let mut phone = Phone::new(rates(&[(first(), 1600, 400)]));
    for (number, slice) in [(1, first()), (2, first()), (3, second()), (4, second())] {
        assert_eq!(phone.session(number, slice, &[]), (vec![], vec![]));
    }
    assert_eq!(phone.down(1, 9, FULL), (250, None));
    assert_eq!(phone.down(2, 9, FULL), (150, Some(above(100))));
    assert_eq!(phone.up(2, 9, FULL), (100, Some(above(150))));
    assert_eq!(phone.up(1, 9, 1), (0, Some(above(1))));
    phone.0.save_and_load();
    assert_eq!(phone.down(1, 9, 1), (0, Some(above(1))));
    // The other slice has no rate, and what was dropped above did not count for the phone: its four sessions
    // may use 1,000 packets each way, and 400 passed.
    assert_eq!(phone.down(3, 9, 610), (600, Some((10, Rate::Sessions))));
    phone.wait(Duration::from_secs(1));
    assert_eq!(phone.down(1, 9, 201), (200, Some(above(1))));
}

#[test]
fn a_phone_without_a_rate_for_the_slice_has_no_such_limit() {
    let mut phone = Phone::new(None);
    phone.session(1, first(), &[call(1, 5, 1000)]);
    assert_eq!(phone.down(1, 9, FULL), (250, None));
    assert_eq!(phone.down(1, 1, FULL), (250, None));
}

#[test]
fn a_gnb_forgets_the_rates_of_a_phone_that_left() {
    let mut phone = Phone::new(rates(&[(first(), 8, 8)]));
    let kept = |phone: &Phone| {
        let state = serde_json::to_value(phone.0.gnb()).unwrap();
        state["connections"]["in_slices"].clone()
    };
    assert_ne!(kept(&phone), serde_json::json!({}));
    phone.0.amf(ngap::UeContextReleaseCommand {
        ue_ids: ngap::UeNgapIds::Pair {
            amf: amf_id(7),
            ran: RanUeNgapId(0),
        },
        cause: Some(Cause::Nas(ngap::CauseNas::NormalRelease)),
    });
    assert_eq!(kept(&phone), serde_json::json!({}));
}

#[test]
fn a_flow_always_gets_its_guaranteed_rate_and_counts() {
    let mut phone = Phone::new(rates(&[(first(), 1000, 1000)]));
    phone.session(1, first(), &[call(1, 5, 400)]);
    assert_eq!(phone.down(1, 9, FULL), (250, None));
    // Nothing is left, but 100 packets are guaranteed.
    assert_eq!(phone.down(1, 1, FULL), (100, Some(above(150))));
    assert_eq!(phone.down(1, 1, 1), (0, Some(above(1))));
    // The others wait for these too.
    phone.wait(Duration::from_millis(800));
    assert_eq!(phone.down(1, 9, 10), (0, Some(above(10))));
    assert_eq!(phone.down(1, 1, 50), (40, Some(above(10))));
    // All together were 320 ms too much, so 80 ms are left, for 10 packets.
    phone.wait(Duration::from_millis(400));
    assert_eq!(phone.down(1, 9, 20), (10, Some(above(10))));
}

/// As long as the slice has room, the flow gets more than its guaranteed rate.
#[test]
fn a_flow_with_a_guaranteed_rate_can_use_the_rest_of_the_slice() {
    let mut phone = Phone::new(rates(&[(first(), 800, 800)]));
    phone.session(1, first(), &[call(1, 5, 80)]);
    assert_eq!(phone.down(1, 1, FULL), (200, Some(above(50))));
    // That was more than what is guaranteed.
    assert_eq!(phone.down(1, 1, 1), (0, Some(above(1))));
    // The most that it may use itself is lower than what is left of a slice with much room.
    let mut phone = Phone::new(rates(&[(first(), 80_000, 80_000)]));
    phone.session(1, first(), &[call(1, 5, 80)]);
    let of_flow = Some((1, Rate::Flow(qfi(1))));
    assert_eq!(phone.down(1, 1, FULL + 1), (FULL, of_flow));
}

#[test]
fn guaranteed_rates_have_to_fit_into_that_of_the_slice() {
    let mut phone = Phone::new(rates(&[(first(), 1000, 1000)]));
    assert_eq!(
        phone.session(1, first(), &[call(1, 5, 600), call(2, 7, 400)]),
        (vec![], vec![])
    );
    // As important as the least important one, so it gets no place.
    let refused = Event::FlowRefused {
        full: Room::SliceRate,
        phone: Some(PHONE),
        session: session(2),
        slice: first(),
        flow: qfi(3),
        stays: false,
        importance: ArpPriority::new(7).unwrap(),
    };
    assert_eq!(
        phone.session(2, first(), &[call(3, 7, 1)]),
        (vec![3], vec![refused])
    );
    // Other slices have room.
    assert_eq!(phone.session(3, second(), &[call(3, 7, 900)]).0, vec![0; 0]);
    let ended = Event::FlowEnded {
        full: Room::SliceRate,
        phone: PHONE,
        session: session(1),
        slice: first(),
        flow: qfi(2),
        importance: ArpPriority::new(7).unwrap(),
        other: ArpPriority::new(6).unwrap(),
    };
    assert_eq!(
        phone.session(4, first(), &[call(4, 6, 300)]),
        (vec![], vec![ended])
    );
}
