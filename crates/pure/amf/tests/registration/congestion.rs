//! What the AMF refuses while it gets more messages than it can handle (TS 24.501 §5.3.9).

use std::{num::NonZeroU16, time::Duration};

use rusty_core_amf::{Config, Event, Failure, Message as Sent, NsacfChoice};
use rusty_core_codec::{
    nas::{
        self, AccessType, DeregistrationRequest, GmmCause, MobileIdentity, RegistrationKind,
        RegistrationRequest, SecurityModeComplete, ServiceType,
    },
    ngap::{
        self, Cause, CauseNas, InitialUeMessage, NasPdu, OverloadAction, OverloadResponse,
        RrcEstablishmentCause, UplinkNasTransport,
    },
    sbi::{
        OverloadControl, RecoveryTime, RequestId, Response, VALIDITY, nausf, neir, nnsacf, nnssf,
        npcf,
        nsmf::{self, SmContextRef},
        nudm,
    },
};
use rusty_core_node::NodeId;
use rusty_core_types::collections::BTreeSet;

use crate::{
    data_sessions::{creation, later, open, read, registered_in, say, wish, with_sessions},
    deregistration::OPERATOR,
    handover,
    network::*,
    paging::packets_wait,
    service,
    update::changed,
};

const MINUTE: u16 = 60;

fn overloaded(network: &mut Network, is_overloaded: bool) {
    let log = network.send(OPERATOR, Sent::Overloaded(is_overloaded));
    log.assert_silent();
    assert_eq!(log.reported, []);
}

