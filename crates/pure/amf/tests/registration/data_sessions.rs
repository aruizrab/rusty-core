//! Which SMF gets what a phone and its gNB say about sessions, and what goes back. The
//! contents are made up, because the AMF does not read them.

use std::collections::VecDeque;
use std::time::Duration;

use rusty_core_amf::{Event, Message as Sent};
use rusty_core_codec::{
    nas::{
        self, DlNasTransport, GmmCause, NasContainer, RegistrationComplete, RequestType,
        SecurityContext, UlNasTransport,
    },
    ngap::{
        self, Cause, CauseNas, CauseRadioNetwork, NasPdu, PduSessionResourceModifyResponse,
        PduSessionResourceNotify, PduSessionResourceReleaseCommand,
        PduSessionResourceReleaseResponse, PduSessionResourceSetupResponse, ReleaseCommandTransfer,
        SessionItem, SetupFailureTransfer, Transfer, UeContextReleaseRequest,
    },
    sbi::{
        RecoveryTime, Request, RequestId, Response,
        namf::{self, N1N2MessageTransfer, Transferred},
        nsmf::{
            self, CreateError, CreateSmContext, FromGnb, NotifySmContextStatus, ReleaseSmContext,
            SmContextCreated, SmContextRef, ToGnb, UpdateError, UpdateSmContext, Updated,
            UserPlaneState,
        },
    },
};
use rusty_core_node::NodeId;
use rusty_core_types::PduSessionId;

use crate::{
    deregistration::OPERATOR,
    network::*,
    recovery::{age, offer_new_keys, protected},
    service,
    update::changed,
};

pub(crate) const FIRST: SmContextRef = SmContextRef(1);
pub(crate) const SECOND: SmContextRef = SmContextRef(2);

pub(crate) fn session(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}

/// After this time, the AMF takes an answer of the gNB for lost.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn container(octet: u8) -> NasContainer {
    NasContainer(vec![0x2E, octet])
}

/// A phone wants a new session, and leaves the choice of slice and network to the AMF.
pub(crate) fn wish(number: u8) -> UlNasTransport {
    UlNasTransport {
        session: session(number),
        payload: container(0xC1),
        request: Some(RequestType::Initial),
        slice: None,
        dnn: None,
    }
}

/// Something about a session that the phone has.
pub(crate) fn later(number: u8, octet: u8) -> UlNasTransport {
    UlNasTransport {
        payload: container(octet),
        request: None,
        ..wish(number)
    }
}

/// A registered phone that may use the slices 1 to 3, of which it gets 1 by default.
fn registered() -> (Network, SecurityContext) {
    registered_in(&["1", "2", "3"])
}

/// The same with only some of the slices.
pub(crate) fn registered_in(names: &[&str]) -> (Network, SecurityContext) {
    let (mut network, mut phone) = Network::secured();
    let complete = whole_request(slices(names));
    let log = network.finish(&mut phone, complete);
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(names)));
    network.uplink(protected(&mut phone, RegistrationComplete));
    (network, phone)
}

pub(crate) fn say(
    network: &mut Network,
    phone: &mut SecurityContext,
    message: UlNasTransport,
) -> Log {
    network.uplink(protected(phone, message))
}

/// The one question in `sent`, about a new session.
pub(crate) fn creation(sent: &[Sent]) -> &Request<CreateSmContext> {
    match sent {
        [Sent::Nsmf(nsmf::Message::CreateSmContext(request))] => request,
        other => panic!("unexpected {other:?}"),
    }
}

/// The one question in `sent`, about a session that the SMF knows.
pub(crate) fn update(sent: &[Sent]) -> &Request<UpdateSmContext> {
    match sent {
        [Sent::Nsmf(nsmf::Message::UpdateSmContext(request))] => request,
        other => panic!("unexpected {other:?}"),
    }
}

/// The contexts that an SMF was asked to release, and what else it was sent.
pub(crate) fn releases(sent: &[Sent]) -> (Vec<SmContextRef>, &[Sent]) {
    let context = |sent: &Sent| match sent {
        Sent::Nsmf(nsmf::Message::ReleaseSmContext(Request { operation, .. })) => {
            let ReleaseSmContext { context } = operation;
            Some(*context)
        }
        _ => None,
    };
    let released: Vec<_> = sent.iter().map_while(context).collect();
    let (_, others) = sent.split_at(released.len());
    (released, others)
}

pub(crate) fn answer_creation(
    network: &mut Network,
    smf: NodeId,
    request: &Request<CreateSmContext>,
    result: Result<SmContextRef, CreateError>,
) -> Log {
    let result = result.map(|context| SmContextCreated {
        context,
        recovery_time: RecoveryTime::ZERO,
    });
    let response = nsmf::Message::CreateSmContextResponse(request.respond(result));
    network.send(smf, Sent::Nsmf(response))
}

pub(crate) fn answer_update(
    network: &mut Network,
    request: &Request<UpdateSmContext>,
    result: Result<Updated, UpdateError>,
) -> Log {
    let response = nsmf::Message::UpdateSmContextResponse(request.respond(result));
    network.send(SMF, Sent::Nsmf(response))
}

/// Until the SMF of slice 1 has a context for the session.
pub(crate) fn open(
    network: &mut Network,
    phone: &mut SecurityContext,
    number: u8,
    context: SmContextRef,
) {
    let asked = say(network, phone, wish(number));
    let (_, others) = releases(&asked.smf);
    let log = answer_creation(network, SMF, creation(others), Ok(context));
    log.assert_silent();
    assert_eq!(log.reported, []);
}

/// An SMF has something for the gNB and the phone.
pub(crate) fn transfer(network: &mut Network, smf: NodeId, number: u8, gnb: ToGnb) -> Log {
    let operation = N1N2MessageTransfer {
        supi: supi(),
        session: session(number),
        context: CURRENT,
        slice: "1".parse().unwrap(),
        nas: Some(container(0xC2)),
        gnb: Some(gnb),
        skip_if_idle: false,
        notify: None,
        recovery_time: RecoveryTime::ZERO,
    };
    network.transfer(smf, operation)
}

/// The AMF sends a message of an SMF to the phone. This is what its gNB gets.
pub(crate) fn sent_to_phone(network: &mut Network, octet: u8) -> NasPdu {
    let operation = N1N2MessageTransfer {
        supi: supi(),
        session: session(5),
        context: CURRENT,
        slice: "1".parse().unwrap(),
        nas: Some(container(octet)),
        gnb: None,
        skip_if_idle: false,
        notify: None,
        recovery_time: RecoveryTime::ZERO,
    };
    let log = network.transfer(SMF, operation);
    NasPdu(log.nas().to_vec())
}

pub(crate) fn transferred(result: Result<Transferred, namf::Error>) -> [Sent; 1] {
    let id = TRANSFER;
    let response = namf::Message::N1N2MessageTransferResponse(Response {
        overload: None,
        id,
        result,
    });
    [Sent::Namf(response)]
}

/// Has the gNB set the session up, which it does not have. It has not answered yet.
pub(crate) fn offer(network: &mut Network, number: u8) {
    let log = transfer(network, SMF, number, ToGnb::SetUp(Transfer(vec![1])));
    assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
    assert!(matches!(
        log.n2[..],
        [ngap::Message::PduSessionResourceSetupRequest(_)]
    ));
}

pub(crate) fn items(numbers: &[u8]) -> Option<Vec<SessionItem>> {
    let item = |number: &u8| SessionItem {
        session: session(*number),
        transfer: Transfer(vec![*number]),
    };
    (!numbers.is_empty()).then(|| numbers.iter().map(item).collect())
}

/// The gNB says how it went. The octets about a session are its number.
pub(crate) fn gnb_set_up(network: &mut Network, set_up: &[u8], failed: &[u8]) -> Log {
    network.n2(PduSessionResourceSetupResponse {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        set_up: items(set_up),
        failed: items(failed),
        diagnostics: None,
    })
}

fn gnb_released(network: &mut Network, released: &[u8]) -> Log {
    network.n2(PduSessionResourceReleaseResponse {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        released: items(released),
        location: None,
        diagnostics: None,
    })
}

/// The gNB answers this message of the SMF, by its number.
fn from_gnb(context: SmContextRef, gnb: FromGnb, after: u64) -> UpdateSmContext {
    UpdateSmContext {
        context,
        nas: None,
        gnb: Some(gnb),
        user_plane: None,
        handover: None,
        location: None,
        release: None,
        after: (after > 0).then_some(RequestId(after)),
    }
}

/// The AMF has the gNB release a session on its own.
pub(crate) fn own_release(network: &Network, number: u8) -> ngap::Message {
    let cause = Cause::Nas(CauseNas::NormalRelease);
    let command = PduSessionResourceReleaseCommand {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        nas: None,
        sessions: vec![SessionItem {
            session: session(number),
            transfer: ReleaseCommandTransfer { cause }.encode().unwrap(),
        }],
    };
    command.into()
}

pub(crate) fn read(phone: &mut SecurityContext, NasPdu(octets): &NasPdu) -> DlNasTransport {
    match phone.open(octets) {
        Ok(nas::Message::DlNasTransport(transport)) => transport,
        other => panic!("unexpected {other:?}"),
    }
}

