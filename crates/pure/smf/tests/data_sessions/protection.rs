use rusty_core_codec::{
    nas::sm::{EstablishmentRequest, IntegrityRate, IntegrityRates},
    ngap::SetupFailureTransfer,
    session::{
        CheckedRate,
        Protection::{NotNeeded, Preferred, Required},
    },
};

use super::*;

const NO_INTEGRITY: Cause =
    Cause::RadioNetwork(CauseRadioNetwork::UpIntegrityProtectionNotPossible);
const NO_CIPHERING: Cause =
    Cause::RadioNetwork(CauseRadioNetwork::UpConfidentialityProtectionNotPossible);
const OTHER_REASON: Cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);

const fn wants(integrity: Protection, ciphering: Protection) -> TrafficProtection {
    TrafficProtection {
        integrity,
        ciphering,
    }
}

const fn does(integrity: bool, ciphering: bool) -> Protected {
    Protected {
        integrity,
        ciphering,
    }
}

/// The operator wants this for all sessions.
fn core(protection: TrafficProtection) -> Core {
    let mut config = config();
    for network in config.networks.values_mut().flat_map(BTreeMap::values_mut) {
        network.protection = protection;
    }
    Core::with(config)
}

fn told(gnb: Option<&ToGnb>) -> Option<SecurityPolicy> {
    let Some(ToGnb::SetUp(transfer)) = gnb else {
        panic!("{gnb:?}");
    };
    SetupRequestTransfer::decode(&transfer.0).unwrap().security
}

fn ready(protected: Option<Protected>) -> FromGnb {
    let FromGnb::SetUp(transfer) = gnb_is_ready() else {
        panic!("not an answer");
    };
    let response = SetupResponseTransfer::decode(&transfer.0).unwrap();
    let response = SetupResponseTransfer {
        protected,
        ..response
    };
    FromGnb::SetUp(response.encode().unwrap())
}

fn failure(cause: Cause) -> Transfer {
    let failure = SetupFailureTransfer {
        cause,
        diagnostics: None,
    };
    failure.encode().unwrap()
}

fn cannot_protect() -> Event {
    let (supi, session) = (supi(1), number());
    Event::CannotProtect { supi, session }
}

fn less_protected(protected: Protected) -> Event {
    Event::LessProtected {
        supi: supi(1),
        session: number(),
        protected,
    }
}

/// The SMF tells the phone that the session ends, and the gNB if that has it.
#[track_caller]
fn assert_released(sent: &[Message], at_gnb: bool) {
    let [Message::Namf(namf::Message::N1N2MessageTransfer(request))] = sent else {
        panic!("{sent:?}");
    };
    let N1N2MessageTransfer { nas, gnb, .. } = &request.operation;
    let command = ReleaseCommand {
        cause: SmCause::NetworkFailure,
        back_off: None,
    };
    assert_eq!(read(nas.as_ref()).1, command.into());
    assert_eq!(gnb.is_some(), at_gnb);
}

/// TS 23.501 §5.10.3 and TS 38.413 §8.2.1.2.
#[test]
fn a_gnb_is_told_what_the_operator_wants() {
    let rates = |uplink, downlink| CheckedRates { uplink, downlink };
    let (slow, full) = (CheckedRate::Kbps64, CheckedRate::Full);
    for (wanted, uplink, downlink, expected) in [
        (
            TrafficProtection::default(),
            IntegrityRate::Full,
            IntegrityRate::Kbps64,
            Some(rates(full, slow)),
        ),
        (
            wants(Preferred, NotNeeded),
            IntegrityRate::Null,
            IntegrityRate::Full,
            Some(rates(slow, full)),
        ),
        (
            wants(NotNeeded, Required),
            IntegrityRate::Full,
            IntegrityRate::Full,
            None,
        ),
    ] {
        let mut core = core(wanted);
        let request = EstablishmentRequest {
            integrity_rates: IntegrityRates { uplink, downlink },
            ..EstablishmentRequest::default()
        };
        core.create_from(AMF, 1, "1", "internet", message(OPENING, request));
        core.answer_question(Ok(subscription()));
        let (_, transfer) = core.sent().pop().unwrap();
        let transfer = transfer_in(transfer);
        let policy = SecurityPolicy {
            wanted,
            rates: expected,
        };
        assert_eq!(told(transfer.operation.gnb.as_ref()), Some(policy));
    }
}

/// Also when the phone comes back or goes to another gNB, because the policy stays the same for the
/// life of a session (TS 23.501 §5.10.3).
#[test]
fn every_gnb_is_told_the_same() {
    let (mut core, context, _) = suspended();
    core.activate(context);
    let answer = core.updated().0.unwrap();
    assert_eq!(told(answer.gnb.as_ref()), Some(STRICT));
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    let answer = core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()));
    assert_eq!(told(answer.unwrap().gnb.as_ref()), Some(STRICT));
}

