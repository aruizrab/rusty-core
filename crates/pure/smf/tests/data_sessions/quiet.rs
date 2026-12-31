use rusty_core_codec::nas::sm::ModificationComplete;

use super::*;

const TIMER: Duration = Duration::from_secs(10);
/// One second less.
const ALMOST: Duration = Duration::from_secs(9);

/// An SMF that lets quiet sessions rest, with an open session.
fn opened() -> (Core, SmContextRef) {
    let mut core = Core::with(smf::Config {
        inactivity_timer: Some(TIMER),
        ..config()
    });
    let context = core.opened(1);
    (core, context)
}

fn quiet() -> Event {
    Event::DataSessionQuiet {
        supi: supi(1),
        session: number(),
    }
}

/// The SMF has the gNB release the session, and only that.
#[track_caller]
fn assert_released(sent: Message) -> Request<N1N2MessageTransfer> {
    let request = transfer_in(sent);
    let operation = &request.operation;
    assert_eq!((operation.supi, operation.session), (supi(1), number()));
    let cause = Cause::RadioNetwork(CauseRadioNetwork::UserInactivity);
    assert_eq!(release_command(operation.gnb.as_ref()), cause);
    assert_eq!((&operation.nas, operation.skip_if_idle), (&None, true));
    request
}

#[track_caller]
fn assert_rests(core: &mut Core) {
    assert_eq!(core.reported(), [quiet()]);
    let sent = core.sent_one().1;
    let request = assert_released(sent);
    core.answer_transfer(&request, Ok(Transferred::Initiated));
    assert_suspended(core);
}

#[test]
fn a_quiet_session_gives_its_radio_back() {
    let (mut core, context) = opened();
    core.network.run(ALMOST);
    assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
    core.network.run(SECONDS);
    assert_rests(&mut core);
    assert_eq!(
        core.gnb_says(context, gnb_released()),
        (Ok(Updated::default()), vec![])
    );
    core.network.run(TIMER * 9);
    assert_eq!((core.sent(), core.reported()), (vec![], vec![]));

    // A packet for the phone brings it back.
    data_arrives(&mut core);
    let transfer = core.transfer();
    assert!(matches!(transfer.operation.gnb, Some(ToGnb::SetUp(_))));
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    assert_eq!(core.gnb_says(context, gnb_is_ready()).0, DONE);
    assert_tunnel(&core, GNB);
    core.network.run(TIMER);
    assert_rests(&mut core);

    // The phone brings it back, and then sends nothing after all.
    core.activate(context);
    assert!(core.updated().0.unwrap().gnb.is_some());
    assert_eq!(core.gnb_says(context, gnb_is_ready()).0, DONE);
    core.network.run(ALMOST);
    assert_eq!(core.reported(), []);
    core.network.run(SECONDS);
    assert_rests(&mut core);
}

/// Without a setting, or while something comes.
#[test]
fn other_sessions_keep_their_radio() {
    let mut core = Core::new();
    core.opened(1);
    core.network.run(TIMER * 100);
    assert_eq!((core.sent(), core.reported()), (vec![], vec![]));

    let (mut core, _) = opened();
    for _ in 0..5 {
        core.network.run(ALMOST);
        data_arrives(&mut core);
    }
    assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
}

/// UPFs count in seconds, and 0 would mean never.
#[test]
fn a_part_of_a_second_counts_as_a_whole_one() {
    let mut core = Core::with(smf::Config {
        inactivity_timer: Some(Duration::from_millis(1)),
        ..config()
    });
    core.opened(1);
    core.network.run(SECONDS);
    assert_rests(&mut core);
}

/// The phone is about to move, so the session rests only after that, if it did not get a tunnel. It
/// can be busy again by then, so the time starts anew.
#[test]
fn a_handover_goes_first() {
    for end in [
        (HandoverState::Cancelled, None),
        (
            HandoverState::Prepared,
            Some(FromGnb::HandoverRefused(Transfer(vec![]))),
        ),
    ] {
        let (mut core, context) = opened();
        core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
            .unwrap();
        core.network.run(TIMER);
        assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
        let (to, gnb) = end;
        let operation = UpdateSmContext {
            context,
            nas: None,
            gnb,
            user_plane: None,
            handover: Some(to),
            location: None,
            release: None,
            after: None,
        };
        core.network.run(ALMOST);
        data_arrives(&mut core);
        core.send_update(AMF, operation);
        assert_eq!((core.updated().1, core.reported()), (vec![], vec![]));
        core.network.run(ALMOST);
        assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
        core.network.run(SECONDS);
        assert_rests(&mut core);
    }

    let (mut core, context) = opened();
    core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
        .unwrap();
    core.hand_over(context, HandoverState::Prepared, Some(takes_over(1)))
        .unwrap();
    core.network.run(TIMER);
    assert_eq!(
        core.hand_over(context, HandoverState::Completed, None),
        DONE
    );
    // The time starts again with the new tunnel.
    core.network.run(ALMOST);
    assert_eq!(core.reported(), []);
    core.network.run(SECONDS);
    assert_rests(&mut core);
}