/// The phone gets its own message back, and no SMF gets anything.
pub(crate) fn assert_sent_back(phone: &mut SecurityContext, log: &Log, message: &UlNasTransport) {
    let expected = DlNasTransport {
        session: message.session,
        payload: message.payload.clone(),
        cause: Some(GmmCause::PayloadWasNotForwarded),
        back_off: None,
    };
    assert_eq!(read(phone, &NasPdu(log.nas().to_vec())), expected);
    assert_eq!((&log.smf[..], &log.other_smf[..]), (&[][..], &[][..]));
    let session = message.session;
    assert!(matches!(
        log.reported[..],
        [Event::NotForwarded { session: about, .. }] if about == session
    ));
}

pub(crate) fn given_up(number: u8) -> Event {
    Event::SessionGivenUp {
        supi: supi(),
        session: session(number),
    }
}

/// TS 23.502 §4.3.2.2.1 and §4.3.4.2, from the first message to the last.
#[test]
fn passes_messages_between_phone_gnb_and_smf() {
    let (mut network, mut phone) = registered();
    let asked = say(&mut network, &mut phone, wish(5));
    assert_eq!(asked.n2, []);
    let request = creation(&asked.smf);
    let expected = CreateSmContext {
        supi: supi(),
        guami: "999-70-010041".parse().unwrap(),
        session: session(5),
        slice: "1".parse().unwrap(),
        dnn: "internet".parse().unwrap(),
        nas: container(0xC1),
        gnb: Some("000001/24".parse().unwrap()),
        has_priority: false,
        recovery_time: RecoveryTime::ZERO,
    };
    assert_eq!(request.operation, expected);
    answer_creation(&mut network, SMF, request, Ok(FIRST)).assert_silent();

    offer(&mut network, 5);
    let log = gnb_set_up(&mut network, &[5], &[]);
    let expected = from_gnb(FIRST, FromGnb::SetUp(Transfer(vec![5])), 1);
    assert_eq!(update(&log.smf).operation, expected);
    let log = answer_update(&mut network, update(&log.smf), Ok(Updated::default()));
    log.assert_silent();

    // The phone wants to close it.
    let log = say(&mut network, &mut phone, later(5, 0xD1));
    let expected = UpdateSmContext {
        context: FIRST,
        nas: Some(container(0xD1)),
        gnb: None,
        user_plane: None,
        handover: None,
        location: None,
        release: None,
        after: Some(RequestId(1)),
    };
    assert_eq!(update(&log.smf).operation, expected);
    let updated = Updated {
        nas: Some(container(0xD3)),
        gnb: Some(ToGnb::Release(Transfer(vec![2]))),
    };
    let log = answer_update(&mut network, update(&log.smf), Ok(updated));
    assert_eq!(log.smf, []);
    let [ngap::Message::PduSessionResourceReleaseCommand(command)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let item = SessionItem {
        session: session(5),
        transfer: Transfer(vec![2]),
    };
    assert_eq!(command.sessions, [item]);
    let nas = read(&mut phone, command.nas.as_ref().unwrap());
    assert_eq!((nas.payload, nas.cause), (container(0xD3), None));

    let log = gnb_released(&mut network, &[5]);
    let expected = from_gnb(FIRST, FromGnb::Released(Transfer(vec![5])), 0);
    assert_eq!(update(&log.smf).operation, expected);
    assert_eq!(log.reported, []);
}

/// TS 24.501 §5.4.5.2.3 a) 1) iii).
#[test]
fn chooses_the_smf_by_slice() {
    let (mut network, mut phone) = registered();
    for (slice, dnn, expected) in [
        (None, None, (SMF, "1", "internet")),
        (None, Some("lab"), (SMF, "1", "lab")),
        (Some("3"), None, (OTHER_SMF, "3", "company")),
        (Some("3"), Some("lab"), (OTHER_SMF, "3", "lab")),
    ] {
        let message = UlNasTransport {
            slice: slice.map(|slice| slice.parse().unwrap()),
            dnn: dnn.map(|dnn| dnn.parse().unwrap()),
            ..wish(1)
        };
        let log = say(&mut network, &mut phone, message);
        let (smf, slice, dnn) = expected;
        let (asked, not_asked) = if smf == SMF {
            (&log.smf, &log.other_smf)
        } else {
            (&log.other_smf, &log.smf)
        };
        assert_eq!(not_asked, &[]);
        let CreateSmContext {
            slice: sent_slice,
            dnn: sent_dnn,
            gnb,
            ..
        } = &creation(asked).operation;
        // Only an SMF that chooses between UPFs learns the gNB.
        assert_eq!(gnb.is_some(), smf == SMF);
        assert_eq!(*sent_slice, slice.parse().unwrap());
        assert_eq!(*sent_dnn, dnn.parse().unwrap());
    }
}

/// TS 24.501 §5.4.5.2.5 a) 1) and 7).
#[test]
fn returns_a_message_that_no_smf_can_get() {
    let (mut network, mut phone) = registered();
    let in_slice = |slice: &str| UlNasTransport {
        slice: Some(slice.parse().unwrap()),
        ..wish(5)
    };
    let of_kind = |request| UlNasTransport { request, ..wish(5) };
    for message in [
        // Allowed, but without an SMF.
        in_slice("2"),
        // Not in the network.
        in_slice("4"),
        // There is no such session.
        later(5, 0xD1),
        of_kind(Some(RequestType::Modification)),
        // Not implemented.
        of_kind(Some(RequestType::Existing)),
        of_kind(Some(RequestType::InitialEmergency)),
        of_kind(Some(RequestType::ExistingEmergency)),
        of_kind(Some(RequestType::MultiAccess)),
    ] {
        let log = say(&mut network, &mut phone, message.clone());
        assert_sent_back(&mut phone, &log, &message);
    }

    // The SMF has not named the session yet.
    say(&mut network, &mut phone, wish(5));
    let log = say(&mut network, &mut phone, later(5, 0xD1));
    assert_sent_back(&mut phone, &log, &later(5, 0xD1));

    open(&mut network, &mut phone, 6, FIRST);
    let modification = |slice: &str| UlNasTransport {
        request: Some(RequestType::Modification),
        session: session(6),
        ..in_slice(slice)
    };
    let log = say(&mut network, &mut phone, modification("1"));
    assert_eq!(update(&log.smf).operation.context, FIRST);
    let log = say(&mut network, &mut phone, modification("4"));
    assert_sent_back(&mut phone, &log, &modification("4"));
}

/// The SMF of slice 3 would take it (TS 24.501 §5.4.5.2.5 a) 13).
#[test]
fn a_phone_gets_no_session_in_a_slice_that_it_may_not_use() {
    let (mut network, mut phone) = registered_in(&["1", "2"]);
    let message = UlNasTransport {
        slice: Some("3".parse().unwrap()),
        ..wish(5)
    };
    let log = say(&mut network, &mut phone, message.clone());
    assert_sent_back(&mut phone, &log, &message);
}

/// Only a registered phone can have a session.
#[test]
fn drops_the_wish_of_a_phone_that_is_not_registered() {
    let (mut network, mut phone) = Network::secured();
    let log = say(&mut network, &mut phone, wish(5));
    log.assert_silent();
}

#[test]
fn a_session_that_the_smf_refuses_is_gone() {
    let (mut network, mut phone) = registered();
    for nas in [Some(container(0xC3)), None] {
        let asked = say(&mut network, &mut phone, wish(5));
        let error = CreateError {
            error: nsmf::Error::DnnDenied,
            nas: nas.clone(),
            recovery_time: RecoveryTime::ZERO,
        };
        let log = answer_creation(&mut network, SMF, creation(&asked.smf), Err(error));
        assert_eq!(log.smf, []);
        if let Some(nas) = nas {
            let refusal = read(&mut phone, &NasPdu(log.nas().to_vec()));
            assert_eq!((refusal.payload, refusal.cause), (nas, None));
        } else {
            assert_eq!(log.n2, []);
        }
        let log = say(&mut network, &mut phone, later(5, 0xD1));
        assert_sent_back(&mut phone, &log, &later(5, 0xD1));
    }
}

/// TS 38.413 §8.2.1.2: what fails is reported to the SMF, which then refuses the session.
#[test]
fn a_failure_at_the_gnb_reaches_the_smf_and_the_phone() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    offer(&mut network, 5);
    let log = gnb_set_up(&mut network, &[], &[5]);
    let expected = from_gnb(FIRST, FromGnb::NotSetUp(Transfer(vec![5])), 1);
    assert_eq!(update(&log.smf).operation, expected);

    let refusal = Updated {
        nas: Some(container(0xC3)),
        gnb: None,
    };
    let log = answer_update(&mut network, update(&log.smf), Ok(refusal));
    let nas = read(&mut phone, &NasPdu(log.nas().to_vec()));
    assert_eq!(nas.payload, container(0xC3));

    // The gNB has nothing to release when the phone tries again.
    let log = say(&mut network, &mut phone, wish(5));
    assert_eq!(log.n2, []);
}

