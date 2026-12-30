//! What an SMF has for a phone and its gNB, and how the SMF learns what became of it.

use core::time::Duration;

use rusty_core_amf::{Event, Message as Sent};
use rusty_core_codec::{
    nas::{self, DlNasTransport, NasContainer, RegistrationComplete, SecurityContext},
    ngap::{
        self, Cause, CauseNas, CauseRadioNetwork, NasPdu, PduSessionResourceModifyRequest,
        PduSessionResourceReleaseCommand, PduSessionResourceSetupRequest, SessionItem,
        SessionToModify, SessionToSetUp, Transfer, UeContextReleaseRequest,
    },
    sbi::{
        RecoveryTime, Request, RequestId, Response,
        namf::{self, Error, N1N2MessageTransfer, Transferred},
        nausf,
        nsmf::{self, NotifySmContextStatus, SmContextRef, ToGnb},
    },
};
use rusty_core_types::PduSessionId;

use crate::{
    data_sessions::{FIRST, open},
    network::*,
    recovery::{age, offer_new_keys, protected},
    service,
};

const ID: RequestId = TRANSFER;
const LOST: Cause = Cause::RadioNetwork(CauseRadioNetwork::Unspecified);

fn session() -> PduSessionId {
    "5".parse().unwrap()
}

/// A registered phone, and an SMF that has a context for its session.
fn with_session() -> (Network, SecurityContext) {
    let (mut network, mut phone) = Network::registered();
    open(&mut network, &mut phone, 5, FIRST);
    (network, phone)
}

fn payload() -> NasContainer {
    NasContainer(vec![0x2E, 5, 1, 0xC2])
}

fn set_up() -> ToGnb {
    ToGnb::SetUp(Transfer(vec![1, 2]))
}

fn modify() -> ToGnb {
    ToGnb::Modify(Transfer(vec![4]))
}

fn release() -> ToGnb {
    ToGnb::Release(Transfer(vec![3]))
}

/// With a message for the phone.
fn with_nas(gnb: impl Into<Option<ToGnb>>) -> N1N2MessageTransfer {
    N1N2MessageTransfer {
        supi: supi(),
        session: session(),
        context: CURRENT,
        slice: "2".parse().unwrap(),
        nas: Some(payload()),
        gnb: gnb.into(),
        skip_if_idle: false,
        notify: None,
        recovery_time: RecoveryTime::ZERO,
    }
}

fn transfer(network: &mut Network, operation: N1N2MessageTransfer) -> Log {
    network.transfer(SMF, operation)
}

fn answer(result: Result<Transferred, Error>) -> Sent {
    let response = Response {
        overload: None,
        id: ID,
        result,
    };
    Sent::Namf(namf::Message::N1N2MessageTransferResponse(response))
}

fn assert_refused(log: &Log, error: Error) {
    assert_eq!(log.n2, []);
    assert_eq!(log.smf, [answer(Err(error))]);
    assert_eq!(log.reported, [Event::TransferRefused(error)]);
}

/// The phone gets the message of the SMF inside one of the AMF.
fn assert_carries(phone: &mut SecurityContext, NasPdu(octets): &NasPdu) {
    let expected = DlNasTransport {
        session: session(),
        payload: payload(),
        cause: None,
        back_off: None,
    };
    assert_eq!(phone.open(octets), Ok(expected.into()));
}

/// TS 23.502 §4.3.2.2.1, steps 11 and 12.
#[test]
fn sets_up_a_session_at_the_gnb_and_the_phone() {
    let (mut network, mut phone) = with_session();
    let log = transfer(&mut network, with_nas(set_up()));

    assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);
    assert_eq!(log.reported, []);
    let [ngap::Message::PduSessionResourceSetupRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let nas = request.sessions[0].nas.clone();
    assert_carries(&mut phone, nas.as_ref().unwrap());
    let expected = PduSessionResourceSetupRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        nas: None,
        sessions: vec![SessionToSetUp {
            session: session(),
            nas,
            slice: "2".parse().unwrap(),
            transfer: Transfer(vec![1, 2]),
        }],
        ue_ambr: None,
    };
    assert_eq!(*request, expected);
}

