//! Phones that rest. Their gNB decides that, and the AMF gives it what it needs for that (TS 23.501
//! §5.3.3.2.5, TS 38.413 §9.3.1.15).

use std::time::Duration;

use rusty_core_amf::{Config, Event, Message as Sent, Rest};
use rusty_core_codec::{
    nas::SecurityModeComplete,
    ngap::{
        self, InactiveAssistance, InactiveReports, InitialContextSetupRequest, PeriodicUpdate,
        RanUeNgapId, RrcInactiveTransitionReport, RrcState,
    },
};
use rusty_core_types::Guti;

use crate::{
    handover::{answer_all, prepare, with_sessions_in},
    network::*,
    path_switch::{done, moved},
    recovery::protected,
    service,
    update::{accept, changed},
};

const ALL: [Rest; 3] = [Rest::No, Rest::Yes, Rest::Reported];

fn network(rest: Rest) -> Network {
    Network::with_config(Config { rest, ..config() })
}

type Told = (Option<InactiveAssistance>, Option<InactiveReports>);

/// What the AMF tells a gNB about a phone with this identity in this area.
fn expected(rest: Rest, guti: Guti, area: &str) -> Told {
    let assistance = InactiveAssistance {
        index: guti.s_tmsi().into(),
        drx: None,
        periodic_update: PeriodicUpdate::Seconds(3600),
        areas: vec![area.parse().unwrap()],
    };
    match rest {
        Rest::No => (None, None),
        Rest::Yes => (Some(assistance), None),
        Rest::Reported => (Some(assistance), Some(InactiveReports::Each)),
    }
}

fn set_up(log: &Log) -> &InitialContextSetupRequest {
    match &log.n2[..] {
        [ngap::Message::InitialContextSetupRequest(setup)] => setup,
        other => panic!("unexpected {other:?}"),
    }
}

fn guti_of(network: &Network) -> Guti {
    network.amf().registration(supi()).unwrap().guti
}

#[test]
fn a_gnb_learns_it_when_the_phone_connects() {
    for rest in ALL {
        let (mut network, mut phone) = network(rest).secure();
        let log = network.finish(&mut phone, SecurityModeComplete::default());
        let setup = set_up(&log);
        let guti = open_accept(&mut phone, &log).guti.unwrap();
        let told = (setup.assistance.clone(), setup.reports);
        assert_eq!(told, expected(rest, guti, "999-70-000001"));

        let (mut network, mut phone) = self::network(rest).register();
        let request = service::wish(&network, None);
        let guti = guti_of(&network);
        network.leave();
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        let setup = set_up(&log);
        let told = (setup.assistance.clone(), setup.reports);
        assert_eq!(told, expected(rest, guti, "999-70-000001"));
    }
}

/// The timer of phones has a unit that the one for gNBs has not (TS 24.008 §10.5.7.4a and TS 38.413
/// §9.3.3.24).
#[test]
fn a_gnb_learns_any_time_after_which_a_phone_updates() {
    let units = [2, 30, 60, 600, 3600, 36_000, 320 * 3600];
    for seconds in units.into_iter().flat_map(|unit| [unit, 31 * unit]) {
        let (mut network, mut phone) = Network::with_config(Config {
            rest: Rest::Yes,
            periodic_update: Duration::from_secs(seconds),
            ..config()
        })
        .secure();
        let log = network.finish(&mut phone, SecurityModeComplete::default());
        let told = set_up(&log).assistance.as_ref().unwrap().periodic_update;
        let expected = u32::try_from(seconds.min(310 * 3600)).unwrap();
        assert_eq!(told, PeriodicUpdate::Seconds(expected), "{seconds}");
    }
}

/// The phone updates its registration on the connection that it has, and gets another identity.
#[test]
fn a_gnb_learns_the_new_identity() {
    for rest in ALL {
        let (mut network, mut phone) = network(rest).register();
        let before = guti_of(&network);
        let mut log = network.uplink(protected(&mut phone, changed(&network, None)));
        let told = log
            .n2
            .pop_if(|it| it.name() == "UeContextModificationRequest");
        let guti = accept(&mut phone, &log).guti.unwrap();
        assert_ne!(guti, before);
        let Some(ngap::Message::UeContextModificationRequest(request)) = told else {
            assert_eq!(rest, Rest::No);
            continue;
        };
        assert_eq!(request.ue_ambr, None);
        assert_eq!(request.ran_ue_id, network.ran_id());
        let told = (request.assistance, request.reports);
        assert_ne!(rest, Rest::No);
        assert_eq!(told, expected(rest, guti, "999-70-000001"));
    }
}

#[test]
fn the_next_gnb_learns_it() {
    for rest in ALL {
        let (mut network, _) = with_sessions_in(network(rest));
        let expected = expected(rest, guti_of(&network), "999-70-000002");
        let request = prepare(&mut network);
        assert_eq!((request.assistance, request.reports), expected);

        let (mut network, _) = with_sessions_in(self::network(rest));
        let request = moved(&network, &[5, 6], &[]);
        let asked = network.n2_from(OTHER_GNB, request);
        let log = answer_all(&mut network, &asked, [done(1), done(2)]);
        let [ngap::Message::PathSwitchRequestAcknowledge(answer)] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        assert_eq!((answer.assistance.clone(), answer.reports), expected);
    }
}

/// The phone has not said yet that it got it.
#[test]
fn the_next_gnb_learns_the_newest_identity() {
    let (mut network, mut phone) = with_sessions_in(network(Rest::Yes));
    let before = guti_of(&network);
    let mut log = network.uplink(protected(&mut phone, changed(&network, None)));
    log.n2.pop();
    let guti = accept(&mut phone, &log).guti.unwrap();
    assert_ne!(guti, before);
    let request = moved(&network, &[5, 6], &[]);
    let asked = network.n2_from(OTHER_GNB, request);
    let log = answer_all(&mut network, &asked, [done(1), done(2)]);
    let Some(ngap::Message::PathSwitchRequestAcknowledge(answer)) = log.n2.first() else {
        panic!("unexpected {:?}", log.n2);
    };
    let (expected, _) = expected(Rest::Yes, guti, "999-70-000002");
    assert_eq!(answer.assistance, expected);
}

/// TS 38.413 §8.3.5.
#[test]
fn gnbs_report_which_phones_rest() {
    let (mut network, _) = network(Rest::Reported).register();
    let report = |network: &Network, state| RrcInactiveTransitionReport {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        state: Some(state),
        location: Some(location(1)),
    };
    for (state, event) in [
        (RrcState::Inactive, Event::Rests(network.id)),
        (RrcState::Connected, Event::RestsNoMore(network.id)),
    ] {
        let log = network.n2(report(&network, state));
        log.assert_silent();
        assert_eq!(log.reported, [event]);
    }
    // A later version of NGAP can have more states.
    let octets = |state| {
        ngap::Message::from(report(&network, state))
            .encode()
            .unwrap()
    };
    let mut later = octets(RrcState::Inactive);
    let state = (later.iter().zip(octets(RrcState::Connected))).position(|(a, b)| *a != b);
    later[state.unwrap()] |= 0x80;
    let log = network.send(GNB, Sent::N2(later));
    assert_eq!(log.reported, [Event::Ignored]);

    // It is about no phone of this gNB.
    let wrong = RrcInactiveTransitionReport {
        ran_ue_id: RanUeNgapId(99),
        ..report(&network, RrcState::Inactive)
    };
    let log = network.n2(wrong);
    assert!(!log.reported.contains(&Event::Rests(network.id)));
    assert!(matches!(log.n2[..], [ngap::Message::ErrorIndication(_)]));
}