#[test]
fn several_sessions_do_not_disturb_each_other() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    open(&mut network, &mut phone, 6, SECOND);
    offer(&mut network, 5);
    offer(&mut network, 6);

    // One answer about both.
    let log = gnb_set_up(&mut network, &[6], &[5]);
    let updates: Vec<_> = (log.smf.iter())
        .map(|sent| update(std::slice::from_ref(sent)).operation.clone())
        .collect();
    let expected = [
        from_gnb(SECOND, FromGnb::SetUp(Transfer(vec![6])), 2),
        from_gnb(FIRST, FromGnb::NotSetUp(Transfer(vec![5])), 1),
    ];
    assert_eq!(updates, expected);

    // The first one ends, and the second one goes on.
    assert_eq!(notify(&mut network, SMF, 5, FIRST), Ok(()));
    let log = say(&mut network, &mut phone, later(5, 0xD1));
    assert_sent_back(&mut phone, &log, &later(5, 0xD1));
    let log = say(&mut network, &mut phone, later(6, 0xD1));
    assert_eq!(update(&log.smf).operation.context, SECOND);
}

/// An SMF says that a session is gone. Returns what the AMF answers.
pub(crate) fn notify(
    network: &mut Network,
    smf: NodeId,
    number: u8,
    context: SmContextRef,
) -> Result<(), nsmf::Error> {
    let operation = NotifySmContextStatus {
        supi: supi(),
        session: session(number),
        context,
    };
    let id = RequestId(8);
    let message = nsmf::Message::NotifySmContextStatus(Request { id, operation });
    let log = network.send(smf, Sent::Nsmf(message));
    let sent = if smf == SMF { log.smf } else { log.other_smf };
    let [Sent::Nsmf(nsmf::Message::NotifySmContextStatusResponse(response))] = &sent[..] else {
        panic!("unexpected {sent:?}");
    };
    let gone = Event::SessionReleased {
        supi: supi(),
        session: session(number),
    };
    let expected = response.result.is_ok().then_some(gone);
    assert_eq!(log.reported, Vec::from_iter(expected));
    response.result
}

/// The phone uses the number of a session again (TS 24.501 §5.4.5.2.5 a) 12).
#[test]
fn a_new_session_replaces_the_one_with_the_same_number() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    offer(&mut network, 5);
    gnb_set_up(&mut network, &[5], &[]);

    let log = say(&mut network, &mut phone, wish(5));
    let (released, others) = releases(&log.smf);
    assert_eq!(released, [FIRST]);
    assert_eq!(log.n2, [own_release(&network, 5)]);
    assert_eq!(log.reported, [given_up(5)]);

    // Late messages about the old one, before and after the SMF names the new one.
    let gone = Err(nsmf::Error::ContextNotFound);
    assert_eq!(notify(&mut network, SMF, 5, FIRST), gone);
    let log = answer_creation(&mut network, SMF, creation(others), Ok(SECOND));
    log.assert_silent();
    assert_eq!(notify(&mut network, SMF, 5, FIRST), gone);

    // The SMF is not told about the release that it did not ask for.
    let log = gnb_released(&mut network, &[5]);
    log.assert_silent();
    assert_eq!(log.reported, []);
    offer(&mut network, 5);
    let log = gnb_set_up(&mut network, &[5], &[]);
    assert_eq!(update(&log.smf).operation.context, SECOND);
    assert_eq!(notify(&mut network, SMF, 5, SECOND), Ok(()));
}

/// A copy of the question can open a session after the AMF had its answer. A copy of the answer
/// changes nothing.
#[test]
fn a_session_that_no_phone_has_is_released() {
    let (mut network, mut phone) = registered();
    let asked = say(&mut network, &mut phone, wish(5));
    let request = creation(&asked.smf);
    for (context, released) in [(FIRST, vec![]), (FIRST, vec![]), (SECOND, vec![SECOND])] {
        let log = answer_creation(&mut network, SMF, request, Ok(context));
        assert_eq!(releases(&log.smf), (released, &[][..]));
    }
    assert_eq!(network.amf().data_sessions().count(), 1);
}

/// The answer that names a session is slower than the notice that it is gone. A notice about
/// another one changes nothing.
#[test]
fn a_session_can_be_gone_before_the_amf_knows_its_name() {
    for (gone, is_known) in [(FIRST, false), (SECOND, true)] {
        let (mut network, mut phone) = registered();
        let asked = say(&mut network, &mut phone, wish(5));
        let answer = notify(&mut network, SMF, 5, gone);
        assert_eq!(answer, Err(nsmf::Error::ContextNotFound));
        let log = answer_creation(&mut network, SMF, creation(&asked.smf), Ok(FIRST));
        log.assert_silent();
        let released = Event::SessionReleased {
            supi: supi(),
            session: session(5),
        };
        let expected = (!is_known).then_some(released);
        assert_eq!(log.reported, Vec::from_iter(expected));
        assert_eq!(network.amf().data_sessions().count(), usize::from(is_known));
    }
}

/// The old session ends also if there is no new one (TS 24.501 §5.4.5.2.5 a) 12).
#[test]
fn a_new_session_that_no_smf_can_get_still_ends_the_old_one() {
    let (mut network, mut phone) = registered();
    // One slice has no SMF, and the other is not allowed.
    for slice in ["2", "4"] {
        open(&mut network, &mut phone, 5, FIRST);
        offer(&mut network, 5);
        gnb_set_up(&mut network, &[5], &[]);
        let message = UlNasTransport {
            slice: Some(slice.parse().unwrap()),
            ..wish(5)
        };

        let log = say(&mut network, &mut phone, message);

        assert_eq!(releases(&log.smf), (vec![FIRST], &[][..]));
        let [release, ngap::Message::DownlinkNasTransport(answer)] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        assert_eq!(*release, own_release(&network, 5));
        let refusal = read(&mut phone, &answer.nas);
        assert_eq!(refusal.cause, Some(GmmCause::PayloadWasNotForwarded));
        assert_eq!(log.reported[0], given_up(5));
        gnb_released(&mut network, &[5]);
        let log = say(&mut network, &mut phone, later(5, 0xD1));
        assert_sent_back(&mut phone, &log, &later(5, 0xD1));
    }
}

/// The gNB answers about the old session when the phone has the new one already.
#[test]
fn a_late_answer_of_the_gnb_is_not_taken_for_one_about_the_new_session() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    offer(&mut network, 5);
    open(&mut network, &mut phone, 5, SECOND);
    offer(&mut network, 5);

    let log = gnb_set_up(&mut network, &[], &[5]);
    log.assert_silent();
    let log = gnb_released(&mut network, &[5]);
    log.assert_silent();
    let log = gnb_set_up(&mut network, &[5], &[]);
    let expected = from_gnb(SECOND, FromGnb::SetUp(Transfer(vec![5])), 2);
    assert_eq!(update(&log.smf).operation, expected);

    // Nothing else was asked.
    let log = gnb_set_up(&mut network, &[5], &[7]);
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored, Event::Ignored]);
}

/// The gNB would refuse a session that it has already (TS 38.413 §8.2.1.4). If its answer was lost,
/// the SMF does not know that it has it.
#[test]
fn a_session_that_the_gnb_may_have_is_released_first() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    offer(&mut network, 5);
    let release = own_release(&network, 5);
    for is_answered in [false, true] {
        let log = transfer(&mut network, SMF, 5, ToGnb::SetUp(Transfer(vec![5])));
        assert_eq!(log.n2, std::slice::from_ref(&release));
        // The SMF does not have to wait for that.
        assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
        if !is_answered {
            // Nobody wants to know any more how the first setup went.
            gnb_set_up(&mut network, &[5], &[]).assert_silent();
        }
        let log = gnb_released(&mut network, &[5]);
        assert_eq!(log.smf, []);
        assert!(matches!(
            log.n2[..],
            [ngap::Message::PduSessionResourceSetupRequest(_)]
        ));
        let log = gnb_set_up(&mut network, &[5], &[]);
        assert_eq!(update(&log.smf).operation.context, FIRST);
    }
}

/// If the session ends or has to go in the meantime, nothing comes after the release.
#[test]
fn a_session_that_ends_is_not_set_up_again() {
    for is_replaced in [false, true] {
        let (mut network, mut phone) = registered();
        open(&mut network, &mut phone, 5, FIRST);
        offer(&mut network, 5);
        transfer(&mut network, SMF, 5, ToGnb::SetUp(Transfer(vec![1])));
        if is_replaced {
            open(&mut network, &mut phone, 5, SECOND);
        } else {
            let log = transfer(&mut network, SMF, 5, ToGnb::Release(Transfer(vec![2])));
            assert_eq!(log.n2.len(), 1);
        }
        let log = gnb_released(&mut network, &[5]);
        log.assert_silent();
        assert_eq!(log.reported, []);
    }
}

/// Only the answer to the release is lost.
#[test]
fn a_new_session_does_not_need_the_answer_to_the_release() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    offer(&mut network, 5);
    gnb_set_up(&mut network, &[5], &[]);
    open(&mut network, &mut phone, 5, SECOND);
    offer(&mut network, 5);
    let log = gnb_set_up(&mut network, &[5], &[]);
    assert_eq!(update(&log.smf).operation.context, SECOND);
}