/// The UPF has not answered yet that it took the tunnel down, and something else happens.
#[test]
fn others_can_be_faster() {
    let resting = || {
        let (mut core, context) = opened();
        // Session Modification Request.
        let caught = core.catch(52);
        core.network.run(TIMER);
        assert_eq!((core.sent(), core.reported()), (vec![], vec![quiet()]));
        (core, context, caught)
    };
    let accept = |core: &mut Core, caught: &RefCell<Vec<u8>>| {
        core.upf_refuses(caught, pfcp::Cause::RequestAccepted);
    };

    // The phone loses its connection, so there is nobody to tell.
    let (mut core, context, caught) = resting();
    core.suspend(context);
    accept(&mut core, &caught);
    assert_eq!(core.updated(), (DONE, vec![]));

    // The phone needs the session again.
    let (mut core, context, caught) = resting();
    core.activate(context);
    accept(&mut core, &caught);
    let (answer, others) = core.updated();
    assert!(matches!(answer.unwrap().gnb, Some(ToGnb::SetUp(_))));
    assert_eq!(others, []);

    // The operator ends it. The gNB still has it.
    let (mut core, _, _) = resting();
    core.command(SmCause::RegularDeactivation);
    let request = core.transfer().operation;
    assert!(request.nas.is_some() && request.gnb.is_some());

    // The UPF does not do it, so nobody knows what it does.
    let (mut core, _, caught) = resting();
    core.upf_refuses(&caught, pfcp::Cause::RequestRejected);
    let request = core.transfer().operation;
    assert!(request.nas.is_some() && request.gnb.is_some());
}

/// A change of the policy goes first, also if it does not succeed.
#[test]
fn a_change_of_the_policy_goes_first() {
    use super::policy::{both, offers, rule};

    let opened_by_policy = || {
        let (mut core, context) = Core::opened_by_policy_with(Some(TIMER));
        core.network.run(ALMOST);
        (core, context)
    };
    let opened = || {
        let (mut core, context) = opened_by_policy();
        let sent = core.want(context, rule(20, 9));
        assert_eq!(offers(sent[0].clone()), both(rule(20, 9)));
        core.network.run(SECONDS);
        assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
        (core, context)
    };
    let (mut core, context) = opened();
    core.gnb_answers(context, policy::gnb_changed());
    let (answer, sent) = core.phone_says(context, None, ModificationComplete);
    assert_eq!((answer, sent), (DONE, vec![]));
    core.reported();
    core.network.run(TIMER);
    assert_rests(&mut core);

    // Neither the phone nor the gNB answers.
    let (mut core, _) = opened();
    core.network.run(SECONDS * 100);
    let sent = core.sent();
    assert_released(sent.last().unwrap().1.clone());
    assert!(core.reported().contains(&quiet()));

    // The session is busy again before the change is over.
    let (mut core, context) = opened();
    core.network.run(ALMOST);
    data_arrives(&mut core);
    core.gnb_answers(context, policy::gnb_changed());
    let (answer, sent) = core.phone_says(context, None, ModificationComplete);
    assert_eq!((answer, sent), (DONE, vec![]));
    core.network.run(ALMOST);
    assert_eq!(core.sent(), []);
    assert!(!core.reported().contains(&quiet()));

    // The UPF does not watch again, so nobody knows what it does.
    let (mut core, context) = opened_by_policy();
    core.want(context, rule(20, 9));
    let caught = core.catch(common::MODIFICATION);
    core.network.run(SECONDS);
    core.upf_refuses(&caught, pfcp::Cause::RequestRejected);
    let request = core.transfer().operation;
    assert!(request.nas.is_some() && request.gnb.is_some());
}

/// The UPF says that nothing comes, and has not heard yet that the phone moved.
#[test]
fn a_path_switch_goes_first() {
    let (mut core, context) = opened();
    core.network.run(ALMOST);
    core.network.fate = common::lose_first(common::MODIFICATION, 2);
    core.update_from(AMF, context, None, Some(has_moved(1)));
    core.network.run(SECONDS * 5);
    let (answer, sent) = core.updated();
    let gnb = answer.unwrap().gnb;
    assert!(matches!(gnb, Some(ToGnb::PathSwitched(_))), "{gnb:?}");
    assert_eq!((sent, core.reported()), (vec![], vec![]));
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
}

/// The phone moved over Xn with the session before its old gNB let go of it.
#[test]
fn a_quiet_session_can_follow_the_phone() {
    let assert_switched = |answer: Result<Updated, UpdateError>| {
        let gnb = answer.unwrap().gnb;
        assert!(matches!(gnb, Some(ToGnb::PathSwitched(_))), "{gnb:?}");
    };
    // The UPF has not answered yet that it took the tunnel down.
    let (mut core, context) = opened();
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    core.network.run(TIMER);
    core.update_from(AMF, context, None, Some(has_moved(1)));
    assert_eq!(core.sent(), []);
    core.network.run(SECONDS * 5);
    let (answer, sent) = core.updated();
    assert_switched(answer);
    assert_eq!(sent, []);
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));

    // It has, and the command to let go reaches the new gNB.
    let (mut core, context) = opened();
    core.network.run(TIMER);
    assert_rests(&mut core);
    assert_switched(core.gnb_says(context, has_moved(1)).0);
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    assert_eq!(core.gnb_says(context, gnb_released()), (DONE, vec![]));
    assert_suspended(&core);

    // Both at the same moment.
    core.activate(context);
    core.updated().0.unwrap();
    core.update_from(AMF, context, None, Some(gnb_is_ready()));
    core.update_from(AMF, context, None, Some(gnb_released()));
    assert_eq!(core.all_updated(), [DONE, DONE]);
    assert_suspended(&core);
}
