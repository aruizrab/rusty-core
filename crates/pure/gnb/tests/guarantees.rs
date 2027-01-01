//! Which flows with a guaranteed rate a gNB takes (TS 23.501 §5.7.2.2).

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;

use core::num::NonZeroU64;

use common::{
    Bench, Did, amf_id, config, connect, downlink_nas, flow, item, session, uplink, wanted,
};
use rusty_core_codec::{
    ngap::{
        self, Cause, CauseRadioNetwork, ModifyRequestTransfer, ModifyResponseTransfer,
        NotifyTransfer, PduSessionResourceModifyRequest, PduSessionResourceSetupRequest, QosFlow,
        RanUeNgapId, SessionToModify, SetupRequestTransfer, SetupResponseTransfer, Tunnel,
    },
    session::{Arp, ArpPriority, BitRate, FlowRates},
};
use rusty_core_gnb::{Capacity, Command, Event, Message};
use rusty_core_node::NodeId;
use rusty_core_types::{PduSessionId, Qfi, Teid};

const NO_ROOM: Cause = Cause::RadioNetwork(CauseRadioNetwork::RadioResourcesNotAvailable);
const FOR_ANOTHER: Cause = Cause::RadioNetwork(CauseRadioNetwork::ReleaseDueToPreEmption);
const OPERATOR: NodeId = NodeId::new(9, 0);

/// So many megabits each second towards the phones, and any from them.
const fn megabits(downlink: u64) -> Capacity {
    Capacity {
        downlink: NonZeroU64::new(downlink * 1_000_000),
        uplink: None,
    }
}

/// A flow with this guaranteed rate in megabits, which can take the place of others and lose its own.
fn call(id: u8, importance: u8, megabits: u64) -> QosFlow {
    let rate = |megabits| BitRate::new(megabits * 1_000_000).unwrap();
    QosFlow {
        rates: Some(FlowRates {
            guaranteed_downlink: rate(megabits),
            guaranteed_uplink: rate(1),
            maximum_downlink: rate(megabits),
            maximum_uplink: rate(1),
        }),
        arp: Arp {
            priority: ArpPriority::new(importance).unwrap(),
            may_preempt: true,
            preemptable: true,
        },
        ..flow(id, 1)
    }
}

/// What happened to flows: which phone and flow, and why.
#[derive(Debug, Default, PartialEq, Eq)]
struct Outcome {
    refused: Vec<(u8, u8)>,
    ended: Vec<(u8, u8)>,
}

impl Outcome {
    /// Reads it from the events, and checks that the core learned the same.
    #[track_caller]
    fn of(did: &[Did]) -> Self {
        let mut outcome = Self::default();
        let (mut refused, mut ended) = (Vec::new(), Vec::new());
        let phone_of = |id: RanUeNgapId| u8::try_from(id.0).unwrap();
        let numbers = |flows: Vec<(Qfi, Cause)>, why| {
            assert!(flows.iter().all(|(_, cause)| *cause == why), "{flows:?}");
            flows.into_iter().map(|(flow, _)| flow.get())
        };
        for did in did {
            match did {
                Did::Reported(Event::FlowRefused { phone, flow, .. }) => {
                    outcome.refused.push((number(phone.unwrap()), flow.get()));
                }
                Did::Reported(Event::FlowEnded { phone, flow, .. }) => {
                    outcome.ended.push((number(*phone), flow.get()));
                }
                Did::ToAmf(ngap::Message::PduSessionResourceNotify(notify)) => {
                    assert_eq!(notify.released, None);
                    for item in notify.notified.iter().flatten() {
                        let notice = NotifyTransfer::decode(&item.transfer.0).unwrap();
                        assert_eq!(notice.kept, []);
                        let flows = numbers(notice.released, FOR_ANOTHER);
                        ended.extend(flows.map(|flow| (phone_of(notify.ran_ue_id), flow)));
                    }
                }
                Did::ToAmf(ngap::Message::PduSessionResourceSetupResponse(response)) => {
                    for item in response.set_up.iter().flatten() {
                        let transfer = SetupResponseTransfer::decode(&item.transfer.0).unwrap();
                        let flows = numbers(transfer.failed_flows, NO_ROOM);
                        refused.extend(flows.map(|flow| (phone_of(response.ran_ue_id), flow)));
                    }
                }
                Did::ToAmf(ngap::Message::PduSessionResourceModifyResponse(response)) => {
                    for item in response.modified.iter().flatten() {
                        let transfer = ModifyResponseTransfer::decode(&item.transfer.0).unwrap();
                        let mut failed = transfer.failed_flows;
                        // The notice has said so already.
                        failed.retain(|(_, cause)| *cause != FOR_ANOTHER);
                        let flows = numbers(failed, NO_ROOM);
                        refused.extend(flows.map(|flow| (phone_of(response.ran_ue_id), flow)));
                    }
                }
                _ => {}
            }
        }
        refused.sort_unstable();
        let mut reported = outcome.refused.clone();
        reported.sort_unstable();
        assert_eq!((&reported, &outcome.ended), (&refused, &ended));
        outcome
    }
}