/// A gNB behind two lines that keep the order of the messages, but can be slow or lose some.
#[derive(Default)]
struct SlowGnb {
    /// The tunnel of the session. Each setup makes another one.
    tunnel: Option<u8>,
    tunnels: u8,
    to_gnb: VecDeque<ngap::Message>,
    to_amf: VecDeque<Answer>,
}

#[derive(Debug)]
enum Answer {
    SetUp(u8),
    Refused,
    Released,
}

impl SlowGnb {
    /// The SMF wants the session set up, for the first time or again.
    fn ask(&mut self, network: &mut Network) {
        let log = transfer(network, SMF, 5, ToGnb::SetUp(Transfer(vec![1])));
        assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
        self.to_gnb.extend(log.n2);
    }

    /// The gNB gets the next message, and answers it.
    fn work(&mut self) {
        let answer = match self.to_gnb.pop_front() {
            Some(ngap::Message::PduSessionResourceSetupRequest(_)) => {
                if self.tunnel.is_none() {
                    self.tunnels += 1;
                    self.tunnel = Some(self.tunnels);
                    Answer::SetUp(self.tunnels)
                } else {
                    Answer::Refused
                }
            }
            Some(ngap::Message::PduSessionResourceReleaseCommand(_)) => {
                self.tunnel = None;
                Answer::Released
            }
            None => return,
            other => panic!("unexpected {other:?}"),
        };
        self.to_amf.push_back(answer);
    }

    /// The AMF gets the next answer. Returns the tunnel of which the SMF hears then.
    fn answer(&mut self, network: &mut Network) -> Option<u8> {
        let log = match self.to_amf.pop_front()? {
            Answer::SetUp(tunnel) => {
                let transfer = Transfer(vec![tunnel]);
                let session = session(5);
                network.n2(PduSessionResourceSetupResponse {
                    amf_ue_id: network.id,
                    ran_ue_id: network.ran_id(),
                    set_up: Some(vec![SessionItem { session, transfer }]),
                    failed: None,
                    diagnostics: None,
                })
            }
            Answer::Refused => gnb_set_up(network, &[], &[5]),
            Answer::Released => gnb_released(network, &[5]),
        };
        self.to_gnb.extend(log.n2);
        if log.smf.is_empty() {
            return None;
        }
        match &update(&log.smf).operation.gnb {
            Some(FromGnb::SetUp(Transfer(tunnel))) => Some(tunnel[0]),
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// Whatever is slow or lost, the SMF only hears of the tunnel that the gNB has, and is not left
/// without one for good.
#[test]
fn the_smf_only_hears_of_the_tunnel_that_the_gnb_has() {
    let mut random: u32 = 1;
    let mut heard = [0, 0];
    for _ in 0..500 {
        let (mut network, mut phone) = registered();
        open(&mut network, &mut phone, 5, FIRST);
        let mut gnb = SlowGnb::default();
        gnb.ask(&mut network);
        for step in 0..30 {
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let loses = (random >> 16).is_multiple_of(4);
            // It goes well in the end.
            let is_last = step >= 20;
            if step == 20 {
                network.wait(Duration::from_secs(30));
                (gnb.to_gnb, gnb.to_amf) = Default::default();
                gnb.ask(&mut network);
            }
            match (random >> 20) % 5 {
                0 if !is_last => gnb.ask(&mut network),
                1 if !is_last => {
                    network.wait(Duration::from_secs(1));
                }
                2 if loses && !is_last => {
                    gnb.to_gnb.pop_front();
                }
                3 if loses && !is_last => {
                    gnb.to_amf.pop_front();
                }
                choice => {
                    if is_last || choice % 2 == 0 {
                        gnb.work();
                    }
                    if (is_last || choice % 2 == 1)
                        && let Some(tunnel) = gnb.answer(&mut network)
                    {
                        assert_eq!(Some(tunnel), gnb.tunnel);
                        assert_eq!(gnb.to_gnb, [], "it is about to change");
                        heard[usize::from(is_last)] += 1;
                    }
                }
            }
        }
    }
    let [before, after] = heard;
    assert!(before > 100, "{before}");
    assert_eq!(after, 500);
}

/// Has the gNB change a session, which it has not answered yet.
fn modify(network: &mut Network, number: u8) {
    let log = transfer(network, SMF, number, ToGnb::Modify(Transfer(vec![4])));
    assert_eq!(log.smf, transferred(Ok(Transferred::Initiated)));
    assert!(matches!(
        log.n2[..],
        [ngap::Message::PduSessionResourceModifyRequest(_)]
    ));
}

/// The same without anything for the phone.
fn transfer_to_gnb(network: &mut Network, number: u8) {
    let operation = N1N2MessageTransfer {
        supi: supi(),
        session: session(number),
        context: CURRENT,
        slice: "1".parse().unwrap(),
        nas: None,
        gnb: Some(ToGnb::Modify(Transfer(vec![4]))),
        skip_if_idle: false,
        notify: None,
        recovery_time: RecoveryTime::ZERO,
    };
    network.transfer(SMF, operation);
}

fn gnb_modified(network: &mut Network, modified: &[u8], failed: &[u8]) -> Log {
    network.n2(PduSessionResourceModifyResponse {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        modified: items(modified),
        failed: items(failed),
        location: None,
        diagnostics: None,
    })
}

/// TS 23.502 §4.3.3.2, steps 6 and 7.
#[test]
fn the_smf_learns_whether_the_gnb_changed_a_session() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    offer(&mut network, 5);
    gnb_set_up(&mut network, &[5], &[]);
    let transfer = Transfer(vec![5]);
    modify(&mut network, 5);
    let log = gnb_modified(&mut network, &[5], &[]);
    let expected = from_gnb(FIRST, FromGnb::Modified(transfer.clone()), 2);
    assert_eq!(update(&log.smf).operation, expected);
    modify(&mut network, 5);
    let log = gnb_modified(&mut network, &[], &[5]);
    let expected = from_gnb(FIRST, FromGnb::NotModified(transfer), 3);
    assert_eq!(update(&log.smf).operation, expected);

    // Nobody asked for this.
    let log = gnb_modified(&mut network, &[5], &[]);
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
}

/// The SMF gave one change up and began another. Without these numbers, it would take the answers to the
/// first for answers to the second.
#[test]
fn the_smf_learns_which_change_was_answered() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    let after = |log: &Log| update(&log.smf).operation.after.map(|id| id.0);
    assert_eq!(after(&say(&mut network, &mut phone, later(5, 0xD1))), None);
    offer(&mut network, 5);
    gnb_set_up(&mut network, &[5], &[]);
    modify(&mut network, 5);
    modify(&mut network, 5);
    assert_eq!(after(&gnb_modified(&mut network, &[5], &[])), Some(2));
    assert_eq!(after(&gnb_modified(&mut network, &[5], &[])), Some(3));
    assert_eq!(
        after(&say(&mut network, &mut phone, later(5, 0xD1))),
        Some(3)
    );
    // The SMF repeats only what is for the phone.
    sent_to_phone(&mut network, 0xC3);
    assert_eq!(
        after(&say(&mut network, &mut phone, later(5, 0xD1))),
        Some(4)
    );
    // The next message has nothing for the phone.
    transfer_to_gnb(&mut network, 5);
    assert_eq!(
        after(&say(&mut network, &mut phone, later(5, 0xD1))),
        Some(4)
    );
    assert_eq!(after(&gnb_modified(&mut network, &[5], &[])), Some(5));
}

/// A change says nothing about whether the gNB has the session, also if it fails.
#[test]
fn a_changed_session_is_still_released() {
    for (is_there, has_answered) in [(true, false), (true, true), (false, false)] {
        let (mut network, mut phone) = registered();
        open(&mut network, &mut phone, 5, FIRST);
        if is_there {
            offer(&mut network, 5);
            gnb_set_up(&mut network, &[5], &[]);
        }
        modify(&mut network, 5);
        if has_answered {
            gnb_modified(&mut network, &[], &[5]);
        }
        let log = say(&mut network, &mut phone, wish(5));
        let expected = is_there.then(|| own_release(&network, 5));
        assert_eq!(log.n2, Vec::from_iter(expected));
    }
}

/// An answer that the gNB left out does not hold up the later ones.
#[test]
fn an_answer_that_the_gnb_skips_is_not_expected_any_more() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    offer(&mut network, 5);
    open(&mut network, &mut phone, 5, SECOND);
    gnb_released(&mut network, &[5]).assert_silent();

    // The gNB is late, and nobody waits for it.
    let log = gnb_set_up(&mut network, &[5], &[]);
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
    offer(&mut network, 5);
    let log = gnb_set_up(&mut network, &[5], &[]);
    assert_eq!(update(&log.smf).operation.context, SECOND);
}