/// TS 23.502 §4.3.4.2, step 4.
#[test]
fn releases_a_session_at_the_gnb_and_the_phone() {
    let (mut network, mut phone) = with_session();
    let log = transfer(&mut network, with_nas(release()));

    assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);
    let [ngap::Message::PduSessionResourceReleaseCommand(command)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_carries(&mut phone, command.nas.as_ref().unwrap());
    let expected = PduSessionResourceReleaseCommand {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        nas: command.nas.clone(),
        sessions: vec![SessionItem {
            session: session(),
            transfer: Transfer(vec![3]),
        }],
    };
    assert_eq!(*command, expected);
}

/// TS 23.502 §4.3.3.2, step 4.
#[test]
fn changes_a_session_at_the_gnb_and_the_phone() {
    let (mut network, mut phone) = with_session();
    let log = transfer(&mut network, with_nas(modify()));

    assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);
    let [ngap::Message::PduSessionResourceModifyRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let nas = request.sessions[0].nas.clone();
    assert_carries(&mut phone, nas.as_ref().unwrap());
    let expected = PduSessionResourceModifyRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: vec![SessionToModify {
            session: session(),
            nas,
            transfer: Transfer(vec![4]),
        }],
    };
    assert_eq!(*request, expected);
}

#[test]
fn a_message_can_be_for_the_phone_or_the_gnb_alone() {
    let (mut network, mut phone) = with_session();
    let log = transfer(&mut network, with_nas(None));
    assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);
    assert_eq!(log.n2.len(), 1);
    assert_carries(&mut phone, &NasPdu(log.nas().to_vec()));

    let only_gnb = N1N2MessageTransfer {
        nas: None,
        ..with_nas(set_up())
    };
    let log = transfer(&mut network, only_gnb);
    assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);
    let [ngap::Message::PduSessionResourceSetupRequest(request)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(request.sessions[0].nas, None);
}

#[test]
fn refuses_what_cannot_be_sent() {
    let (mut network, _) = with_session();
    let nothing = N1N2MessageTransfer {
        nas: None,
        ..with_nas(None)
    };
    let log = transfer(&mut network, nothing);
    assert_refused(&log, Error::MandatoryIeMissing);

    let empty = N1N2MessageTransfer {
        nas: Some(NasContainer(vec![])),
        ..with_nas(set_up())
    };
    let log = transfer(&mut network, empty);
    assert_eq!(log.n2, []);
    assert_eq!(log.smf, [answer(Err(Error::SystemFailure))]);
    let refused = Event::TransferRefused(Error::SystemFailure);
    assert!(matches!(&log.reported[..], [Event::NasNotSent { .. }, last] if *last == refused));
}

/// TS 29.518 §5.2.2.3.1.2 and §6.1.3.5.3.1.
#[test]
fn says_why_a_phone_cannot_be_reached() {
    let (mut network, mut phone) = Network::secured();
    let log = transfer(&mut network, with_nas(set_up()));
    assert_refused(&log, Error::RegistrationOngoing);
    let stranger = N1N2MessageTransfer {
        supi: "imsi-999700000000002".parse().unwrap(),
        ..with_nas(set_up())
    };
    let log = transfer(&mut network, stranger);
    assert_refused(&log, Error::ContextNotFound);

    // Accepted, but the phone has not confirmed that yet.
    let log = network.finish(&mut phone, nas::SecurityModeComplete::default());
    open_accept(&mut phone, &log);
    let log = transfer(&mut network, with_nas(None));
    assert_refused(&log, Error::RegistrationOngoing);
    network.uplink(protected(&mut phone, RegistrationComplete));
    open(&mut network, &mut phone, 5, FIRST);

    // The gNB loses the phone. It makes no difference whether it has let it go already.
    network.n2(UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(LOST),
    });
    assert_not_connected(&mut network);
    network.leave();
    assert_not_connected(&mut network);
}