/// The phones have these nodes, in the order in which they come.
fn node(phone: u8) -> NodeId {
    NodeId::new(2, phone.into())
}

/// Each session has its own.
fn tunnel(phone: u8, number: u8) -> Tunnel {
    Tunnel {
        teid: Teid(u32::from(phone) << 8 | u32::from(number)),
        ..uplink()
    }
}

fn number(node: NodeId) -> u8 {
    (0..=u8::MAX)
        .find(|phone| self::node(*phone) == node)
        .unwrap()
}

/// A gNB with so many phones and this capacity.
fn with_phones(phones: u8, capacity: Capacity) -> Bench {
    let mut bench = Bench::ready_with(rusty_core_gnb::Config {
        capacity,
        ..config()
    });
    for phone in 0..phones {
        bench.phone(node(phone), connect());
        bench.amf(downlink_nas(u64::from(phone), phone.into()));
    }
    bench
}

impl Bench {
    /// Sets up a session with an ordinary flow and these.
    fn open(&mut self, phone: u8, number: u8, flows: &[QosFlow]) -> Outcome {
        let mut all = vec![flow(1, 9)];
        all.extend(flows);
        let transfer = SetupRequestTransfer {
            flows: all,
            uplink: tunnel(phone, number),
            ..wanted()
        };
        let request = PduSessionResourceSetupRequest {
            amf_ue_id: amf_id(phone.into()),
            ran_ue_id: RanUeNgapId(phone.into()),
            nas: None,
            sessions: vec![item(number, transfer.encode().unwrap())],
            ue_ambr: None,
        };
        Outcome::of(&self.amf(request))
    }

    fn change(&mut self, phone: u8, number: u8, flows: &[QosFlow], released: &[u8]) -> Outcome {
        let cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);
        let released = released.iter().map(|flow| Qfi::new(*flow).unwrap());
        let transfer = ModifyRequestTransfer {
            ambr: None,
            flows: flows.to_vec(),
            released: released.map(|flow| (flow, cause)).collect(),
        };
        let request = PduSessionResourceModifyRequest {
            amf_ue_id: amf_id(phone.into()),
            ran_ue_id: RanUeNgapId(phone.into()),
            sessions: vec![SessionToModify {
                session: session(number),
                nas: None,
                transfer: transfer.encode().unwrap(),
            }],
        };
        Outcome::of(&self.amf(request))
    }

    fn flows(&self, phone: u8, session: PduSessionId) -> Vec<u8> {
        let known = |flow: &u8| {
            let flow = Qfi::new(*flow).unwrap();
            self.gnb().flow(node(phone), session, flow).is_some()
        };
        (1..=63).filter(known).collect()
    }
}

fn refused(flows: &[(u8, u8)]) -> Outcome {
    Outcome {
        refused: flows.to_vec(),
        ended: vec![],
    }
}

fn ended(flows: &[(u8, u8)]) -> Outcome {
    Outcome {
        refused: vec![],
        ended: flows.to_vec(),
    }
}