/// The old SMF is slow to answer, and learns that nobody wants its session.
#[test]
fn a_context_that_comes_too_late_is_released() {
    let (mut network, mut phone) = registered();
    let first = say(&mut network, &mut phone, wish(5));
    let message = UlNasTransport {
        slice: Some("3".parse().unwrap()),
        ..wish(5)
    };
    let second = say(&mut network, &mut phone, message);
    assert_eq!(second.smf, [], "there is no context to release yet");
    assert_eq!(second.reported, [given_up(5)]);

    // An answer of the wrong SMF does not count, and nobody wants its session either.
    let request = creation(&first.smf);
    let log = answer_creation(&mut network, OTHER_SMF, request, Ok(FIRST));
    assert_eq!((&log.smf[..], &log.n2[..]), (&[][..], &[][..]));
    assert_eq!(releases(&log.other_smf), (vec![FIRST], &[][..]));
    assert_eq!(log.reported, [Event::Ignored]);

    let log = answer_creation(&mut network, SMF, request, Ok(FIRST));
    assert_eq!(releases(&log.smf), (vec![FIRST], &[][..]));
    let created = answer_creation(
        &mut network,
        OTHER_SMF,
        creation(&second.other_smf),
        Ok(FIRST),
    );
    created.assert_silent();

    // The old one is not told that the new one is fine, although the name is the same.
    let set_up = || ToGnb::SetUp(Transfer(vec![1]));
    let log = transfer(&mut network, SMF, 5, set_up());
    let refused = Err(namf::Error::InvalidSmContext);
    assert_eq!(
        (&log.smf[..], &log.n2[..]),
        (&transferred(refused)[..], &[][..])
    );
    let gone = Err(nsmf::Error::ContextNotFound);
    assert_eq!(notify(&mut network, SMF, 5, FIRST), gone);
    let log = transfer(&mut network, OTHER_SMF, 5, set_up());
    assert_eq!(log.other_smf, transferred(Ok(Transferred::Initiated)));

    // A copy of an answer that was used opened no other session, also once that one ended.
    assert_eq!(notify(&mut network, OTHER_SMF, 5, FIRST), Ok(()));
    let request = creation(&second.other_smf);
    let log = answer_creation(&mut network, OTHER_SMF, request, Ok(FIRST));
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
}

#[test]
fn an_smf_without_the_session_can_send_nothing() {
    let (mut network, mut phone) = registered();
    let set_up = || ToGnb::SetUp(Transfer(vec![1]));
    let log = transfer(&mut network, SMF, 5, set_up());
    let refused = transferred(Err(namf::Error::ContextNotFound));
    assert_eq!((&log.smf[..], &log.n2[..]), (&refused[..], &[][..]));
    let gone = Err(nsmf::Error::ContextNotFound);
    assert_eq!(notify(&mut network, SMF, 5, FIRST), gone);

    // Not even while the AMF waits for the name of the context.
    say(&mut network, &mut phone, wish(5));
    let log = transfer(&mut network, SMF, 5, set_up());
    assert_eq!((&log.smf[..], &log.n2[..]), (&refused[..], &[][..]));
}

#[test]
fn an_answer_about_a_session_that_is_gone_is_dropped() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    let content = || Updated {
        nas: Some(container(0xD3)),
        gnb: Some(ToGnb::Release(Transfer(vec![2]))),
    };
    let asked = say(&mut network, &mut phone, later(5, 0xD1));
    assert_eq!(notify(&mut network, SMF, 5, FIRST), Ok(()));
    let log = answer_update(&mut network, update(&asked.smf), Ok(content()));
    log.assert_silent();
    // Each question has one answer.
    let log = answer_update(&mut network, update(&asked.smf), Ok(content()));
    assert_eq!(log.reported, [Event::Ignored]);

    // The phone has a new session since.
    open(&mut network, &mut phone, 5, FIRST);
    let asked = say(&mut network, &mut phone, later(5, 0xD1));
    open(&mut network, &mut phone, 5, SECOND);
    let log = answer_update(&mut network, update(&asked.smf), Ok(content()));
    log.assert_silent();
}

#[test]
fn a_failed_update_can_have_content_too() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    let failure = |error, nas| UpdateError {
        error,
        nas,
        gnb: None,
        recovery_time: RecoveryTime::ZERO,
    };
    let asked = say(&mut network, &mut phone, later(5, 0xFF));
    let status = failure(nsmf::Error::N1SmError, Some(container(0xD6)));
    let log = answer_update(&mut network, update(&asked.smf), Err(status));
    let nas = read(&mut phone, &NasPdu(log.nas().to_vec()));
    assert_eq!(nas.payload, container(0xD6));

    // The SMF has forgotten the session, so the AMF does too.
    let asked = say(&mut network, &mut phone, later(5, 0xD1));
    let unknown = failure(nsmf::Error::ContextNotFound, None);
    let log = answer_update(&mut network, update(&asked.smf), Err(unknown));
    log.assert_silent();
    let released = Event::SessionReleased {
        supi: supi(),
        session: session(5),
    };
    assert_eq!(log.reported, [released]);
    let log = say(&mut network, &mut phone, later(5, 0xD1));
    assert_sent_back(&mut phone, &log, &later(5, 0xD1));
}

/// The sessions outlast the connection. They end when the phone registers from the start,
/// because it has none then (TS 23.502 §4.2.2.2.2, step 14d).
#[test]
fn sessions_end_when_the_phone_registers_again() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    open(&mut network, &mut phone, 6, SECOND);
    offer(&mut network, 5);
    let back = returning(&network);
    let log = network.n2(UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(Cause::Nas(CauseNas::Unspecified)),
    });
    assert_eq!(suspended(&log.smf), [FIRST]);
    network.leave();

    let log = network.connect_in(1, phone.protect_initial(back.clone()).unwrap());
    assert!(is_recognized(&log));
    assert_eq!(releases(&log.smf), (vec![FIRST, SECOND], &[][..]));
    assert!(log.reported.ends_with(&[given_up(5), given_up(6)]));
    // The new connection never had them.
    assert_eq!(log.n2, []);
}

/// The gNB stays the same, so it has to release them as well.
#[test]
fn sessions_end_when_the_phone_registers_again_on_the_same_connection() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    open(&mut network, &mut phone, 6, SECOND);
    offer(&mut network, 6);
    let back = returning(&network);
    let log = network.uplink(protected(&mut phone, back));
    assert_eq!(releases(&log.smf), (vec![FIRST, SECOND], &[][..]));
    assert_eq!(log.n2, [own_release(&network, 6)]);
}

/// Nobody can use the sessions of a phone that has to start from the beginning.
#[test]
fn sessions_end_when_the_phone_cannot_come_back() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    // It says something else in clear on a new connection, and proves who it is. Then it
    // disappears before it has its new keys.
    let log = network.connect(request());
    let log = network.authenticate(&log);
    assert_eq!(log.smf, [], "the phone is still there");
    let log = network.n2(ngap::UeContextReleaseComplete {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        location: None,
        sessions: None,
        diagnostics: None,
    });
    assert_eq!(releases(&log.smf), (vec![FIRST], &[][..]));
    assert!(log.reported.contains(&given_up(5)));
}

/// A new request in clear on the same connection can be from someone else, so the AMF
/// does not know the phone any more.
#[test]
fn sessions_end_when_the_connection_gets_another_owner() {
    let (mut network, mut phone) = registered();
    open(&mut network, &mut phone, 5, FIRST);
    let log = network.connect(request());
    network.authenticate(&log);
    let other = rusty_core_codec::nas::RegistrationRequest {
        follow_on: true,
        ..request()
    };
    let log = network.say(other);
    assert_eq!(releases(&log.smf), (vec![FIRST], &[][..]));
}