/// How long the phone has to stay away. Nobody but the phone and its gNB hears of it.
#[track_caller]
fn wait(log: &Log, message: nas::Message) -> u16 {
    let (cause, wait) = match message {
        nas::Message::RegistrationReject(reject) => (reject.cause, reject.wait),
        nas::Message::ServiceReject(reject) => (reject.cause, reject.wait),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(cause, GmmCause::Congestion);
    assert_eq!(log.release_cause(), Cause::Nas(CauseNas::NormalRelease));
    assert_eq!(
        (log.n2.len(), &log.ausf[..], &log.udm[..]),
        (2, &[][..], &[][..])
    );
    assert_eq!(log.smf, []);
    wait.map(NonZeroU16::get).unwrap()
}

fn is_refused(log: &Log) -> bool {
    log.reported.iter().any(|event| {
        matches!(
            event,
            Event::ServiceRefused {
                cause: GmmCause::Congestion,
                ..
            } | Event::NotRegistered {
                reason: Failure::Rejected(GmmCause::Congestion),
                ..
            }
        )
    })
}

/// They do not come back together.
#[test]
fn new_phones_are_told_different_times() {
    let mut network = Network::new();
    overloaded(&mut network, true);
    let mut times = BTreeSet::new();
    for _ in 0..50 {
        let log = network.connect(request());
        assert_eq!(log.failure(), Failure::Rejected(GmmCause::Congestion));
        times.insert(wait(&log, log.plain()));
        network.assert_released();
    }
    assert!(times.len() > 10, "{times:?}");
    assert!(
        times
            .iter()
            .all(|time| (15 * MINUTE..=30 * MINUTE).contains(time))
    );

    overloaded(&mut network, false);
    let log = network.connect(request());
    assert!(!is_refused(&log));
    network.authenticate(&log);
}

#[test]
fn nobody_is_turned_away_if_the_configuration_says_so() {
    let mut network = Network::with_config(Config {
        back_off: None,
        ..config()
    });
    overloaded(&mut network, true);
    assert!(!is_refused(&network.connect(request())));
}

/// The phone is still registered, with its keys and its sessions, and can go on when the time is over.
#[test]
fn a_registered_phone_stays_so() {
    let (mut network, mut phone) = with_sessions();
    let service = service::wish(&network, None);
    let periodic = RegistrationRequest {
        kind: RegistrationKind::PeriodicUpdate,
        ..changed(&network, None)
    };
    let moved = changed(&network, None);
    network.disconnect();
    overloaded(&mut network, true);
    for request in [service.clone().into(), periodic.into(), moved.into()] {
        let request: nas::InitialMessage = request;
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        assert!(is_refused(&log));
        wait(&log, phone.open(log.nas()).unwrap());
        network.disconnect();
        assert_eq!(network.amf().registered_phones(), 1);
    }
    let sessions = network.amf().data_sessions().count();
    overloaded(&mut network, false);
    let log = network.connect_in(1, phone.protect_initial(service).unwrap());
    assert!(log.reported.contains(&Event::Recognized(network.id)));
    assert!(!is_refused(&log));
    assert_eq!(network.amf().data_sessions().count(), sessions);
}

/// Those that have priority, and those that the network calls.
#[test]
fn urgent_phones_get_in() {
    let causes = [
        (RrcEstablishmentCause::Emergency, false),
        (RrcEstablishmentCause::HighPriorityAccess, false),
        (RrcEstablishmentCause::MpsPriorityAccess, false),
        (RrcEstablishmentCause::McsPriorityAccess, false),
        (RrcEstablishmentCause::MtAccess, false),
        (RrcEstablishmentCause::MoSignalling, true),
        (RrcEstablishmentCause::MoData, true),
        (RrcEstablishmentCause::MoVoiceCall, true),
    ];
    for (cause, refused) in causes {
        let mut network = Network::new();
        overloaded(&mut network, true);
        let log = network.n2(InitialUeMessage {
            establishment_cause: Some(cause),
            ..first_message(1, encoded(request()))
        });
        assert_eq!(is_refused(&log), refused, "{cause:?}");
    }

    // Or if it says so itself.
    let mut network = Network::new();
    overloaded(&mut network, true);
    let emergency = RegistrationRequest {
        kind: RegistrationKind::Emergency,
        ..request()
    };
    assert!(!is_refused(&network.connect(emergency)));

    let kinds = [
        (ServiceType::MobileTerminated, false),
        (ServiceType::Emergency, false),
        (ServiceType::EmergencyFallback, false),
        (ServiceType::HighPriority, false),
        (ServiceType::Signalling, true),
        (ServiceType::Data, true),
    ];
    for (kind, refused) in kinds {
        let (mut network, mut phone) = with_sessions();
        let request = nas::ServiceRequest {
            kind,
            ..service::wish(&network, None)
        };
        network.disconnect();
        overloaded(&mut network, true);
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        assert_eq!(is_refused(&log), refused, "{kind:?}");
    }
}

/// Whatever it says that it comes for.
#[test]
fn a_phone_that_is_called_gets_in() {
    let (mut network, mut phone) = with_sessions();
    let request = service::wish(&network, None);
    network.disconnect();
    overloaded(&mut network, true);
    packets_wait(&mut network, 5);
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    assert!(!is_refused(&log));
}

/// And phones may always leave.
#[test]
fn whoever_is_connected_goes_on() {
    let mut network = Network::new();
    network.connect(request());
    overloaded(&mut network, true);
    // The phone wants something else before the AMF knows who it is (TS 24.501 §5.5.1.2.8 d).
    let other = RegistrationRequest {
        requested_slices: Some(slices(&["1"])),
        ..request()
    };
    let asked = network.uplink(encoded(other));
    assert!(!is_refused(&asked));
    let log = network.authenticate(&asked);
    let mut phone = phone(rusty_core_crypto::NasAlgorithm::Aes);
    phone.open(log.nas()).unwrap();
    let log = network.finish(&mut phone, nas::SecurityModeComplete::default());
    let guti = open_accept(&mut phone, &log).guti.unwrap();
    network.uplink(phone.protect(&nas::RegistrationComplete.into()).unwrap());
    let update = changed(&network, None);
    let log = network.uplink(phone.protect(&update.into()).unwrap());
    assert!(!is_refused(&log));

    network.disconnect();
    let leaves = DeregistrationRequest {
        switch_off: false,
        access: AccessType::ThreeGpp,
        key_set: nas::KeySet::native(0),
        identity: MobileIdentity::Guti(guti),
    };
    network.connect_in(1, phone.protect_initial(leaves).unwrap());
    assert_eq!(network.amf().registered_phones(), 0);
}

/// A phone that has to stay away for long cannot say that it is still there (§5.3.7). One that comes back soon has as
/// much time as always.
#[test]
fn the_amf_does_not_give_up_a_phone_that_it_told_to_wait() {
    let seconds = Duration::from_secs;
    for back_off in [60 * 60, 10] {
        let periodic_update = seconds(60);
        let network = Network::with_config(Config {
            periodic_update,
            back_off: Some(seconds(back_off)),
            ..config()
        });
        let (mut network, mut phone) = network.register();
        let request = changed(&network, None);
        network.disconnect();
        overloaded(&mut network, true);
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        let told = wait(&log, phone.open(log.nas()).unwrap());
        network.disconnect();
        // Once until it can say something, and once until it should have done so, each with 4 minutes more.
        let silent =
            periodic_update.max(seconds(told.into())) + periodic_update + seconds(8 * 60 - 1);
        network.wait(silent);
        assert_eq!(network.amf().registered_phones(), 1, "{back_off}");
        network.wait(seconds(2));
        assert_eq!(network.amf().registered_phones(), 0, "{back_off}");
    }
}

/// What the gNBs were asked in one step, which is the same for all.
#[track_caller]
fn asked(log: &Log) -> Option<u8> {
    let [first, others @ ..] = &log.n2[..] else {
        panic!("nobody was asked");
    };
    assert!(others.iter().all(|other| other == first));
    match first {
        ngap::Message::OverloadStart(start) => {
            // A gNB cannot tell phones that want to leave from the others, so it may turn them away too.
            let action = OverloadResponse(OverloadAction::RejectSignalling);
            assert_eq!(start.response, Some(action));
            Some(start.reduction.unwrap().percent())
        }
        ngap::Message::OverloadStop(_) => None,
        other => panic!("unexpected {other:?}"),
    }
}

/// TS 38.413 §8.7.7 and §8.7.8, TS 23.501 §5.19.5.2.
#[test]
fn the_gnbs_turn_away_more_until_it_is_over_and_then_fewer() {
    let second = Duration::from_secs(1);
    let mut network = Network::with_config(Config {
        ask_gnbs: Some(second),
        ..config()
    });
    let log = network.send(OPERATOR, Sent::Overloaded(true));
    assert_eq!(asked(&log), Some(50));
    // Hearing it twice changes nothing.
    let log = network.send(OPERATOR, Sent::Overloaded(true));
    log.assert_silent();
    for percent in [75, 88, 94, 97, 99] {
        assert_eq!(asked(&network.wait(second)), Some(percent));
    }
    network.wait(3 * second).assert_silent();

    let log = network.send(OPERATOR, Sent::Overloaded(false));
    log.assert_silent();
    for percent in [97, 94] {
        assert_eq!(asked(&network.wait(second)), Some(percent));
    }
    // It can get worse again in between.
    network
        .send(OPERATOR, Sent::Overloaded(true))
        .assert_silent();
    assert_eq!(asked(&network.wait(second)), Some(97));
    network.send(OPERATOR, Sent::Overloaded(false));
    for percent in [94, 88, 75, 50] {
        assert_eq!(asked(&network.wait(second)), Some(percent));
    }
    assert_eq!(asked(&network.wait(second)), None);
    network.wait(10 * second).assert_silent();
}

/// A function says with an answer that others should hold back this share of what they want to ask.
fn tells(network: &mut Network, from: NodeId, reduction: u8) {
    let overload = Some(OverloadControl {
        timestamp: network.sim.now(),
        reduction,
        validity: VALIDITY,
    });
    let id = RequestId(u64::MAX);
    let message = match from {
        AUSF => {
            let refused = Err(nausf::Error::ContextNotFound);
            let answer = nausf::Message::ConfirmResponse(Response::to(id, refused));
            Sent::Nausf(answer.telling(overload))
        }
        UDM => {
            let answer = nudm::Message::ConfirmAuthResponse(Response::to(id, Ok(())));
            Sent::Nudm(answer.telling(overload))
        }
        NSACF => {
            let answer = nnsacf::Message::UpdatePhonesResponse(Response::to(id, Ok(Vec::new())));
            Sent::Nnsacf(answer.telling(overload))
        }
        NSSF => {
            let answer = nnssf::Message::DeleteAvailabilityResponse(Response::to(id, Ok(())));
            Sent::Nnssf(answer.telling(overload))
        }
        EIR => {
            let answer = Response::to(id, Ok(neir::EquipmentStatus::Permitted));
            let answer = neir::Message::CheckEquipmentIdentityResponse(answer);
            Sent::Neir(answer.telling(overload))
        }
        PCF => {
            let answer = npcf::Message::DeleteAmPolicyResponse(Response::to(id, Ok(())));
            Sent::Npcf(answer.telling(overload))
        }
        _ => {
            let result = Err(nsmf::ReleaseError {
                error: nsmf::Error::ContextNotFound,
                recovery_time: RecoveryTime::ZERO,
            });
            let answer = nsmf::Message::ReleaseSmContextResponse(Response::to(id, result));
            Sent::Nsmf(answer.telling(overload))
        }
    };
    network.send(from, message).assert_silent();
}

/// TS 29.500 §6.4.3.5.2.
#[test]
fn new_phones_are_held_back_for_a_function_with_too_much_to_do() {
    for function in [AUSF, UDM] {
        let mut network = Network::new();
        tells(&mut network, function, 100);
        let log = network.connect(request());
        assert_eq!(log.failure(), Failure::Rejected(GmmCause::Congestion));
        assert!((15 * MINUTE..=30 * MINUTE).contains(&wait(&log, log.plain())));
        network.assert_released();
        // The information expires.
        network.wait(VALIDITY);
        assert!(!is_refused(&network.connect(request())));

        // Or the function says that it is over.
        let mut network = Network::new();
        tells(&mut network, function, 100);
        network.wait(Duration::from_secs(1));
        tells(&mut network, function, 0);
        assert!(!is_refused(&network.connect(request())));

        // About half of them.
        let mut network = Network::new();
        tells(&mut network, function, 50);
        let refused = (0..200).filter(|_| {
            let is_refused = is_refused(&network.connect(request()));
            network.disconnect();
            is_refused
        });
        let refused = refused.count();
        assert!((70..130).contains(&refused), "{refused}");
    }
    // Also for those that not every network has. The SMF has nothing to do with that.
    for (function, is_held_back) in [(NSSF, true), (EIR, true), (PCF, true), (SMF, false)] {
        let mut network = Network::with_config(Config {
            nssf: Some(NSSF),
            eir: Some(EIR),
            pcf: Some(PCF),
            ..config()
        });
        tells(&mut network, function, 100);
        let log = network.connect(request());
        assert_eq!(is_refused(&log), is_held_back, "{function}");
    }
}

/// The NSACF is only asked for some slices, so only phones that want those are turned away.
#[test]
fn phones_that_want_a_slice_are_held_back_for_the_nsacf() {
    for (limited, is_held_back) in [("1", true), ("2", false)] {
        let config = Config {
            nsacf: Some(NsacfChoice {
                nsacf: NSACF,
                slices: slices(&[limited]).into_iter().collect(),
            }),
            ..config()
        };
        let (mut network, mut phone) = Network::with_config(config).secure();
        tells(&mut network, NSACF, 100);
        let wants = RegistrationRequest {
            requested_slices: Some(slices(&["1"])),
            ..request()
        };
        let complete = SecurityModeComplete {
            container: Some(nas::NasContainer(encoded(wants))),
        };
        let log = network.finish(&mut phone, complete);
        assert_eq!(log.nsacf, []);
        assert_eq!(is_refused(&log), is_held_back);
        if is_held_back {
            assert_eq!(log.failure(), Failure::Rejected(GmmCause::Congestion));
            let nas::Message::RegistrationReject(reject) = phone.open(log.nas()).unwrap() else {
                panic!("unexpected {:?}", log.n2);
            };
            let wait = reject.wait.unwrap().get();
            assert!((15 * MINUTE..=30 * MINUTE).contains(&wait), "{wait}");
            network.assert_released();
        }
    }
}

/// Also once the AMF knows which slices it wants, and if it wants a data session later. But a call is only for what
/// waits, not for a new session.
#[test]
fn urgent_phones_are_not_held_back_for_others() {
    use RrcEstablishmentCause as Why;
    for (cause, registers, has_priority) in [
        (Why::Emergency, true, true),
        (Why::HighPriorityAccess, true, true),
        (Why::MpsPriorityAccess, true, true),
        (Why::McsPriorityAccess, true, true),
        (Why::MtAccess, true, false),
        (Why::MoSignalling, false, false),
    ] {
        let mut network = Network::with_config(Config {
            nsacf: Some(NsacfChoice {
                nsacf: NSACF,
                slices: slices(&["1"]).into_iter().collect(),
            }),
            ..config()
        });
        network.cause = cause;
        let (mut network, mut phone) = network.secure();
        tells(&mut network, NSACF, 100);
        let wants = RegistrationRequest {
            requested_slices: Some(slices(&["1"])),
            ..request()
        };
        let complete = SecurityModeComplete {
            container: Some(nas::NasContainer(encoded(wants))),
        };
        let log = network.finish(&mut phone, complete);
        assert_eq!(log.nsacf.len(), usize::from(registers), "{cause:?}");
        assert_eq!(is_refused(&log), !registers, "{cause:?}");

        let mut network = Network::new();
        network.cause = cause;
        let (mut network, mut phone) = network.register();
        tells(&mut network, SMF, 100);
        let log = say(&mut network, &mut phone, wish(5));
        assert_eq!(log.smf.len(), usize::from(has_priority), "{cause:?}");
        if has_priority {
            assert!(creation(&log.smf).operation.has_priority);
        }
    }
}

/// The new gNB does not say why the phone once connected.
#[test]
fn a_phone_keeps_its_priority_in_another_cell() {
    let mut network = Network::new();
    network.cause = RrcEstablishmentCause::HighPriorityAccess;
    let (mut network, mut phone) = handover::with_sessions_in(network);
    let id = handover::commanded(&mut network);
    network.n2_from(OTHER_GNB, handover::arrived(id));
    tells(&mut network, SMF, 100);
    let message = UplinkNasTransport {
        amf_ue_id: id,
        ran_ue_id: handover::NEW_RAN_ID,
        nas: NasPdu(phone.protect(&wish(9).into()).unwrap()),
        location: Some(location(2)),
    };
    let log = network.n2_from(OTHER_GNB, message);
    let asked = log.smf.iter().any(|sent| {
        matches!(sent, Sent::Nsmf(nsmf::Message::CreateSmContext(request)) if request.operation.has_priority)
    });
    assert!(asked, "{:?}", log.smf);
}

/// A phone that is registered keeps what it has, and can want another slice.
#[test]
fn a_registered_phone_can_want_another_slice_from_a_busy_nsacf() {
    let config = Config {
        nsacf: Some(NsacfChoice {
            nsacf: NSACF,
            slices: slices(&["2"]).into_iter().collect(),
        }),
        ..config()
    };
    let (mut network, mut phone) = Network::with_config(config).register();
    tells(&mut network, NSACF, 100);
    let update = RegistrationRequest {
        requested_slices: Some(slices(&["1", "2"])),
        ..changed(&network, None)
    };
    let log = network.uplink(phone.protect(&update.into()).unwrap());
    assert_eq!((is_refused(&log), log.nsacf.len()), (false, 1));
}

/// A phone that is known does not need the other function from the start.
#[test]
fn known_phones_are_not_held_back() {
    let (mut network, mut phone) = with_sessions();
    let service = service::wish(&network, None);
    network.disconnect();
    tells(&mut network, UDM, 100);
    let log = network.connect_in(1, phone.protect_initial(service).unwrap());
    assert!(!is_refused(&log));
}

/// The phone gets its message back, with a time to wait (TS 24.501 §5.4.5.3.1 f).
#[test]
fn new_sessions_are_held_back_for_an_smf_with_too_much_to_do() {
    let (mut network, mut phone) = registered_in(&["1", "2", "3"]);
    tells(&mut network, UDM, 100);
    open(&mut network, &mut phone, 5, SmContextRef(1));
    tells(&mut network, SMF, 100);
    let mut times = BTreeSet::new();
    for number in 6..16 {
        let log = say(&mut network, &mut phone, wish(number));
        assert_eq!(log.smf, []);
        let answer = read(&mut phone, &NasPdu(log.nas().to_vec()));
        assert_eq!(answer.payload, wish(number).payload);
        assert_eq!(answer.cause, Some(GmmCause::Congestion));
        let Some(nas::Timer::Seconds(seconds)) = answer.back_off else {
            panic!("{answer:?}");
        };
        assert!((900..=1800).contains(&seconds), "{seconds}");
        times.insert(seconds);
    }
    assert!(times.len() > 3, "{times:?}");
    // What is open goes on.
    let log = say(&mut network, &mut phone, later(5, 0xD1));
    assert_eq!(log.smf.len(), 1);
}