#[test]
fn a_cell_guarantees_no_more_than_it_carries() {
    let mut bench = with_phones(3, megabits(10));
    assert_eq!(bench.open(0, 5, &[call(2, 8, 6)]), Outcome::default());
    assert_eq!(bench.open(1, 5, &[call(2, 8, 4)]), Outcome::default());
    // The rest of the session is there all the same.
    assert_eq!(bench.open(2, 5, &[call(2, 8, 1)]), refused(&[(2, 2)]));
    assert_eq!(bench.flows(2, session(5)), [1]);
    bench.save_and_load();
    // Only what has a guaranteed rate counts, and what ended makes room.
    let other = [flow(1, 9), flow(3, 7)];
    assert_eq!(bench.change(2, 5, &other, &[]), Outcome::default());
    assert_eq!(bench.change(1, 5, &[flow(1, 9)], &[2]), Outcome::default());
    let one = [flow(1, 9), call(2, 8, 4)];
    assert_eq!(bench.change(2, 5, &one, &[]), Outcome::default());
    // The earlier rate of a flow does not count when it gets another one.
    let more = [flow(1, 9), call(2, 8, 5)];
    assert_eq!(bench.change(2, 5, &more, &[]), refused(&[(2, 2)]));
    // It keeps what it had, and nobody else gets that.
    assert_eq!(bench.flows(2, session(5)), [1, 2, 3]);
    assert_eq!(bench.open(1, 6, &[call(2, 8, 1)]), refused(&[(1, 2)]));
    let less = [flow(1, 9), call(2, 8, 3)];
    assert_eq!(bench.change(2, 5, &less, &[]), Outcome::default());
    assert_eq!(bench.open(1, 7, &[call(2, 8, 1)]), Outcome::default());
}

/// The SMF names all flows each time that something changes.
#[test]
fn a_flow_that_is_in_stays_in_a_smaller_cell_when_the_session_changes() {
    let mut bench = with_phones(1, megabits(10));
    assert_eq!(bench.open(0, 5, &[call(2, 8, 6)]), Outcome::default());
    bench.send(OPERATOR, Message::Command(Command::Carry(megabits(5))));
    let same = [flow(1, 7), call(2, 8, 6)];
    assert_eq!(bench.change(0, 5, &same, &[]), Outcome::default());
    let more = [flow(1, 7), call(2, 8, 7)];
    assert_eq!(bench.change(0, 5, &more, &[]), refused(&[(0, 2)]));
    assert_eq!(bench.flows(0, session(5)), [1, 2]);
    // What the session gives back makes room at once.
    let other = [flow(1, 7), call(3, 8, 5)];
    assert_eq!(bench.change(0, 5, &other, &[2]), Outcome::default());
    assert_eq!(bench.flows(0, session(5)), [1, 3]);
}

#[test]
fn both_directions_have_to_fit() {
    let capacity = Capacity {
        uplink: NonZeroU64::new(1_500_000),
        downlink: None,
    };
    let mut bench = with_phones(2, capacity);
    assert_eq!(bench.open(0, 5, &[call(2, 8, 500)]), Outcome::default());
    assert_eq!(bench.open(1, 5, &[call(2, 8, 1)]), refused(&[(1, 2)]));
}

#[test]
fn a_more_important_flow_takes_the_place_of_others() {
    let mut bench = with_phones(6, megabits(10));
    assert_eq!(bench.open(0, 5, &[call(2, 12, 2)]), Outcome::default());
    assert_eq!(bench.open(1, 5, &[call(2, 12, 5)]), Outcome::default());
    assert_eq!(bench.open(2, 5, &[call(2, 9, 3)]), Outcome::default());
    // Nobody loses anything for one that is not more important, or that does not fit even then.
    assert_eq!(bench.open(3, 5, &[call(2, 12, 1)]), refused(&[(3, 2)]));
    assert_eq!(bench.open(3, 6, &[call(2, 10, 8)]), refused(&[(3, 2)]));
    // The least important ones go first, and of those the newest, but none without need.
    assert_eq!(bench.open(4, 5, &[call(2, 8, 5)]), ended(&[(1, 2)]));
    assert_eq!(bench.flows(1, session(5)), [1]);
    assert_eq!(bench.open(5, 5, &[call(2, 1, 5)]), ended(&[(0, 2), (2, 2)]));
}