fn assert_not_connected(network: &mut Network) {
    for (operation, error) in [
        (with_nas(None), Error::UeNotReachable),
        (with_nas(set_up()), Error::UeNotReachable),
        (with_nas(release()), Error::UeInCmIdle),
        (with_nas(modify()), Error::UeInCmIdle),
    ] {
        let log = transfer(network, operation);
        assert_refused(&log, error);
    }
    for (gnb, result) in [
        (None, Ok(Transferred::Skipped)),
        (Some(release()), Err(Error::UeInCmIdle)),
        (Some(modify()), Err(Error::UeInCmIdle)),
        (Some(set_up()), Err(Error::UeNotReachable)),
    ] {
        let operation = N1N2MessageTransfer {
            skip_if_idle: true,
            notify: None,
            ..with_nas(gnb)
        };
        let log = transfer(network, operation);
        assert_eq!(log.n2, []);
        assert_eq!(log.smf, [answer(result)]);
    }
}

/// A phone that was refused has to start from the beginning, so the AMF does not know it
/// any more, even before the gNB lets it go.
#[test]
fn a_phone_that_was_refused_is_not_known() {
    let (mut network, mut phone) = Network::secured();
    let complete = nas::SecurityModeComplete::default();
    let asked = network.uplink(protected(&mut phone, complete));
    let error = rusty_core_codec::sbi::nudm::Error::UserNotFound;
    let log = network.answer_registration(&asked, Err(error));
    assert_eq!(log.release_cause(), Cause::Nas(CauseNas::NormalRelease));
    let log = transfer(&mut network, with_nas(None));
    assert_refused(&log, Error::ContextNotFound);
}

/// Until the AMF asks for a challenge, because the counts of the keys are nearly used up.
fn needing_new_keys() -> (Network, SecurityContext, Log) {
    let (mut network, mut old) = with_session();
    age(&mut network, &mut old, (1 << 24) - 1000);
    let asked = network.uplink(protected(&mut old, RegistrationComplete));
    (network, old, asked)
}

/// The phone reads nothing with the old keys once it was told to use new ones
/// (TS 24.501 §5.4.2.3), so the message waits.
#[test]
fn a_message_waits_while_the_phone_changes_its_keys() {
    let (mut network, mut old, asked) = needing_new_keys();
    // The old keys are still good while the phone is authenticated.
    let log = transfer(&mut network, with_nas(None));
    assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);
    assert_carries(&mut old, &NasPdu(log.nas().to_vec()));

    let mut new = offer_new_keys(&mut network, &mut old, &asked);
    for gnb in [set_up(), release()] {
        let log = transfer(&mut network, with_nas(gnb));
        log.assert_silent();
        assert_eq!(log.reported, []);
    }
    let complete = nas::SecurityModeComplete::default();
    let log = network.uplink(protected(&mut new, complete));
    let sent = answer(Ok(Transferred::Initiated));
    assert_eq!(log.smf, [sent.clone(), sent]);
    let [
        ngap::Message::PduSessionResourceSetupRequest(first),
        ngap::Message::PduSessionResourceReleaseCommand(second),
    ] = &log.n2[..]
    else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_carries(&mut new, first.sessions[0].nas.as_ref().unwrap());
    assert_carries(&mut new, second.nas.as_ref().unwrap());
}

/// The SMF gets an answer also if the phone goes away meanwhile.
#[test]
fn a_message_that_waits_is_refused_if_the_phone_leaves() {
    let lost = |network: &Network| UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(LOST),
    };
    // The gNB lets the phone go, or forgets everything because it starts anew.
    let ends: [&dyn Fn(&Network) -> ngap::Message; 2] = [&|network| lost(network).into(), &|_| {
        setup(1, "999-70").into()
    }];
    for end in ends {
        let (mut network, mut old, asked) = needing_new_keys();
        offer_new_keys(&mut network, &mut old, &asked);
        let log = transfer(&mut network, with_nas(None));
        log.assert_silent();
        let end = end(&network);
        let log = network.n2(end);
        assert_eq!(log.smf, [answer(Err(Error::UeNotReachable))]);
    }
}