#[test]
fn a_new_session_that_cannot_be_protected_is_refused() {
    for (cause, event) in [
        (NO_INTEGRITY, Some(cannot_protect())),
        (NO_CIPHERING, Some(cannot_protect())),
        (OTHER_REASON, None),
    ] {
        let mut core = Core::new();
        let (context, transfer) = core.offered(1);
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        core.reported();
        let failed = FromGnb::NotSetUp(failure(cause));
        let (answer, sent) = core.gnb_says(context, failed);
        let refused = reject(SmCause::InsufficientResources);
        assert_eq!(read(answer.unwrap().nas.as_ref()), refused);
        assert_ended(&sent, context, false);
        let refused = Event::DataSessionRefused {
            supi: supi(1),
            session: number(),
            cause: SmCause::InsufficientResources,
        };
        let expected: Vec<_> = event.into_iter().chain([refused]).collect();
        assert_eq!(core.reported(), expected);
        core.assert_nothing_is_left();
    }
}

/// A gNB that does not say what it does follows the policy.
#[test]
fn what_a_gnb_does_has_to_fit() {
    let any = wants(Preferred, Preferred);
    let mixed = wants(Required, Preferred);
    for (wanted, protected, is_accepted, event) in [
        (any, None, true, None),
        (any, Some(does(true, true)), true, None),
        (
            any,
            Some(does(false, true)),
            true,
            Some(less_protected(does(false, true))),
        ),
        (
            mixed,
            Some(does(true, false)),
            true,
            Some(less_protected(does(true, false))),
        ),
        (mixed, Some(does(false, true)), false, None),
        (
            wants(NotNeeded, Required),
            Some(does(false, true)),
            true,
            None,
        ),
        (
            wants(NotNeeded, Required),
            Some(does(true, false)),
            false,
            None,
        ),
    ] {
        let mut core = core(wanted);
        let (context, transfer) = core.offered(1);
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        core.reported();
        let (answer, sent) = core.gnb_says(context, ready(protected));
        if is_accepted {
            assert_eq!(answer, DONE);
            assert_eq!(gnb_of_upf(&core), Some(GNB));
        } else {
            assert_eq!(answer.unwrap_err().error, nsmf::Error::N2SmError);
            assert_released(&sent, true);
        }
        let mut events = core.reported();
        events.retain(|event| matches!(event, Event::LessProtected { .. }));
        assert_eq!(events, Vec::from_iter(event), "{wanted:?}, {protected:?}");
    }
}

/// TS 23.502 §4.2.3.2 and §4.9.1.2.2: other sessions wait for the phone to come back, but this one
/// ends.
#[test]
fn a_session_ends_if_the_next_gnb_cannot_protect_it() {
    for cause in [NO_INTEGRITY, NO_CIPHERING, OTHER_REASON] {
        let is_over = cause != OTHER_REASON;
        let assert_outcome = |core: &mut Core, answer, sent: &[Message]| {
            assert_eq!(answer, DONE);
            if is_over {
                assert_released(sent, false);
                assert_eq!(core.reported(), [cannot_protect()]);
                assert_eq!(core.network.sessions_of_upf(), []);
            } else {
                assert_eq!(sent, []);
                assert_suspended(core);
            }
        };
        // The phone was idle.
        let (mut core, context, _) = suspended();
        core.activate(context);
        core.updated().0.unwrap();
        let failed = FromGnb::NotSetUp(failure(cause));
        let (answer, sent) = core.gnb_says(context, failed);
        if is_over {
            assert_outcome(&mut core, answer, &sent);
        } else {
            assert_eq!((answer, sent), (DONE, vec![]));
            assert_drops(&core);
        }
        // It moved, or its new gNB learned too late what the SMF wants.
        let transfer = PathNotSwitchedTransfer { cause }.encode().unwrap();
        for said in [
            FromGnb::NoPathSwitch(transfer.clone()),
            FromGnb::LetGo(transfer),
            // It was called although it was back already, and its gNB got another request.
            FromGnb::NotSetUp(failure(cause)),
        ] {
            let mut core = Core::new();
            let context = core.opened(1);
            let (answer, sent) = core.gnb_says(context, said.clone());
            assert_outcome(&mut core, answer, &sent);
            if is_over {
                // It comes twice, and the phone is on its way out already.
                assert_eq!(core.gnb_says(context, said), (DONE, vec![]));
            }
        }
    }
}

