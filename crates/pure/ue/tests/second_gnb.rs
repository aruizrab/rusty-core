//! Tests of a phone that uses a second gNB. The test plays the gNBs.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod common;
#[expect(dead_code, reason = "the tests of phones that move use the rest")]
mod moving;

use std::time::Duration;

use rusty_core_codec::{
    ngap::ChainingCount,
    rrc::{HandoverCommand, SecondGnbCommand, arrival_code},
};
use rusty_core_crypto::{TargetCell, key::KGnb};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent};
use rusty_core_types::PduSessionId;
use rusty_core_ue::{Command, Downlink, Event, Message, Phone, Timer, Uplink};

use common::{Bench, PHONE, USER, challenge};
use moving::{EAST, PRIVATE, WEST, moving_config};

/// What the phone sent, and what it reported.
#[derive(Default, Debug, PartialEq)]
struct Log(Vec<(NodeId, Uplink)>, Vec<Event>);

impl Observer<Phone> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } if event.node == PHONE => {
                if let Message::Uplink(uplink) = message.with_keys() {
                    self.0.push((to, uplink.clone()));
                }
            }
            EventKind::Reported(Event::Measured { .. }) => {}
            EventKind::Reported(event) => self.1.push(event.clone()),
            _ => {}
        }
    }
}

/// A gNB says this, or nobody anything. Then some time passes.
fn hear(bench: &mut Bench, said: Option<(NodeId, Downlink)>, millis: u64) -> Log {
    let mut log = Log::default();
    if let Some((from, downlink)) = said {
        let message = Message::Downlink(downlink);
        bench.sim.send(from, PHONE, message, &mut log);
    }
    let end = bench.sim.now().after(Duration::from_millis(millis));
    bench.sim.run_until(end, &mut log);
    let saved = serde_json::to_string(&bench.sim).unwrap();
    bench.sim = serde_json::from_str(&saved).unwrap();
    log
}

fn registered() -> Bench {
    Bench::registered_with(moving_config())
}

fn sessions(numbers: &[u8]) -> Vec<PduSessionId> {
    let numbers = numbers.iter();
    numbers.map(|it| PduSessionId::new(*it).unwrap()).collect()
}

fn use_second(gnb: NodeId, identity: u16, counter: u16) -> Downlink {
    Downlink::UseSecond {
        gnb,
        command: SecondGnbCommand { identity },
        counter,
        sessions: sessions(&[1]),
    }
}

/// The key that the phone has with its gNB after it has registered.
fn first_key() -> KGnb {
    KGnb::derive(&challenge(1).1.k_amf, 0)
}

/// The phone answers its gNB and goes to the second one.
fn goes([first, second]: [NodeId; 2], identity: u16, key: &KGnb) -> Log {
    let code = *arrival_code(key).as_bytes();
    let sent = vec![
        (first, Uplink::UsesSecond { identity }),
        (
            second,
            Uplink::Arrive {
                identity,
                code,
                stays: true,
            },
        ),
    ];
    Log(sent, vec![])
}

const fn arrived(gnb: NodeId) -> (NodeId, Downlink) {
    (gnb, Downlink::Arrived)
}

/// The gNB in the west is the first one, and that in the east the second.
fn with_both() -> Bench {
    let mut bench = registered();
    let log = hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 0);
    let key = first_key().for_second_gnb(3);
    assert_eq!(log, goes([WEST, EAST], 7, &key));
    assert_eq!(bench.phone().second_gnb(), None);
    let log = hear(&mut bench, Some(arrived(EAST)), 5000);
    let uses = Event::UsesSecondGnb { gnb: EAST };
    assert_eq!(log, Log(vec![], vec![uses]));
    assert_eq!(second(&bench), Some((EAST, sessions(&[1]))));
    bench
}

fn second(bench: &Bench) -> Option<(NodeId, Vec<PduSessionId>)> {
    let (gnb, sessions) = bench.phone().second_gnb()?;
    Some((gnb, sessions.to_vec()))
}