/// The new gNB does not have the session, so the SMF has to set it up or change it again. The phone
/// still gets the rest.
#[test]
fn a_new_connection_gets_what_waits_for_the_phone_itself() {
    let results = [
        (with_nas(set_up()), Err(Error::UeNotReachable)),
        (with_nas(modify()), Err(Error::UeInCmIdle)),
        (with_nas(release()), Ok(Transferred::Initiated)),
        (with_nas(None), Ok(Transferred::Initiated)),
    ];
    for (operation, result) in results {
        let (mut network, mut old, asked) = needing_new_keys();
        let request = service::wish(&network, None);
        offer_new_keys(&mut network, &mut old, &asked);
        transfer(&mut network, operation).assert_silent();
        let log = network.connect_in(1, old.protect_initial(request).unwrap());
        assert!(
            log.smf.contains(&answer(result)),
            "{result:?}: {:?}",
            log.smf
        );
    }
}

/// Messages of an SMF use up the counts of the keys as well (TS 24.501 §4.4.3.5).
#[test]
fn a_phone_gets_new_keys_before_an_smf_uses_up_the_old_ones() {
    let (mut network, mut phone) = with_session();
    age(&mut network, &mut phone, (1 << 24) - 1000);
    let log = transfer(&mut network, with_nas(None));
    assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);
    assert_eq!(log.ausf.len(), 1);
}

/// A burst neither fills the memory nor uses up the counts that the authentication needs
/// (TS 24.501 §4.4.3.5).
#[test]
fn a_burst_waits_for_the_new_keys_up_to_a_limit() {
    let (mut network, mut old, asked) = needing_new_keys();
    let mut answers = Vec::new();
    let mut waiting = 0;
    for _ in 0..2000 {
        let log = transfer(&mut network, with_nas(None));
        assert_eq!(log.ausf, [], "the authentication goes on");
        if log.smf.is_empty() {
            log.assert_silent();
            assert_eq!(log.reported, []);
            waiting += 1;
        } else {
            if !log.n2.is_empty() {
                assert_carries(&mut old, &NasPdu(log.nas().to_vec()));
            }
            answers.extend(log.smf);
        }
    }
    let sent = answers
        .iter()
        .filter(|sent| **sent == answer(Ok(Transferred::Initiated)));
    // The old keys are used until the reserve begins, and 1000 counts were left.
    assert_eq!(sent.count(), 1000 - 512);
    assert_eq!(waiting, 32);
    let refused = answer(Err(Error::InsufficientResources));
    assert_eq!(answers.last(), Some(&refused));
    assert_eq!(answers.len(), 2000 - waiting);

    let mut new = offer_new_keys(&mut network, &mut old, &asked);
    let log = transfer(&mut network, with_nas(None));
    assert_refused(&log, Error::InsufficientResources);

    let complete = nas::SecurityModeComplete::default();
    let log = network.uplink(protected(&mut new, complete));
    assert_eq!(log.smf, vec![answer(Ok(Transferred::Initiated)); waiting]);
    for message in &log.n2 {
        let ngap::Message::DownlinkNasTransport(message) = message else {
            panic!("unexpected {message:?}");
        };
        assert_carries(&mut new, &message.nas);
    }
    assert!(network.amf().registration(supi()).is_some());
    // The phone can get messages at once again.
    let log = transfer(&mut network, with_nas(None));
    assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);
}

/// The counts that the authentication needs stay, however often the AUSF fails
/// (TS 24.501 §4.4.3.5). Each message of the SMF lets the AMF ask the AUSF once more.
#[test]
fn an_ausf_that_fails_does_not_cost_the_last_counts() {
    fn answers_with_error(network: &mut Network, asked: &Log) -> Log {
        let [nausf::Message::Authenticate(question)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        let error = question.respond(Err(nausf::Error::UpstreamServerError));
        let error = nausf::Message::AuthenticateResponse(error);
        network.send(AUSF, Sent::Nausf(error))
    }
    fn never_answers(network: &mut Network, _: &Log) -> Log {
        // It is asked again meanwhile.
        network.wait(Duration::from_millis(9999));
        network.wait(Duration::from_secs(1))
    }
    for fail in [answers_with_error, never_answers] {
        let (mut network, mut old, mut asked) = needing_new_keys();
        let mut sent = 0;
        for _ in 0..1100 {
            let failed = fail(&mut network, &asked);
            assert_eq!(
                failed.ausf,
                [],
                "nothing waits, so the AMF does not ask again"
            );
            asked = transfer(&mut network, with_nas(None));
            assert_eq!(asked.ausf.len(), 1);
            if asked.n2.is_empty() {
                assert_eq!(asked.smf, [], "it waits");
            } else {
                assert_carries(&mut old, &NasPdu(asked.nas().to_vec()));
                sent += 1;
            }
        }
        assert_eq!(sent, 1000 - 512);
        // The message that waits is refused when the AUSF fails.
        let log = fail(&mut network, &asked);
        assert_refused(&log, Error::InsufficientResources);
        // What is only for the gNB needs no counts.
        let only_gnb = N1N2MessageTransfer {
            nas: None,
            ..with_nas(release())
        };
        let log = transfer(&mut network, only_gnb);
        assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);

        // Once the AUSF works again, the phone gets its new keys.
        let mut new = offer_new_keys(&mut network, &mut old, &log);
        let complete = nas::SecurityModeComplete::default();
        network.uplink(protected(&mut new, complete));
        let log = transfer(&mut network, with_nas(None));
        assert_eq!(log.smf, [answer(Ok(Transferred::Initiated))]);
        assert_carries(&mut new, &NasPdu(log.nas().to_vec()));
    }
}