/// The SMF names all flows of the session, also the one that has to go.
#[test]
fn a_more_important_flow_takes_the_place_of_another_one_of_its_session() {
    let mut bench = with_phones(1, megabits(10));
    let low = call(2, 9, 6);
    assert_eq!(bench.open(0, 5, &[low]), Outcome::default());
    let both = [flow(1, 9), low, call(3, 4, 6)];
    assert_eq!(bench.change(0, 5, &both, &[]), ended(&[(0, 2)]));
    assert_eq!(bench.flows(0, session(5)), [1, 3]);
    // What the request says about importance counts, and not what was before.
    let swapped = [flow(1, 9), call(3, 9, 6), call(2, 4, 6)];
    assert_eq!(bench.change(0, 5, &swapped, &[]), ended(&[(0, 3)]));
    let risen = [flow(1, 9), call(2, 3, 6), call(3, 4, 6)];
    assert_eq!(bench.change(0, 5, &risen, &[]), refused(&[(0, 3)]));
    // One that finds another place stays, with less than before.
    let smaller = [flow(1, 9), call(2, 9, 4), call(3, 4, 6)];
    assert_eq!(bench.change(0, 5, &smaller, &[]), Outcome::default());
    assert_eq!(bench.flows(0, session(5)), [1, 2, 3]);
}

/// One that is large enough alone spares the smaller ones that would go first.
#[test]
fn no_flow_ends_without_need() {
    let mut bench = with_phones(4, megabits(10));
    bench.open(0, 5, &[call(2, 10, 8)]);
    bench.open(1, 5, &[call(2, 12, 1)]);
    bench.open(2, 5, &[call(2, 12, 1)]);
    assert_eq!(bench.open(3, 5, &[call(2, 5, 8)]), ended(&[(0, 2)]));
}

/// The priority alone is not enough (TS 38.413 §9.3.1.19).
#[test]
fn some_flows_may_not_take_places_or_lose_them() {
    let alone = |importance, may_preempt, preemptable| {
        let mut flow = call(2, importance, 6);
        flow.arp.may_preempt = may_preempt;
        flow.arp.preemptable = preemptable;
        flow
    };
    for (first, second, takes) in [
        (alone(9, true, true), alone(2, true, true), true),
        (alone(9, true, false), alone(2, true, true), false),
        (alone(9, true, true), alone(2, false, true), false),
    ] {
        let mut bench = with_phones(2, megabits(10));
        bench.open(0, 5, &[first]);
        let expected = if takes {
            ended(&[(0, 2)])
        } else {
            refused(&[(1, 2)])
        };
        assert_eq!(bench.open(1, 5, &[second]), expected);
    }
}

/// Of the flows of one session, the more important ones choose first, whatever their order.
#[test]
fn a_session_can_get_a_part_of_its_flows() {
    let mut bench = with_phones(1, megabits(10));
    let flows = [call(2, 9, 6), call(3, 4, 6), flow(4, 7)];
    assert_eq!(bench.open(0, 5, &flows), refused(&[(0, 2)]));
    assert_eq!(bench.flows(0, session(5)), [1, 3, 4]);
}

/// A smaller cell keeps what it has, and takes nothing new.
#[test]
fn an_operator_can_change_what_a_cell_carries() {
    let mut bench = with_phones(3, Capacity::default());
    assert_eq!(bench.open(0, 5, &[call(2, 8, 500)]), Outcome::default());
    let carry = |capacity| Message::Command(Command::Carry(capacity));
    bench.send(OPERATOR, carry(megabits(10)));
    assert_eq!(bench.open(1, 5, &[call(2, 8, 1)]), refused(&[(1, 2)]));
    assert_eq!(bench.flows(0, session(5)), [1, 2]);
    assert_eq!(bench.open(2, 5, &[call(2, 7, 1)]), ended(&[(0, 2)]));
}