/// TS 37.340 §10.2.2.
#[test]
fn uses_two_gnbs() {
    let mut bench = with_both();
    assert_eq!(bench.phone().gnb(), WEST);
    let serves = Downlink::SecondServes(sessions(&[2, 3]));
    let nothing = Log::default();
    assert_eq!(hear(&mut bench, Some((WEST, serves.clone())), 0), nothing);
    assert_eq!(second(&bench), Some((EAST, sessions(&[2, 3]))));
    // Only the first one can say so.
    let unexpected = Log(vec![], vec![Event::Unexpected { from: EAST }]);
    assert_eq!(
        hear(&mut bench, Some((EAST, serves.clone())), 0),
        unexpected
    );
    assert_eq!(hear(&mut bench, Some(arrived(EAST)), 0), unexpected);
    let done = hear(&mut bench, Some((WEST, Downlink::LeaveSecond)), 0);
    assert_eq!(done, nothing);
    assert_eq!(second(&bench), None);
    assert_eq!(hear(&mut bench, Some(arrived(EAST)), 0), unexpected);
    let unexpected = Log(vec![], vec![Event::Unexpected { from: WEST }]);
    assert_eq!(hear(&mut bench, Some((WEST, serves)), 0), unexpected);
}

/// TS 33.501 §6.10.3.1: the key comes from that which the first gNB has at the moment.
#[test]
fn the_key_for_the_second_gnb_follows_the_first() {
    let mut bench = with_both();
    let hand_over = Downlink::HandOver {
        to: EAST,
        command: HandoverCommand {
            identity: 1,
            chaining_count: ChainingCount::default(),
            has_new_key: false,
        },
        without: vec![],
    };
    hear(&mut bench, Some((WEST, hand_over)), 0);
    // It has left the second one with the first.
    assert_eq!(second(&bench), None);
    hear(&mut bench, Some(arrived(EAST)), 0);
    let cell = TargetCell::new(3, 632_628).unwrap();
    let key = first_key().for_target(cell).for_second_gnb(0);
    let log = hear(&mut bench, Some((EAST, use_second(WEST, 2, 0))), 0);
    assert_eq!(log, goes([EAST, WEST], 2, &key));
}

/// The first gNB has another key, or takes another second gNB.
#[test]
fn a_later_command_replaces_the_earlier_one() {
    for gnb in [EAST, PRIVATE] {
        let mut bench = registered();
        hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 500);
        let log = hear(&mut bench, Some((WEST, use_second(gnb, 8, 4))), 900);
        let key = first_key().for_second_gnb(4);
        assert_eq!(log, goes([WEST, gnb], 8, &key));
        hear(&mut bench, Some(arrived(gnb)), 5000);
        assert_eq!(second(&bench), Some((gnb, sessions(&[1]))));
    }
}

/// TS 38.331 §5.7.3.
#[test]
fn tells_the_first_gnb_that_the_second_one_is_lost() {
    let lost = Log(
        vec![(WEST, Uplink::LostSecond { identity: 7 })],
        vec![Event::LostSecondGnb],
    );
    // T304 expires.
    let mut bench = registered();
    hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 999);
    assert_eq!(hear(&mut bench, None, 1), lost);
    assert_eq!(hear(&mut bench, None, 5000), Log::default());
    // The second gNB does not know the phone, or not any more.
    for refusal in [Downlink::Release, Downlink::NoConnection] {
        let mut bench = registered();
        hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 0);
        let log = hear(&mut bench, Some((EAST, refusal.clone())), 5000);
        assert_eq!(log, lost);
        let mut bench = with_both();
        let log = hear(&mut bench, Some((EAST, refusal)), 5000);
        assert_eq!(log, lost);
        assert_eq!(second(&bench), None);
        assert!(bench.phone().is_registered());
    }
}

#[test]
fn a_phone_that_cannot_have_a_second_gnb_says_so() {
    let refusal = Log(
        vec![(WEST, Uplink::LostSecond { identity: 7 })],
        vec![Event::Unexpected { from: WEST }],
    );
    let mut idle = registered();
    idle.radio(Downlink::Release);
    // One that does not move, one without a connection, and one that has no key yet.
    let still = Bench::registered();
    let unknown = Bench::registering_with(moving_config());
    for mut bench in [still, idle, unknown] {
        let log = hear(&mut bench, Some((WEST, use_second(EAST, 7, 3))), 0);
        assert_eq!(log, refusal);
        assert_eq!(second(&bench), None);
    }
}

#[test]
fn without_a_connection_there_is_no_second_gnb() {
    let mut bench = with_both();
    bench.radio(Downlink::Release);
    assert_eq!(second(&bench), None);
    // It drops the connection and makes another one at once.
    let mut bench = with_both();
    bench.send(USER, Message::Command(Command::Register));
    assert_eq!(second(&bench), None);
    let log = hear(&mut bench, None, 5000);
    assert!(!log.1.contains(&Event::LostSecondGnb), "{log:?}");
}