/// TS 29.502 §5.2.2.5.
#[test]
fn learns_that_a_session_is_gone() {
    let (mut network, _) = with_session();
    let stranger = "imsi-999700000000002".parse().unwrap();
    let session = session();
    for (supi, result) in [
        (supi(), Ok(())),
        (stranger, Err(nsmf::Error::ContextNotFound)),
    ] {
        let operation = NotifySmContextStatus {
            supi,
            session,
            context: FIRST,
        };
        let request = Request { id: ID, operation };
        let message = nsmf::Message::NotifySmContextStatus(request);
        let log = network.send(SMF, Sent::Nsmf(message));
        let response = Response {
            overload: None,
            id: ID,
            result,
        };
        let response = nsmf::Message::NotifySmContextStatusResponse(response);
        assert_eq!(log.smf, [Sent::Nsmf(response)]);
        let reported = result
            .ok()
            .map(|()| Event::SessionReleased { supi, session });
        assert_eq!(log.reported, Vec::from_iter(reported));
    }
}

/// With this number, and from the context that the SMF named last for the session.
fn numbered(network: &mut Network, id: u64, operation: N1N2MessageTransfer) -> Log {
    let id = RequestId(id);
    let message = namf::Message::N1N2MessageTransfer(Request { id, operation });
    network.send(SMF, Sent::Namf(message))
}

/// The SMF went back to what was before, and that arrived first.
#[test]
fn a_late_message_of_an_smf_does_not_undo_a_later_one() {
    let (mut network, _) = with_session();
    let change = N1N2MessageTransfer {
        context: FIRST,
        ..with_nas(modify())
    };
    let log = numbered(&mut network, 20, change.clone());
    assert_eq!(log.n2.len(), 1);
    let log = numbered(&mut network, 19, change.clone());
    assert_refused(&log, Error::TimedOutRequest);
    let log = numbered(&mut network, 21, change);
    assert_eq!(log.n2.len(), 1);
}

/// The copy gets the answer of the first one, also if that comes later.
#[test]
fn a_copy_of_a_message_of_an_smf_is_not_sent_on() {
    let (mut network, _) = with_session();
    let change = N1N2MessageTransfer {
        context: FIRST,
        ..with_nas(modify())
    };
    let first = numbered(&mut network, 20, change.clone());
    assert_eq!(first.n2.len(), 1);
    let copy = numbered(&mut network, 20, change);
    assert_eq!((copy.n2, copy.reported), (vec![], vec![]));
    assert_eq!(copy.smf, first.smf);
    assert_eq!(copy.transfers, first.transfers);
}

/// The phone uses the number of the session for another one since.
#[test]
fn a_message_about_a_former_session_does_not_reach_the_new_one() {
    let (mut network, _) = with_session();
    let SmContextRef(name) = FIRST;
    let former = N1N2MessageTransfer {
        context: SmContextRef(name + 1),
        ..with_nas(release())
    };
    let log = transfer(&mut network, former);
    assert_refused(&log, Error::ContextNotFound);
}
