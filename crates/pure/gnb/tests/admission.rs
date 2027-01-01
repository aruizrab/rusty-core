//! What a gNB does with more phones than it takes (TS 38.331 §5.3.15).

mod common;

use common::{Bench, Did, GNB, OTHER_PHONE, PHONE, connect, nas};
use rusty_core_codec::ngap::RrcEstablishmentCause;
use rusty_core_gnb::{Downlink, Event, Uplink};
use rusty_core_node::NodeId;
use rusty_core_types::collections::BTreeSet;

impl Bench {
    fn take_at_most(&mut self, phones: u32) {
        let gnb = self.0.node_mut(GNB).expect("the gNB exists");
        gnb.set_most_phones(Some(phones));
    }
}

/// How long the phone has to wait, if this is all that happened after another event.
#[track_caller]
fn turned_away(did: &[Did], phone: NodeId) -> u8 {
    let [
        Did::Reported(Event::Refused),
        Did::ToPhone(to, Downlink::Reject { wait: Some(wait) }),
        report,
    ] = did
    else {
        panic!("{did:?}");
    };
    let wait = *wait;
    assert_eq!(*to, phone);
    let expected = Event::PhoneRejected {
        phone,
        wait: Some(wait),
    };
    assert_eq!(*report, Did::Reported(expected));
    wait
}

fn is_connected(did: &[Did]) -> bool {
    matches!(
        did,
        [
            ..,
            Did::ToAmf(_),
            Did::Reported(Event::PhoneConnected { .. })
        ]
    )
}

#[test]
fn a_full_cell_turns_phones_away_until_one_leaves() {
    let mut bench = Bench::ready();
    bench.take_at_most(1);
    assert!(is_connected(&bench.phone(PHONE, connect())));

    // Only the first refusal says that the cell is full.
    let did = bench.phone(OTHER_PHONE, connect());
    assert_eq!(did[0], Did::Reported(Event::Full));
    let mut waits = BTreeSet::from([turned_away(&did[1..], OTHER_PHONE)]);
    bench.save_and_load();
    for _ in 0..200 {
        let did = bench.phone(OTHER_PHONE, connect());
        waits.insert(turned_away(&did, OTHER_PHONE));
    }
    assert_eq!(waits, (1..=16).collect());

    // Who is there can connect again, because it gives its place back first.
    assert!(is_connected(&bench.phone(PHONE, connect())));

    let did = bench.phone(PHONE, Uplink::Release);
    assert_eq!(did.last(), Some(&Did::Reported(Event::Free)));
    assert!(is_connected(&bench.phone(OTHER_PHONE, connect())));
}

#[test]
fn some_get_in_anyway() {
    for (cause, gets_in) in [
        (RrcEstablishmentCause::Emergency, true),
        (RrcEstablishmentCause::HighPriorityAccess, true),
        (RrcEstablishmentCause::MpsPriorityAccess, true),
        (RrcEstablishmentCause::McsPriorityAccess, true),
        (RrcEstablishmentCause::MtAccess, true),
        (RrcEstablishmentCause::MoSignalling, false),
        (RrcEstablishmentCause::MoData, false),
        (RrcEstablishmentCause::MoVoiceCall, false),
        (RrcEstablishmentCause::MoSms, false),
    ] {
        let mut bench = Bench::ready();
        bench.take_at_most(0);
        let nas = nas(0x4C);
        let s_tmsi = None;
        let did = bench.phone(
            PHONE,
            Uplink::Connect {
                cause,
                s_tmsi,
                nas,
                attempt: None,
                can_use_two: false,
            },
        );
        assert_eq!(is_connected(&did), gets_in, "{cause:?}");
    }
}

#[test]
fn nobody_has_to_leave_when_the_limit_falls() {
    let mut bench = Bench::ready();
    bench.take_at_most(2);
    for phone in [PHONE, OTHER_PHONE] {
        assert!(is_connected(&bench.phone(phone, connect())));
    }
    bench.take_at_most(1);
    assert_eq!(bench.gnb().known_phones(), 2);
    let third = NodeId::new(PHONE.group(), 99);
    let did = bench.phone(third, connect());
    turned_away(&did[1..], third);
    // One is still as many as it takes.
    let did = bench.phone(PHONE, Uplink::Release);
    assert!(!did.contains(&Did::Reported(Event::Free)), "{did:?}");
    let did = bench.phone(OTHER_PHONE, Uplink::Release);
    assert_eq!(did.last(), Some(&Did::Reported(Event::Free)));
}