/// The phone cannot read a message with the old keys once it was told to use new ones, so
/// what an SMF answers has to wait (TS 24.501 §5.4.2.3).
#[test]
fn an_answer_waits_while_the_phone_changes_its_keys() {
    let (mut network, mut old) = registered();
    open(&mut network, &mut old, 5, FIRST);
    age(&mut network, &mut old, (1 << 24) - 1000);
    let asked = network.uplink(protected(&mut old, RegistrationComplete));
    // The old keys are still good while the phone is authenticated.
    let question = say(&mut network, &mut old, later(5, 0xD1));
    let mut new = offer_new_keys(&mut network, &mut old, &asked);

    let updated = Updated {
        nas: Some(container(0xD3)),
        gnb: Some(ToGnb::Release(Transfer(vec![2]))),
    };
    let log = answer_update(&mut network, update(&question.smf), Ok(updated));
    log.assert_silent();
    // The gNB must not let the phone go before it got the answer (TS 23.502 §4.2.6, step 1).
    let log = network.n2(UeContextReleaseRequest {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        sessions: None,
        cause: Some(Cause::RadioNetwork(CauseRadioNetwork::UserInactivity)),
    });
    log.assert_silent();
    // The SMF sends a session, and gives it up before the phone has its keys.
    let set_up = || ToGnb::SetUp(Transfer(vec![1]));
    transfer(&mut network, SMF, 5, set_up()).assert_silent();
    assert_eq!(notify(&mut network, SMF, 5, FIRST), Ok(()));

    let complete = nas::SecurityModeComplete::default();
    let log = network.uplink(protected(&mut new, complete));
    let [ngap::Message::PduSessionResourceReleaseCommand(command)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    let nas = read(&mut new, command.nas.as_ref().unwrap());
    assert_eq!(nas.payload, container(0xD3));
    let refused = Err(namf::Error::ContextNotFound);
    assert_eq!(log.smf, transferred(refused));
}

/// The context of each session whose user plane an SMF has to take down.
fn suspended(sent: &[Sent]) -> Vec<SmContextRef> {
    let context = |sent: &Sent| match sent {
        Sent::Nsmf(nsmf::Message::UpdateSmContext(request)) => {
            let expected = UpdateSmContext {
                context: request.operation.context,
                nas: None,
                gnb: None,
                user_plane: Some(UserPlaneState::Deactivated),
                handover: None,
                location: None,
                release: None,
                after: None,
            };
            assert_eq!(request.operation, expected);
            expected.context
        }
        other => panic!("unexpected {other:?}"),
    };
    sent.iter().map(context).collect()
}

/// A phone with a session that its gNB has set up, one that the gNB has not confirmed, and
/// one that it does not know.
pub(crate) fn with_sessions() -> (Network, SecurityContext) {
    let (mut network, mut phone) = registered();
    for (number, context) in [(5, FIRST), (6, SECOND), (7, SmContextRef(3))] {
        open(&mut network, &mut phone, number, context);
    }
    offer(&mut network, 5);
    offer(&mut network, 6);
    gnb_set_up(&mut network, &[5], &[]);
    (network, phone)
}

/// TS 23.502 §4.2.6, step 5. The gNB need not say which sessions the phone had.
#[test]
fn a_lost_connection_takes_the_user_plane_down() {
    type End = fn(&mut Network) -> Log;
    let gnb_asks: End = |network| {
        network.n2(UeContextReleaseRequest {
            amf_ue_id: network.id,
            ran_ue_id: network.ran_id(),
            sessions: None,
            cause: Some(Cause::Nas(CauseNas::Unspecified)),
        })
    };
    let gnb_is_gone: End = |network| network.send(GNB, Sent::N2Lost);
    let gnb_forgot: End = Network::disconnect;
    for end in [gnb_asks, gnb_is_gone, gnb_forgot] {
        let (mut network, mut phone) = with_sessions();
        let request = service::wish(&network, None);
        let log = end(&mut network);
        assert_eq!(suspended(&log.smf), [FIRST, SECOND]);
        // Only once.
        if network.amf().connected_phones() > 0 {
            assert_eq!(network.disconnect().smf, []);
        }
        if network.amf().gnb(GNB).is_none() {
            network.n2(setup(1, "999-70"));
        }
        // They are still there when the phone comes back, and need nothing when it goes.
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        service::open_accept(&mut phone, &log);
        let log = say(&mut network, &mut phone, later(5, 0xD1));
        assert_eq!(update(&log.smf).operation.context, FIRST);
        assert_eq!(network.disconnect().smf, []);
    }
}

/// The new connection must not lose what the old one had.
#[test]
fn a_newer_connection_takes_the_old_user_plane_down_first() {
    let (mut network, mut phone) = with_sessions();
    let request = service::wish(&network, None);
    let old = network.id;
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    assert_eq!(suspended(&log.smf), [FIRST, SECOND]);
    offer(&mut network, 5);
    network.id = old;
    assert_eq!(network.disconnect().smf, []);
}

#[test]
fn a_phone_that_leaves_has_no_user_plane_to_take_down() {
    let (mut network, _) = with_sessions();
    let command = rusty_core_amf::Command::Deregister {
        supi: supi(),
        cause: GmmCause::ServicesNotAllowed,
    };
    let log = network.send(OPERATOR, Sent::Command(command));
    let (ended, others) = releases(&log.smf);
    assert_eq!((ended.len(), others), (3, &[][..]));
    assert_eq!(network.disconnect().smf, []);
}

/// The requests to bring user planes back, one for each session.
pub(crate) fn activations(sent: &[Sent]) -> Vec<Request<UpdateSmContext>> {
    let request = |sent: &Sent| match sent {
        Sent::Nsmf(nsmf::Message::UpdateSmContext(request)) => {
            let expected = UpdateSmContext {
                context: request.operation.context,
                nas: None,
                gnb: None,
                user_plane: Some(UserPlaneState::Activating),
                handover: None,
                location: None,
                release: None,
                after: None,
            };
            assert_eq!(request.operation, expected);
            request.clone()
        }
        other => panic!("unexpected {other:?}"),
    };
    sent.iter().map(request).collect()
}

/// The phone wants to send something in the first two of its sessions, and in one that nobody
/// knows.
pub(crate) fn wants_to_send(network: &Network) -> nas::ServiceRequest {
    let sessions = [5, 6, 9].map(session);
    nas::ServiceRequest {
        kind: nas::ServiceType::Data,
        uplink_data: Some(sessions.into()),
        ..service::wish(network, Some(&[5, 6, 7]))
    }
}

/// The SMF gives what the gNB needs. The octets are the number of the session.
pub(crate) fn activated(number: u8) -> Updated {
    Updated {
        nas: None,
        gnb: Some(ToGnb::SetUp(Transfer(vec![number]))),
    }
}

const REFUSED: Result<Updated, UpdateError> = Err(UpdateError {
    error: nsmf::Error::SystemFailure,
    nas: None,
    gnb: None,
    recovery_time: RecoveryTime::ZERO,
});

/// A phone that is back on a new connection and waits for the answers to these requests.
fn waiting() -> (Network, SecurityContext, Vec<Request<UpdateSmContext>>) {
    let (mut network, mut phone) = with_sessions();
    let request = wants_to_send(&network);
    network.disconnect();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let asked = activations(&log.smf);
    assert_eq!(asked.len(), 2);
    // The gNB gets the keys at once, and the phone has to wait.
    let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!(setup.nas, None);
    assert!(!log.reported.contains(&Event::ServiceAccepted(network.id)));
    (network, phone, asked)
}

/// Checks that the gNB has to set up this session, for which the phone gets no message.
pub(crate) fn assert_set_up_again(message: &ngap::Message, number: u8) {
    let ngap::Message::PduSessionResourceSetupRequest(request) = message else {
        panic!("unexpected {message:?}");
    };
    let [wanted] = &request.sessions[..] else {
        panic!("unexpected {request:?}");
    };
    assert_eq!((&request.nas, &wanted.nas), (&None, &None));
    assert_eq!(wanted.session, session(number));
    assert_eq!(wanted.transfer, Transfer(vec![number]));
}

/// The phone learns which of its sessions cannot send.
pub(crate) fn accept(without: &[u8]) -> nas::Message {
    let set = |numbers: &[u8]| Some(numbers.iter().copied().map(session).collect());
    let accept = nas::ServiceAccept {
        sessions: set(&[5, 6, 7]),
        not_reactivated: set(without),
    };
    accept.into()
}

/// What the phone reads in the last message for it.
pub(crate) fn answer(phone: &mut SecurityContext, log: &Log) -> nas::Message {
    let Some(ngap::Message::DownlinkNasTransport(message)) = log.n2.last() else {
        panic!("unexpected {:?}", log.n2);
    };
    phone.open(&message.nas.0).unwrap()
}

/// TS 23.502 §4.2.3.2.
#[test]
fn brings_back_the_user_planes_that_the_phone_wants() {
    for fails in [false, true] {
        let (mut network, mut phone, asked) = waiting();
        assert_eq!(asked[0].operation.context, FIRST);
        assert_eq!(asked[1].operation.context, SECOND);
        // The order of the answers does not matter.
        let log = answer_update(&mut network, &asked[1], Ok(activated(6)));
        let [message] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        assert_set_up_again(message, 6);
        assert_eq!(log.reported, []);

        let (outcome, without) = if fails {
            (REFUSED, &[5, 9][..])
        } else {
            (Ok(activated(5)), &[9][..])
        };
        let log = answer_update(&mut network, &asked[0], outcome);
        if !fails {
            assert_set_up_again(&log.n2[0], 5);
        }
        assert_eq!(answer(&mut phone, &log), accept(without));
        assert_eq!(log.reported, [Event::ServiceAccepted(network.id)]);

        // Later steps go on as for a new session.
        let log = gnb_set_up(&mut network, &[6], &[]);
        let set_up = FromGnb::SetUp(Transfer(vec![6]));
        assert_eq!(update(&log.smf).operation, from_gnb(SECOND, set_up, 0));
        let expected = if fails {
            vec![SECOND]
        } else {
            vec![FIRST, SECOND]
        };
        assert_eq!(suspended(&network.disconnect().smf), expected);
    }
}

/// Nothing keeps a tunnel for a phone that is gone again.
#[test]
fn a_connection_can_end_while_its_user_planes_come_back() {
    let (mut network, mut phone, asked) = waiting();
    answer_update(&mut network, &asked[0], Ok(activated(5)));
    let request = wants_to_send(&network);
    let log = network.disconnect();
    assert_eq!(suspended(&log.smf), [FIRST, SECOND]);
    // Its answer comes too late.
    let log = answer_update(&mut network, &asked[1], Ok(activated(6)));
    assert_eq!((log.n2, log.smf), (vec![], vec![]));

    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let asked = activations(&log.smf);
    assert_eq!(asked.len(), 2);
    answer_update(&mut network, &asked[0], Ok(activated(5)));
    let log = answer_update(&mut network, &asked[1], Ok(activated(6)));
    assert_eq!(answer(&mut phone, &log), accept(&[9]));
}

/// A phone that registers from the start gets no answer to what it wanted before.
#[test]
fn a_new_registration_drops_the_user_planes_that_come_back() {
    let (mut network, mut phone, asked) = waiting();
    let request = returning(&network);
    let log = network.uplink(protected(&mut phone, request));
    let log = network.answer_registration(&log, Ok(()));
    let log = network.answer_access_data(&log);
    let accept = phone.open(log.nas()).unwrap();
    assert!(matches!(accept, nas::Message::RegistrationAccept(_)));
    network.uplink(protected(&mut phone, RegistrationComplete));
    for (asked, number) in asked.iter().zip([5, 6]) {
        let log = answer_update(&mut network, asked, Ok(activated(number)));
        log.assert_silent();
        assert_eq!(log.reported, []);
    }
}

/// The sessions stay until the phone has proved who it is, so the SMFs have to know that no gNB
/// will have them.
#[test]
fn a_connection_can_end_while_a_phone_with_old_keys_registers_anew() {
    let (mut network, mut phone) = with_sessions();
    age(&mut network, &mut phone, (1 << 24) - 1000);
    let request = wants_to_send(&network);
    network.disconnect();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let asked = activations(&log.smf);
    assert_eq!(asked.len(), 2);
    let request = returning(&network);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.ausf.len(), 1);
    // The gNB does not get this one any more, so its SMF hears of it at once (issue #414).
    let log = answer_update(&mut network, &asked[0], Ok(activated(5)));
    assert_eq!((log.n2, suspended(&log.smf)), (vec![], vec![FIRST]));
    let log = network.disconnect();
    assert_eq!(suspended(&log.smf), [SECOND]);
}