/// The UPF has not answered yet about the tunnel to the gNB before.
#[test]
fn a_session_also_ends_while_the_smf_waits_for_the_upf() {
    let (mut core, context, _) = suspended();
    core.activate(context);
    core.updated().0.unwrap();
    core.update_from(AMF, context, None, Some(gnb_is_ready()));
    let refusal = FromGnb::NotSetUp(failure(NO_INTEGRITY));
    core.update_from(AMF, context, None, Some(refusal));
    let sent = core.sent().into_iter().map(|(_, message)| message);
    let is_answer = |message: &Message| {
        matches!(
            message,
            Message::Nsmf(nsmf::Message::UpdateSmContextResponse(_))
        )
    };
    let (answers, others): (Vec<_>, Vec<_>) = sent.partition(is_answer);
    assert_eq!(answers.len(), 2);
    assert_released(&others, false);
    assert_eq!(core.reported(), [cannot_protect()]);
    assert_eq!(core.network.sessions_of_upf(), []);
}

fn refuse_handover(
    core: &mut Core,
    context: SmContextRef,
    cause: Cause,
) -> (Result<Updated, UpdateError>, Vec<Message>) {
    let operation = UpdateSmContext {
        context,
        nas: None,
        gnb: Some(FromGnb::HandoverRefused(failure(cause))),
        user_plane: None,
        handover: Some(HandoverState::Prepared),
        location: None,
        release: None,
        after: None,
    };
    core.send_update(AMF, operation);
    core.updated()
}

/// The phone asked for the end while it was about to move, so it answers that command.
#[test]
fn a_gnb_that_cannot_protect_a_session_does_not_end_it_twice() {
    let mut core = Core::new();
    let context = core.opened(1);
    let preparing = HandoverState::Preparing;
    core.hand_over(context, preparing, Some(wants_to_move()))
        .unwrap();
    let request = ReleaseRequest { cause: None };
    let command = core.phone_says(context, CLOSING, request).0.unwrap();
    assert!(command.nas.is_some());
    let (answer, sent) = refuse_handover(&mut core, context, NO_INTEGRITY);
    assert_not_moved(answer, nsmf::Error::HandoverRefused);
    assert_eq!(sent, []);
    assert_eq!(core.reported(), []);

    let (answer, sent) = core.gnb_says(context, gnb_released());
    assert_eq!((answer, sent), (DONE, vec![]));
    let complete = ReleaseComplete { cause: None };
    let (answer, sent) = core.phone_says(context, CLOSING, complete);
    assert_eq!(answer, DONE);
    assert_ended(&sent, context, true);
    core.reported();
    core.assert_nothing_is_left();
}

/// TS 23.502 §4.9.1.3.2. The old gNB still has the session.
#[test]
fn a_session_ends_if_the_gnb_of_a_handover_cannot_protect_it() {
    for (cause, is_over) in [(NO_INTEGRITY, true), (OTHER_REASON, false)] {
        let mut core = Core::new();
        let context = core.opened(1);
        let preparing = HandoverState::Preparing;
        core.hand_over(context, preparing, Some(wants_to_move()))
            .unwrap();
        let (answer, sent) = refuse_handover(&mut core, context, cause);
        assert_not_moved(answer, nsmf::Error::HandoverRefused);
        if is_over {
            assert_released(&sent, true);
            assert_eq!(core.reported(), [cannot_protect()]);
        } else {
            assert_eq!(sent, []);
            assert_eq!(gnb_of_upf(&core), Some(GNB));
        }
    }
}

#[test]
fn a_gnb_that_does_not_follow_the_policy_gets_no_phone() {
    let taken = |protected| {
        let FromGnb::HandoverAccepted(transfer) = takes_over(1) else {
            panic!("not an answer");
        };
        let accepted = HandoverAcceptedTransfer::decode(&transfer.0).unwrap();
        let accepted = HandoverAcceptedTransfer {
            protected: Some(protected),
            ..accepted
        };
        FromGnb::HandoverAccepted(accepted.encode().unwrap())
    };
    let mut core = core(wants(Preferred, Required));
    let context = core.opened(1);
    for (protected, is_accepted) in [(does(true, false), false), (does(false, true), true)] {
        let preparing = HandoverState::Preparing;
        core.hand_over(context, preparing, Some(wants_to_move()))
            .unwrap();
        let answer = core.hand_over(context, HandoverState::Prepared, Some(taken(protected)));
        if is_accepted {
            answer.unwrap();
            assert_eq!(core.reported(), [less_protected(protected)]);
        } else {
            assert_not_moved(answer, nsmf::Error::N2SmError);
            assert_eq!(core.reported(), []);
        }
    }
}