/// Which rates the gNB says that it does not keep, or keeps again.
#[track_caller]
fn news(did: &[Did]) -> Vec<(u8, u8, bool)> {
    let events = did.iter().filter_map(|did| match did {
        Did::Reported(Event::RateNotKept { phone, flow, .. }) => {
            Some((number(*phone), flow.get(), false))
        }
        Did::Reported(Event::RateKeptAgain { phone, flow, .. }) => {
            Some((number(*phone), flow.get(), true))
        }
        _ => None,
    });
    let events: Vec<_> = events.collect();
    let told = did.iter().filter_map(|did| match did {
        Did::ToAmf(ngap::Message::PduSessionResourceNotify(notify)) => Some(notify),
        _ => None,
    });
    let told = told.flat_map(|notify| {
        let phone = u8::try_from(notify.ran_ue_id.0).unwrap();
        let notices = notify.notified.iter().flatten();
        let notices = notices.map(|item| NotifyTransfer::decode(&item.transfer.0).unwrap());
        let kept = notices.flat_map(|notice| notice.kept);
        kept.map(move |(flow, is_kept)| (phone, flow.get(), is_kept))
    });
    assert_eq!(told.collect::<Vec<_>>(), events);
    events
}

/// TS 23.501 §5.7.2.4.1a.
#[test]
fn a_smaller_cell_keeps_to_the_more_important_rates() {
    let asked = |importance, megabits| QosFlow {
        notifies: true,
        ..call(2, importance, megabits)
    };
    let mut bench = with_phones(4, megabits(20));
    let carry = |capacity| Message::Command(Command::Carry(capacity));
    for (phone, importance, megabits) in [(0, 9, 6), (1, 4, 6), (2, 9, 6), (3, 12, 1)] {
        assert_eq!(
            bench.open(phone, 5, &[asked(importance, megabits)]),
            Outcome::default()
        );
    }
    let keeps = |bench: &Bench| {
        [0, 1, 2, 3].map(|phone| {
            let flow = Qfi::new(2).unwrap();
            bench.gnb().keeps_rate(node(phone), session(5), flow)
        })
    };
    // Of two that are alike, the first one keeps its rate. A smaller one still has room.
    let did = bench.send(OPERATOR, carry(megabits(13)));
    assert_eq!(news(&did), [(2, 2, false)]);
    assert_eq!(keeps(&bench), [true, true, false, true]);
    let did = bench.send(OPERATOR, carry(megabits(8)));
    assert_eq!(news(&did), [(0, 2, false)]);
    bench.save_and_load();
    assert_eq!(keeps(&bench), [false, true, false, true]);
    // Nobody hears the same twice.
    assert_eq!(news(&bench.send(OPERATOR, carry(megabits(8)))), []);

    let did = bench.amf(release_of(1));
    assert_eq!(news(&did), [(0, 2, true)]);
    let did = bench.send(OPERATOR, carry(Capacity::default()));
    assert_eq!(news(&did), [(2, 2, true)]);
    assert_eq!(keeps(&bench), [true; 4]);
}

/// Releases session 5 of this phone.
fn release_of(phone: u8) -> ngap::PduSessionResourceReleaseCommand {
    ngap::PduSessionResourceReleaseCommand {
        amf_ue_id: amf_id(phone.into()),
        ran_ue_id: RanUeNgapId(phone.into()),
        ..common::release(&[5])
    }
}

/// Then only the operator learns it.
#[test]
fn the_smf_hears_only_what_it_wants_to_hear() {
    let mut bench = with_phones(1, megabits(10));
    bench.open(0, 5, &[call(2, 8, 6)]);
    let did = bench.send(OPERATOR, Message::Command(Command::Carry(megabits(5))));
    assert!(
        matches!(did[..], [Did::Reported(Event::RateNotKept { .. })]),
        "{did:?}"
    );
}