/// Issue #414.
#[test]
fn a_refused_user_plane_is_not_taken_down_while_a_phone_registers_anew() {
    let (mut network, mut phone) = with_sessions();
    age(&mut network, &mut phone, (1 << 24) - 1000);
    let request = wants_to_send(&network);
    network.disconnect();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let asked = activations(&log.smf);
    let request = returning(&network);
    network.uplink(protected(&mut phone, request));
    answer_update(&mut network, &asked[0], REFUSED).assert_silent();
}

/// Issue #414. Only an answer that sets a session up needs that, and an SMF that asked itself hears
/// that its request failed.
#[test]
fn other_messages_of_smfs_take_no_user_plane_down_while_a_phone_registers_anew() {
    let (mut network, mut phone) = with_sessions();
    age(&mut network, &mut phone, (1 << 24) - 1000);
    let request = wants_to_send(&network);
    network.disconnect();
    network.connect_in(1, phone.protect_initial(request).unwrap());
    let asked = say(&mut network, &mut phone, later(5, 0xD1));
    let request = returning(&network);
    network.uplink(protected(&mut phone, request));
    let release = Updated {
        nas: Some(NasContainer(vec![0x2E, 0xD3])),
        gnb: Some(ToGnb::Release(Transfer(vec![2]))),
    };
    let log = answer_update(&mut network, update(&asked.smf), Ok(release));
    assert_eq!((log.n2, log.smf), (vec![], vec![]));

    // It waits for the new keys of the phone, which then registers anew instead.
    let (mut network, mut phone) = with_sessions();
    age(&mut network, &mut phone, (1 << 24) - 1000);
    let asked = network.uplink(protected(&mut phone, RegistrationComplete));
    offer_new_keys(&mut network, &mut phone, &asked);
    transfer(&mut network, SMF, 5, ToGnb::SetUp(Transfer(vec![1]))).assert_silent();
    let request = returning(&network);
    let log = network.uplink(protected(&mut phone, request));
    assert_eq!(log.smf, transferred(Err(namf::Error::RegistrationOngoing)));
}

/// The phone gave its service request up for the update, so it gets no answer to that (TS 24.501
/// §5.6.1.7, case d). Its sessions stay, so the gNB still gets them.
#[test]
fn user_planes_come_back_after_an_update_of_the_registration() {
    let (mut network, mut phone, asked) = waiting();
    let request = changed(&network, None);
    network.uplink(protected(&mut phone, request));
    for (asked, number) in asked.iter().zip([5, 6]) {
        let log = answer_update(&mut network, asked, Ok(activated(number)));
        assert_eq!((log.n2, log.smf), (vec![], vec![]));
    }
    let log = network.uplink(protected(&mut phone, RegistrationComplete));
    let [first, second] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_set_up_again(first, 5);
    assert_set_up_again(second, 6);
    assert_eq!(log.smf, []);
}

/// The SMF takes the tunnel down that it answers with, so the new gNB must not get it.
#[test]
fn an_answer_for_the_connection_before_does_not_reach_the_new_gnb() {
    for wants_it_again in [false, true] {
        let (mut network, mut phone, old) = waiting();
        let wish = wants_to_send(&network);
        let request = if wants_it_again {
            wish.clone()
        } else {
            service::wish(&network, Some(&[5, 6, 7]))
        };
        network.disconnect();
        let log = network.connect_in(1, phone.protect_initial(request).unwrap());
        let mut new = activations(&log.smf);
        for (old, number) in old.iter().zip([5, 6]) {
            let log = answer_update(&mut network, old, Ok(activated(number)));
            assert_eq!((log.n2, log.smf), (vec![], vec![]));
        }
        if !wants_it_again {
            assert_eq!(new, []);
            service::open_accept(&mut phone, &log);
            new = activations(&say_to_amf(&mut network, &mut phone, wish).smf);
        }
        // Each session is set up once.
        assert_eq!(new.len(), 2);
        let log = answer_update(&mut network, &new[0], Ok(activated(5)));
        let [message] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        assert_set_up_again(message, 5);
        let log = answer_update(&mut network, &new[1], Ok(activated(6)));
        assert_eq!(log.n2.len(), 2);
        assert_eq!(answer(&mut phone, &log), accept(&[9]));
    }
}

/// A connected phone can miss a user plane too. It does not ask for one that it has, so a message
/// was lost if the gNB has it (TS 24.501 §5.6.1.1).
#[test]
fn a_connected_phone_gets_what_it_misses() {
    let (mut network, mut phone, asked) = waiting();
    // It asks again before all is done.
    let request = wants_to_send(&network);
    let log = say_to_amf(&mut network, &mut phone, request.clone());
    assert_eq!((&log.smf[..], &log.n2[..]), (&[][..], &[][..]));
    answer_update(&mut network, &asked[0], Ok(activated(5)));
    let log = answer_update(&mut network, &asked[1], REFUSED);
    assert_eq!(answer(&mut phone, &log), accept(&[6, 9]));

    // The gNB still works on the first one, and then it is late.
    network.wait(Duration::from_millis(4999));
    let log = say_to_amf(&mut network, &mut phone, request.clone());
    let asked = activations(&log.smf);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].operation.context, SECOND);
    let log = answer_update(&mut network, &asked[0], REFUSED);
    assert_eq!(answer(&mut phone, &log), accept(&[6, 9]));
    network.wait(Duration::from_millis(1));
    let log = say_to_amf(&mut network, &mut phone, request);
    let asked = activations(&log.smf);
    assert_eq!(asked.len(), 2);
    let log = answer_update(&mut network, &asked[0], Ok(activated(5)));
    assert_eq!(log.n2, [own_release(&network, 5)]);
    assert_set_up_again(&gnb_released(&mut network, &[5]).n2[0], 5);
    let log = answer_update(&mut network, &asked[1], Ok(activated(6)));
    assert_set_up_again(&log.n2[0], 6);
    assert_eq!(answer(&mut phone, &log), accept(&[9]));
}

/// The phone asks for its sessions again after the gNB took long to set them up. Returns the new questions, of
/// which the SMF has answered the one about session 6.
fn asking_again() -> (Network, SecurityContext, Vec<Request<UpdateSmContext>>) {
    let (mut network, mut phone, asked) = waiting();
    for (asked, number) in asked.iter().zip([5, 6]) {
        answer_update(&mut network, asked, Ok(activated(number)));
    }
    network.wait(ANSWER_TIMEOUT);
    let request = wants_to_send(&network);
    let asked = activations(&say_to_amf(&mut network, &mut phone, request).smf);
    assert_eq!(asked.len(), 2);
    let log = answer_update(&mut network, &asked[1], Ok(activated(6)));
    assert_eq!(log.n2, [own_release(&network, 6)]);
    (network, phone, asked)
}

/// The request of the phone and the answer of the gNB crossed, so nothing was lost.
#[test]
fn a_session_is_not_set_up_again_if_the_gnb_answers_first() {
    for succeeds in [true, false] {
        let (mut network, mut phone, asked) = asking_again();
        let (set_up, failed): (&[u8], &[u8]) = if succeeds { (&[5], &[]) } else { (&[], &[5]) };
        let log = gnb_set_up(&mut network, set_up, failed);
        assert_eq!(update(&log.smf).operation.context, FIRST);
        let log = answer_update(&mut network, &asked[0], Ok(activated(5)));
        assert_eq!(log.n2.len(), 1, "only the answer to the phone");
        let without = if succeeds { &[9][..] } else { &[5, 9] };
        assert_eq!(answer(&mut phone, &log), accept(without));
    }
}