/// The new gNB of a phone that moved without the AMF.
fn moved(security: Option<(SecurityPolicy, Protected)>) -> FromGnb {
    let FromGnb::PathSwitch(transfer) = has_moved(1) else {
        panic!("not a path switch");
    };
    let transfer = PathSwitchTransfer::decode(&transfer.0).unwrap();
    let transfer = PathSwitchTransfer {
        security,
        ..transfer
    };
    FromGnb::PathSwitch(transfer.encode().unwrap())
}

fn correction(answer: Result<Updated, UpdateError>) -> Option<SecurityPolicy> {
    let Some(ToGnb::PathSwitched(transfer)) = answer.unwrap().gnb else {
        panic!("not switched");
    };
    PathSwitchedTransfer::decode(&transfer.0).unwrap().security
}

/// TS 33.501 §6.6.1: otherwise, an old gNB that somebody took over could have the next ones do
/// without protection.
#[test]
fn a_gnb_that_was_told_something_else_is_corrected() {
    let policy = |wanted| SecurityPolicy {
        wanted,
        rates: None,
    };
    let weak = wants(NotNeeded, NotNeeded);
    let half = wants(Required, Preferred);
    for (security, told) in [
        (Some((STRICT, PROTECTED)), None),
        // The phone says how fast it is, and not the operator.
        (Some((policy(STRICT.wanted), PROTECTED)), None),
        (Some((policy(weak), does(false, false))), Some(Some(weak))),
        (Some((policy(half), PROTECTED)), Some(Some(half))),
        (None, Some(None)),
    ] {
        let mut core = Core::new();
        let context = core.opened(1);
        let (answer, sent) = core.gnb_says(context, moved(security));
        assert_eq!(sent, []);
        assert_eq!(correction(answer), told.map(|_| STRICT));
        assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
        let event = told.map(|told| Event::WrongProtection {
            supi: supi(1),
            session: number(),
            told,
        });
        assert_eq!(core.reported(), Vec::from_iter(event));
    }
}

/// It knows what the SMF wants.
#[test]
fn a_gnb_that_does_not_do_what_it_was_told_does_not_get_the_session() {
    let mut core = Core::new();
    let context = core.opened(1);
    let (answer, sent) = core.gnb_says(context, moved(Some((STRICT, does(true, false)))));
    assert_eq!(answer.unwrap_err().error, nsmf::Error::N2SmError);
    assert_eq!(sent, []);
    assert_eq!(gnb_of_upf(&core), Some(GNB));
}

/// The UPF still works on the last tunnel.
#[test]
fn a_correction_can_wait() {
    let mut core = Core::new();
    let context = core.opened(1);
    let caught = core.catch(common::MODIFICATION);
    core.update_from(AMF, context, None, Some(moved(Some((STRICT, PROTECTED)))));
    assert_eq!(core.sent(), []);
    let weak = SecurityPolicy {
        wanted: wants(NotNeeded, NotNeeded),
        rates: None,
    };
    let weak = Some((weak, does(false, false)));
    core.update_from(AMF, context, None, Some(moved(weak)));
    core.network.fate = Box::new(deliver);
    assert!(!caught.borrow().is_empty());
    core.network.run(SECONDS * 10);
    let answers = core.all_updated().into_iter().map(correction);
    assert_eq!(answers.collect::<Vec<_>>(), [None, Some(STRICT)]);
}

/// The answer that corrects the gNB is also sent if the session ends before or after the phone moved.
#[test]
fn a_correction_does_not_depend_on_the_end_of_the_session() {
    let weak = SecurityPolicy {
        wanted: wants(NotNeeded, NotNeeded),
        rates: None,
    };
    for (named, expected) in [
        ((STRICT, PROTECTED), None),
        ((weak, does(false, false)), Some(STRICT)),
    ] {
        // It ends already.
        let mut core = Core::new();
        let context = core.opened(1);
        core.command(SmCause::RegularDeactivation);
        let first = core.transfer();
        core.answer_transfer(&first, Ok(Transferred::Initiated));
        let (answer, _) = core.gnb_says(context, moved(Some(named)));
        assert_eq!(correction(answer), expected);

        // The UPF is busy with the tunnel to the new gNB, or with the one before that.
        for moves in 1..=2 {
            let mut core = Core::new();
            let context = core.opened(1);
            core.catch(common::MODIFICATION);
            for _ in 0..moves {
                core.update_from(AMF, context, None, Some(moved(Some(named))));
            }
            let last = RequestId(core.last);
            core.sent();
            core.command(SmCause::RegularDeactivation);
            let answers = core
                .sent()
                .into_iter()
                .filter_map(|(_, message)| match message {
                    Message::Nsmf(nsmf::Message::UpdateSmContextResponse(response)) => {
                        Some(response)
                    }
                    _ => None,
                });
            let mut answers = answers.filter(|answer| answer.id == last);
            assert_eq!(correction(answers.next().unwrap().result), expected);
        }
    }
}
