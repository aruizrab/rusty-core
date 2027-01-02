//! What a gNB does with more phones than it takes (TS 38.331 §5.3.15).

mod common;

use common::{AMF, Bench, Did, GNB, OTHER_PHONE, PHONE, connect, nas, setup_response};
use rusty_core_codec::ngap::{
    self, LoadReduction, OverloadAction, OverloadResponse, OverloadStart, OverloadStop,
    RrcEstablishmentCause,
};
use rusty_core_gnb::{Downlink, Event, Message, Uplink};
use rusty_core_node::{NodeId, Time};
use rusty_core_types::collections::BTreeSet;

impl Bench {
    fn take_at_most(&mut self, phones: u32) {
        let gnb = self.0.node_mut(GNB).expect("the gNB exists");
        gnb.set_most_phones(Some(phones));
    }
}

/// How long the phone has to wait, if the cell had no room for it and nothing else happened.
#[track_caller]
fn turned_away(did: &[Did], phone: NodeId) -> u8 {
    let [Did::Reported(Event::Refused), rest @ ..] = did else {
        panic!("{did:?}");
    };
    held_back(rest, phone)
}

/// The same if the AMF has too much to do. No limit of the cell refused the phone.
#[track_caller]
fn held_back(did: &[Did], phone: NodeId) -> u8 {
    let [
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

fn start(action: OverloadAction, percent: Option<u8>) -> OverloadStart {
    OverloadStart {
        response: Some(OverloadResponse(action)),
        reduction: percent.and_then(LoadReduction::new),
    }
}

fn connect_for(cause: RrcEstablishmentCause) -> Uplink {
    Uplink::Connect {
        can_use_two: false,
        cause,
        s_tmsi: None,
        nas: nas(0x4C),
        attempt: None,
    }
}

/// How many of 1,000 attempts reach the AMF.
fn of_a_thousand(bench: &mut Bench, cause: RrcEstablishmentCause) -> usize {
    let mut attempts = (0..1000).map(|_| {
        let did = bench.phone(PHONE, connect_for(cause));
        is_connected(&did)
    });
    attempts.by_ref().filter(|connected| *connected).count()
}

/// TS 38.413 §8.7.7.2.
#[test]
fn an_amf_with_too_much_to_do_chooses_who_can_come() {
    use OverloadAction as Action;
    use RrcEstablishmentCause as Why;
    let all = Why::ALL;
    for (action, refused) in [
        (
            Action::RejectMoData,
            &[Why::MoData, Why::MoVoiceCall, Why::MoVideoCall, Why::MoSms][..],
        ),
        (
            Action::RejectSignalling,
            &[
                Why::MoSignalling,
                Why::MoData,
                Why::MoVoiceCall,
                Why::MoVideoCall,
                Why::MoSms,
            ],
        ),
    ] {
        for cause in all {
            let mut bench = Bench::ready();
            let did = bench.amf(start(action, None));
            let reduction = None;
            assert_eq!(did, [Did::Reported(Event::AmfOverloaded { reduction })]);
            let did = bench.phone(PHONE, connect_for(*cause));
            assert_ne!(is_connected(&did), refused.contains(cause), "{cause:?}");
            if refused.contains(cause) {
                held_back(&did, PHONE);
            }
        }
    }
    for (action, permitted) in [
        (
            Action::PermitEmergencyAndMt,
            &[Why::Emergency, Why::MtAccess][..],
        ),
        (
            Action::PermitHighPriorityAndMt,
            &[
                Why::HighPriorityAccess,
                Why::MtAccess,
                Why::MpsPriorityAccess,
                Why::McsPriorityAccess,
                Why::MoExceptionData,
            ],
        ),
    ] {
        for cause in all {
            let mut bench = Bench::ready();
            bench.amf(start(action, None));
            let did = bench.phone(PHONE, connect_for(*cause));
            assert_eq!(is_connected(&did), permitted.contains(cause), "{cause:?}");
        }
    }
}

#[test]
fn a_part_of_them_gets_in_until_the_amf_recovers() {
    let mut bench = Bench::ready();
    bench.amf(start(OverloadAction::RejectSignalling, Some(75)));
    let come = of_a_thousand(&mut bench, RrcEstablishmentCause::MoData);
    assert!((200..300).contains(&come), "{come}");
    // The newest message counts, also after a pause.
    bench.amf(start(OverloadAction::RejectSignalling, Some(99)));
    bench.save_and_load();
    let come = of_a_thousand(&mut bench, RrcEstablishmentCause::MoData);
    assert!((1..40).contains(&come), "{come}");

    assert_eq!(
        bench.amf(OverloadStop {}),
        [Did::Reported(Event::AmfRecovered)]
    );
    assert_eq!(
        of_a_thousand(&mut bench, RrcEstablishmentCause::MoData),
        1000
    );
}

/// It is not known which phones it is about.
#[test]
fn nobody_is_turned_away_without_an_action() {
    let mut bench = Bench::ready();
    let did = bench.amf(OverloadStart {
        response: None,
        reduction: LoadReduction::new(99),
    });
    assert_eq!(did, [Did::Reported(Event::AmfRecovered)]);
    assert_eq!(
        of_a_thousand(&mut bench, RrcEstablishmentCause::MoData),
        1000
    );
}

#[test]
fn an_amf_that_comes_back_has_to_say_it_again() {
    let mut bench = Bench::ready();
    bench.amf(start(OverloadAction::RejectSignalling, None));
    held_back(&bench.phone(PHONE, connect()), PHONE);
    bench.send(AMF, Message::N2Lost);
    bench.run_until(Time::from_nanos(60_000_000_000));
    bench.amf(setup_response());
    assert!(bench.gnb().is_ready());
    assert!(is_connected(&bench.phone(PHONE, connect())));
}

/// Before the setup, it makes no sense (TS 38.413 §10.4).
#[test]
fn a_gnb_that_is_not_ready_refuses_it() {
    let mut bench = Bench::new();
    for message in [
        ngap::Message::from(start(OverloadAction::RejectSignalling, None)),
        OverloadStop {}.into(),
    ] {
        let did = bench.amf(message);
        assert!(
            did.iter()
                .any(|did| matches!(did, Did::ToAmf(ngap::Message::ErrorIndication(_)))),
            "{did:?}"
        );
    }
}