fn say_to_amf(
    network: &mut Network,
    phone: &mut SecurityContext,
    message: nas::ServiceRequest,
) -> Log {
    network.uplink(protected(phone, message))
}

/// New keys would make the phone miss the answer. They come right after it.
#[test]
fn new_keys_wait_until_the_user_planes_are_back() {
    let (mut network, mut phone) = with_sessions();
    age(&mut network, &mut phone, (1 << 24) - 1000);
    let request = wants_to_send(&network);
    network.disconnect();
    let log = network.connect_in(1, phone.protect_initial(request).unwrap());
    let asked = activations(&log.smf);
    assert_eq!(log.ausf, []);
    let log = answer_update(&mut network, &asked[0], Ok(activated(5)));
    assert_eq!(log.ausf, []);
    let log = answer_update(&mut network, &asked[1], Ok(activated(6)));
    assert_eq!(answer(&mut phone, &log), accept(&[9]));
    assert_eq!(log.ausf.len(), 1);
}

/// The gNB of the phone let sessions go by itself.
fn let_go(network: &Network, sessions: &[u8]) -> ngap::Message {
    let notify = PduSessionResourceNotify {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        notified: None,
        released: items(sessions),
        location: None,
    };
    notify.into()
}

/// TS 38.413 §8.2.4.2.
#[test]
fn an_smf_learns_which_sessions_a_gnb_let_go() {
    let (mut network, _) = with_sessions();
    // The gNB has not answered about 6 yet, has never heard of 7, and nobody has 8.
    let log = network.n2(let_go(&network, &[5, 6, 7, 8]));
    let told: Vec<_> = (log.smf.iter())
        .map(|sent| update(std::slice::from_ref(sent)).operation.clone())
        .collect();
    let said = |number| FromGnb::LetGo(Transfer(vec![number]));
    assert_eq!(
        told,
        [from_gnb(FIRST, said(5), 0), from_gnb(SECOND, said(6), 0)]
    );
    assert_eq!(log.reported, [Event::Ignored, Event::Ignored]);
    assert_eq!(log.n2, []);
    // Only once, also when the connection ends.
    let log = network.n2(let_go(&network, &[5, 6]));
    let twice = vec![Event::Ignored, Event::Ignored];
    assert_eq!((log.smf, log.reported), (vec![], twice));
    assert_eq!(suspended(&network.disconnect().smf), []);
    let nothing = PduSessionResourceNotify {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        notified: None,
        released: None,
        location: None,
    };
    assert_eq!(network.n2(nothing).smf, []);
}

/// TS 38.413 §8.2.4.2. One message can say both.
#[test]
fn an_smf_learns_what_became_of_flows() {
    let (mut network, _) = with_sessions();
    let notify = PduSessionResourceNotify {
        amf_ue_id: network.id,
        ran_ue_id: network.ran_id(),
        notified: items(&[5, 7]),
        released: items(&[6]),
        location: None,
    };
    let log = network.n2(notify.clone());
    let told: Vec<_> = (log.smf.iter())
        .map(|sent| update(std::slice::from_ref(sent)).operation.clone())
        .collect();
    let flows = FromGnb::Notified(Transfer(vec![5]));
    let session = FromGnb::LetGo(Transfer(vec![6]));
    let expected = [from_gnb(FIRST, flows, 0), from_gnb(SECOND, session, 0)];
    assert_eq!(told, expected);
    assert_eq!(log.reported, [Event::Ignored]);
    assert_eq!(log.n2, []);

    // The SMF wants it gone, so its flows do not matter any more.
    transfer(&mut network, SMF, 5, ToGnb::Release(Transfer(vec![2])));
    assert_eq!(network.n2(notify).smf, []);
}

/// The two cross. The SMF gets the answer that it waits for.
#[test]
fn a_gnb_can_let_a_session_go_that_it_has_to_release() {
    let (mut network, _) = with_sessions();
    let release = ToGnb::Release(Transfer(vec![2]));
    transfer(&mut network, SMF, 5, release);
    let log = network.n2(let_go(&network, &[5]));
    assert_eq!((log.smf, log.reported), (vec![], vec![Event::Ignored]));
    let log = gnb_released(&mut network, &[5]);
    let expected = from_gnb(FIRST, FromGnb::Released(Transfer(vec![5])), 3);
    assert_eq!(update(&log.smf).operation, expected);
    // Nothing of it is left.
    assert_eq!(network.n2(let_go(&network, &[5])).smf, []);

    // The same if the session comes back after the release.
    let set_up = |network: &mut Network| transfer(network, SMF, 6, ToGnb::SetUp(Transfer(vec![6])));
    assert_eq!(set_up(&mut network).n2, [own_release(&network, 6)]);
    let log = network.n2(let_go(&network, &[6]));
    assert_eq!((log.smf, log.reported), (vec![], vec![Event::Ignored]));
    let log = gnb_released(&mut network, &[6]);
    assert!(matches!(
        log.n2[..],
        [ngap::Message::PduSessionResourceSetupRequest(_)]
    ));

    // One that is set up again counts again when the connection ends.
    gnb_set_up(&mut network, &[6], &[]);
    network.n2(let_go(&network, &[6]));
    set_up(&mut network);
    assert_eq!(suspended(&network.disconnect().smf), [SECOND]);
}

#[test]
fn a_gnb_cannot_let_sessions_of_another_gnb_go() {
    let (mut network, _) = with_sessions();
    let log = network.n2_from(OTHER_GNB, let_go(&network, &[5]));
    let cause = Cause::RadioNetwork(CauseRadioNetwork::UnknownLocalUeNgapId);
    assert_eq!(
        (log.smf, log.reported),
        (vec![], vec![Event::WrongPhone(cause)])
    );
    assert!(matches!(log.n2[..], [ngap::Message::ErrorIndication(_)]));
}

/// A copy that comes too late is about an earlier session with the same number.
#[test]
fn a_gnb_that_still_has_a_session_that_it_let_go_gets_it_anew() {
    let (mut network, _) = with_sessions();
    let set_up = |network: &mut Network| transfer(network, SMF, 5, ToGnb::SetUp(Transfer(vec![5])));
    gnb_set_up(&mut network, &[5, 6], &[]);
    network.n2(let_go(&network, &[5]));
    // The AMF believes it at first.
    let log = set_up(&mut network);
    assert!(matches!(
        log.n2[..],
        [ngap::Message::PduSessionResourceSetupRequest(_)]
    ));
    let log = gnb_set_up(&mut network, &[], &[5]);
    let failed = FromGnb::NotSetUp(Transfer(vec![5]));
    assert_eq!(update(&log.smf).operation, from_gnb(FIRST, failed, 3));

    let log = set_up(&mut network);
    assert_eq!(log.n2, [own_release(&network, 5)]);
    let log = gnb_released(&mut network, &[5]);
    assert!(matches!(
        log.n2[..],
        [ngap::Message::PduSessionResourceSetupRequest(_)]
    ));
    let log = gnb_set_up(&mut network, &[5], &[]);
    assert_eq!(
        update(&log.smf).operation,
        from_gnb(FIRST, FromGnb::SetUp(Transfer(vec![5])), 0)
    );
    // Both know that it is gone, so what was said before does not count any more.
    set_up(&mut network);
    gnb_released(&mut network, &[5]);
    gnb_set_up(&mut network, &[], &[5]);
    let log = set_up(&mut network);
    assert!(matches!(
        log.n2[..],
        [ngap::Message::PduSessionResourceSetupRequest(_)]
    ));
}

/// TS 38.413 §8.2.1.4: the gNB has a session of which the AMF does not know.
#[test]
fn a_session_that_a_gnb_refuses_because_it_has_it_is_released_there() {
    for (cause, has_it) in [
        (CauseRadioNetwork::MultiplePduSessionIdInstances, true),
        (CauseRadioNetwork::Unspecified, false),
    ] {
        let (mut network, mut phone) = registered();
        open(&mut network, &mut phone, 5, FIRST);
        offer(&mut network, 5);
        let refusal = SetupFailureTransfer {
            cause: Cause::RadioNetwork(cause),
            diagnostics: None,
        };
        let transfer_of_gnb = refusal.encode().unwrap();
        let item = SessionItem {
            session: session(5),
            transfer: transfer_of_gnb.clone(),
        };
        let log = network.n2(PduSessionResourceSetupResponse {
            amf_ue_id: network.id,
            ran_ue_id: network.ran_id(),
            set_up: None,
            failed: Some(vec![item]),
            diagnostics: None,
        });
        // The SMF hears of it as of any other refusal.
        let said = update(&log.smf).operation.gnb.clone();
        assert_eq!(said, Some(FromGnb::NotSetUp(transfer_of_gnb)));
        let log = transfer(&mut network, SMF, 5, ToGnb::SetUp(Transfer(vec![5])));
        let is_released = log.n2 == [own_release(&network, 5)];
        assert_eq!(is_released, has_it);
    }
}
