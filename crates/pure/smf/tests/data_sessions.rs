//! The SMF opens and closes data sessions in the real UPF. The test plays the AMF, with
//! the phone and the gNB behind it, and the UDM.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

#[expect(dead_code, reason = "other tests use the rest")]
mod common;

use std::{cell::RefCell, net::Ipv4Addr, rc::Rc, time::Duration};

use common::{INTERNET, Network, UDM, UPF, deliver, smf_config};
use rusty_core_codec::{
    gtpu,
    icmp::{Echo, EchoKind},
    nas::{
        self, NasContainer,
        sm::{
            self, Body, Direction, EstablishmentAccept, EstablishmentReject, EstablishmentRequest,
            Matches, PacketFilter, PduAddress, QosRule, ReleaseCommand, ReleaseComplete,
            ReleaseReject, ReleaseRequest, SmCause, SscModes, Status, Transaction,
        },
    },
    ngap::{
        self, BearerForwarding, Cause, CauseNas, CauseRadioNetwork, FlowToMove,
        HandoverAcceptedTransfer, HandoverCommandTransfer, HandoverRefusedTransfer,
        HandoverRequiredTransfer, ModifyConfirmTransfer, ModifyIndicationTransfer,
        PathNotSwitchedTransfer, PathSwitchTransfer, PathSwitchedTransfer, ReleaseCommandTransfer,
        SetupFailureTransfer, SetupRequestTransfer, SetupResponseTransfer, Transfer, TunnelAddress,
    },
    pfcp::{
        self, Addresses, ApplyAction, BitRates, FarId, LocalTunnel, NetworkInstance,
        OuterHeaderCreation, PdrId, QerId, delivery::Datagram,
    },
    sbi::{
        OverloadControl, OwnOverload, RecoveryTime, Request, RequestId, Response, VALIDITY,
        namf::{self, N1N2MessageTransfer, NotifyTransferFailure, Transferred},
        npcf,
        nsmf::{
            self, CreateError, CreateSmContext, FromGnb, HandoverState, NotifySmContextStatus,
            ReleaseCause, ReleaseSmContext, SmContextRef, ToGnb, UpdateError, UpdateSmContext,
            Updated, UserPlaneState,
        },
        nudm::{self, Allowed, DefaultQos, SessionData},
    },
    session::{
        Ambr, Arp, ArpPriority, BitRate, CheckedRate, CheckedRates, FiveQi, Protected, Protection,
        SecurityPolicy, SessionType, SscMode, TrafficProtection,
    },
    traffic::{IpPacket, TunnelDatagram},
};
use rusty_core_node::NodeId;
use rusty_core_smf::{
    self as smf, AddressRange, Anchor, Command, DataNetwork, Event, Message, NotForwarded, Smf,
    Waypoint,
};
use rusty_core_types::{
    Dnn, GnbId, PduSessionId, Qfi, Supi, Teid,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_upf as upf;

/// The NSACF counts sessions.
#[path = "data_sessions/counting.rs"]
mod counting;

/// The PCF wants flows for some packets of a session.
#[path = "data_sessions/flows.rs"]
mod flows;

/// The PCF decides what a session may do, and changes that.
#[path = "data_sessions/policy.rs"]
mod policy;
/// Sessions through which nothing goes.
#[path = "data_sessions/quiet.rs"]
mod quiet;
/// The PCF wants to know how much a session used.
#[path = "data_sessions/usage.rs"]
mod usage;

/// gNBs have to protect the packets of a session on the radio.
#[path = "data_sessions/protection.rs"]
mod protection;

const AMF: NodeId = NodeId::new(6, 0);
const OTHER_AMF: NodeId = NodeId::new(6, 1);
const OPERATOR: NodeId = NodeId::new(9, 0);

const FIRST: Ipv4Addr = Ipv4Addr::new(10, 45, 0, 2);
const SECOND: Ipv4Addr = Ipv4Addr::new(10, 45, 0, 3);
const GNB: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
/// The tunnel of the first gNB.
const AT_GNB: Teid = Teid(77);
const NEW_GNB: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);

/// Of the first request of a phone and of the one to release its session.
const OPENING: Option<Transaction> = Transaction::new(1);
const CLOSING: Option<Transaction> = Transaction::new(2);

/// What the SMF wants if nobody says otherwise, and a gNB that does it.
const STRICT: SecurityPolicy = SecurityPolicy {
    wanted: TrafficProtection {
        integrity: Protection::Required,
        ciphering: Protection::Required,
    },
    rates: Some(CheckedRates {
        uplink: CheckedRate::Full,
        downlink: CheckedRate::Full,
    }),
};
const PROTECTED: Protected = Protected {
    integrity: true,
    ciphering: true,
};

const SECONDS: Duration = Duration::from_secs(1);

fn supi(number: u32) -> Supi {
    format!("imsi-99970{number:010}").parse().unwrap()
}

fn number() -> PduSessionId {
    PduSessionId::new(5).unwrap()
}

fn qos(five_qi: u8) -> DefaultQos {
    DefaultQos {
        priority: None,
        five_qi: FiveQi::new(five_qi).unwrap(),
        arp: Arp {
            priority: ArpPriority::new(8).unwrap(),
            may_preempt: false,
            preemptable: true,
        },
    }
}

fn ambr(megabits: u64) -> Ambr {
    let rate = |megabits| BitRate::new(megabits * 1_000_000).unwrap();
    Ambr {
        downlink: rate(megabits),
        uplink: rate(megabits / 2),
    }
}

/// The local policy of a network with room for two phones.
fn internet() -> DataNetwork {
    DataNetwork {
        protection: TrafficProtection::default(),
        anchors: vec![Anchor {
            upf: UPF,
            gnbs: None,
            weight: 1,
            addresses: AddressRange::new(FIRST, SECOND).unwrap(),
        }],
        choice: smf::UpfChoice::Nearest,
        default_qos: qos(9),
        ambr: ambr(100),
    }
}

/// Slice 1 has a network `internet`, and slice 2 one called `company`.
fn config() -> smf::Config {
    let networks = |name: &str| BTreeMap::from([(name.parse().unwrap(), internet())]);
    smf::Config {
        networks: BTreeMap::from([
            ("1".parse().unwrap(), networks("internet")),
            ("2".parse().unwrap(), networks("company")),
        ]),
        ..smf_config()
    }
}

/// A subscription that leaves everything to local policy.
fn subscription() -> SessionData {
    SessionData {
        types: Allowed {
            default: SessionType::Ipv4,
            other: vec![],
        },
        ssc_modes: Allowed {
            default: SscMode::Mode1,
            other: vec![],
        },
        default_qos: None,
        ambr: None,
    }
}

fn message(transaction: Option<Transaction>, body: impl Into<Body>) -> NasContainer {
    let message = sm::Message {
        session: Some(number()),
        transaction,
        body: body.into(),
    };
    NasContainer(message.encode().unwrap())
}

/// Reads what the SMF has for a phone.
fn read(nas: Option<&NasContainer>) -> (Option<Transaction>, Body) {
    read_about(Some(number()), nas.unwrap())
}

fn read_about(session: Option<PduSessionId>, nas: &NasContainer) -> (Option<Transaction>, Body) {
    let message = sm::Message::decode(&nas.0).unwrap();
    assert_eq!(message.session, session);
    (message.transaction, message.body)
}

fn wants(session_type: SessionType) -> NasContainer {
    let request = EstablishmentRequest {
        session_type: Some(session_type),
        ..EstablishmentRequest::default()
    };
    message(OPENING, request)
}

fn reject(cause: SmCause) -> (Option<Transaction>, Body) {
    (OPENING, EstablishmentReject::new(cause).into())
}

/// How a gNB answers that it set a session up.
fn set_up(address: TunnelAddress, flow: u8) -> FromGnb {
    let response = SetupResponseTransfer {
        protected: None,
        downlink: ngap::Tunnel {
            address,
            teid: AT_GNB,
        },
        flows: vec![Qfi::new(flow).unwrap()],
        failed_flows: vec![],
    };
    FromGnb::SetUp(response.encode().unwrap())
}

fn gnb_is_ready() -> FromGnb {
    set_up(TunnelAddress::V4(GNB), 1)
}

/// The test does not look into it, and neither does the SMF.
fn gnb_failed() -> FromGnb {
    FromGnb::NotSetUp(Transfer(vec![]))
}

fn gnb_released() -> FromGnb {
    FromGnb::Released(Transfer(vec![]))
}

/// The SMF and the UPF, and the last number of a request of the test.
struct Core {
    network: Network,
    last: u64,
    amf_started: RecoveryTime,
    /// Whether the phones go before others.
    have_priority: bool,
    /// What the AMF passed on last, which the phone and the gNB answer.
    passed_on: Option<RequestId>,
    /// Whether nobody answers what it says about the end of a session.
    confirms_nothing: bool,
}

impl Core {
    fn new() -> Self {
        Self::with(config())
    }

    /// Everything that led to the association is over.
    fn with(config: smf::Config) -> Self {
        let mut network = Network::new();
        network.restart_smf(config, Duration::ZERO);
        network.settle();
        Self {
            network,
            last: 0,
            amf_started: RecoveryTime::ZERO,
            have_priority: false,
            passed_on: None,
            confirms_nothing: false,
        }
    }

    /// Takes what the SMF sent to others than the UPF, after everything that is due now.
    fn sent(&mut self) -> Vec<(NodeId, Message)> {
        self.network.run(Duration::ZERO);
        let sent = std::mem::take(&mut self.network.outbox);
        for (_, message) in &sent {
            if let Message::Namf(namf::Message::N1N2MessageTransfer(transfer)) = message {
                self.passed_on = Some(transfer.id);
            }
        }
        if self.confirms_nothing {
            return sent;
        }
        let mut once = Vec::new();
        for (to, message) in sent {
            self.confirm(to, &message);
            // Copies only come because this confirms it later than anybody would.
            if !once.contains(&(to, message.clone())) {
                once.push((to, message));
            }
        }
        once
    }

    /// Answers a message that says that a session ended.
    fn confirm(&mut self, from: NodeId, message: &Message) {
        let network = &mut self.network;
        match message {
            Message::Nsmf(nsmf::Message::NotifySmContextStatus(request)) => {
                let answer = nsmf::Message::NotifySmContextStatusResponse(request.respond(Ok(())));
                network.arrive_at_smf(from, answer);
            }
            Message::Nudm(nudm::Message::DeregisterSmf(request)) => {
                let answer = nudm::Message::DeregisterSmfResponse(request.respond(Ok(())));
                network.arrive_at_smf(from, answer);
            }
            Message::Npcf(npcf::Message::DeleteSmPolicy(request)) => {
                let answer = npcf::Message::DeleteSmPolicyResponse(request.respond(Ok(())));
                network.arrive_at_smf(from, answer);
            }
            _ => {}
        }
    }

    /// Takes the only thing that it sent.
    fn sent_one(&mut self) -> (NodeId, Message) {
        let sent = self.sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        sent.into_iter().next().unwrap()
    }

    /// Takes what it reported about data sessions.
    fn reported(&mut self) -> Vec<Event> {
        let (mut events, _) = self.network.settle();
        events.retain(|event| {
            matches!(
                event,
                Event::DataSessionOpened { .. }
                    | Event::DataSessionWaits { .. }
                    | Event::DataSessionRefused { .. }
                    | Event::DataSessionNotCounted { .. }
                    | Event::DataSessionReleased { .. }
                    | Event::NothingToRelease { .. }
                    | Event::DataSessionChanged { .. }
                    | Event::DataSessionNotChanged { .. }
                    | Event::GuaranteeChanged { .. }
                    | Event::UpfChosen { .. }
                    | Event::NoUpf { .. }
                    | Event::CannotProtect { .. }
                    | Event::LessProtected { .. }
                    | Event::WrongProtection { .. }
                    | Event::DataSessionQuiet { .. }
            )
        });
        events
    }

    fn next(&mut self) -> RequestId {
        self.last += 1;
        RequestId(self.last)
    }

    /// The AMF passes on the wish for a session.
    fn create_from(&mut self, amf: NodeId, phone: u32, slice: &str, dnn: &str, nas: NasContainer) {
        let operation = CreateSmContext {
            supi: supi(phone),
            guami: "999-70-010041".parse().unwrap(),
            session: number(),
            slice: slice.parse().unwrap(),
            dnn: dnn.parse().unwrap(),
            nas,
            gnb: Some("000001/24".parse().unwrap()),
            has_priority: self.have_priority,
            recovery_time: self.amf_started,
        };
        let id = self.next();
        let request = nsmf::Message::CreateSmContext(Request { id, operation });
        self.network.arrive_at_smf(amf, request);
    }

    fn create(&mut self, phone: u32) {
        self.create_from(AMF, phone, "1", "internet", wants(SessionType::Ipv4));
    }

    /// The UDM answers the question of the SMF.
    fn answer_question(&mut self, result: Result<SessionData, nudm::Error>) {
        let (to, sent) = self.sent_one();
        let Message::Nudm(nudm::Message::GetSessionData(request)) = sent else {
            panic!("{sent:?}");
        };
        assert_eq!(to, UDM);
        let answer = nudm::Message::GetSessionDataResponse(request.respond(result));
        self.network.arrive_at_smf(UDM, answer);
    }

    /// The answer to a creation.
    fn created(&mut self) -> Result<SmContextRef, CreateError> {
        let (to, sent) = self.sent_one();
        let Message::Nsmf(nsmf::Message::CreateSmContextResponse(response)) = sent else {
            panic!("{sent:?}");
        };
        assert_eq!((to, response.id), (AMF, RequestId(self.last)));
        response.result.map(|created| created.context)
    }

    /// The SMF refuses, and keeps nothing.
    fn assert_refused(&mut self, error: nsmf::Error, cause: SmCause) {
        let refusal = self.created().unwrap_err();
        assert_eq!(refusal.error, error);
        assert_eq!(read(refusal.nas.as_ref()), reject(cause));
        let refused = Event::DataSessionRefused {
            supi: supi(1),
            session: number(),
            cause,
        };
        assert_eq!(self.reported(), [refused]);
        self.assert_nothing_is_left();
    }

    /// Refuses the session, and the phone has to wait before it asks again.
    fn assert_told_to_wait(&mut self) {
        let refusal = self.created().unwrap_err();
        assert_eq!(refusal.error, nsmf::Error::DnnCongestion);
        let (_, body) = read(refusal.nas.as_ref());
        assert!(matches!(
            body,
            Body::EstablishmentReject(reject) if reject.back_off.is_some()
        ));
    }

    /// Asks for a session until the SMF has something for the phone and the gNB.
    fn offered(&mut self, phone: u32) -> (SmContextRef, Request<N1N2MessageTransfer>) {
        self.create(phone);
        self.answer_question(Ok(subscription()));
        let mut sent = self.sent().into_iter();
        let (Some(created), Some((AMF, transfer)), None) = (sent.next(), sent.next(), sent.next())
        else {
            panic!("not a creation and a transfer");
        };
        let Message::Nsmf(nsmf::Message::CreateSmContextResponse(response)) = created.1 else {
            panic!("{created:?}");
        };
        (response.result.unwrap().context, transfer_in(transfer))
    }

    /// Takes a transfer that the SMF sent.
    fn transfer(&mut self) -> Request<N1N2MessageTransfer> {
        let (to, sent) = self.sent_one();
        assert_eq!(to, AMF);
        transfer_in(sent)
    }

    fn answer_transfer(
        &mut self,
        request: &Request<N1N2MessageTransfer>,
        result: Result<Transferred, namf::Error>,
    ) {
        let answer = namf::Message::N1N2MessageTransferResponse(request.respond(result));
        self.network.arrive_at_smf(AMF, answer);
    }

    fn update_from(
        &mut self,
        amf: NodeId,
        context: SmContextRef,
        nas: Option<NasContainer>,
        gnb: Option<FromGnb>,
    ) {
        let operation = UpdateSmContext {
            context,
            nas,
            gnb,
            user_plane: None,
            handover: None,
            location: None,
            release: None,
            after: None,
        };
        self.send_update(amf, operation);
    }

    /// The connection of the phone ended, so no gNB has the session any more.
    fn suspend(&mut self, context: SmContextRef) {
        self.change_user_plane(context, UserPlaneState::Deactivated);
    }

    /// The phone is back, and wants to use the session.
    fn activate(&mut self, context: SmContextRef) {
        self.change_user_plane(context, UserPlaneState::Activating);
    }

    /// The phone may not use the slice of the session any more.
    fn lose_slice(&mut self, context: SmContextRef) {
        let operation = UpdateSmContext {
            context,
            nas: None,
            gnb: None,
            user_plane: None,
            handover: None,
            location: None,
            release: Some(ReleaseCause::SliceNotAvailable),
            after: None,
        };
        self.send_update(AMF, operation);
    }

    fn change_user_plane(&mut self, context: SmContextRef, to: UserPlaneState) {
        let operation = UpdateSmContext {
            context,
            nas: None,
            gnb: None,
            user_plane: Some(to),
            handover: None,
            location: None,
            release: None,
            after: None,
        };
        self.send_update(AMF, operation);
    }

    /// A handover got this far.
    fn hand_over(
        &mut self,
        context: SmContextRef,
        to: HandoverState,
        gnb: Option<FromGnb>,
    ) -> Result<Updated, UpdateError> {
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
        self.send_update(AMF, operation);
        self.updated().0
    }

    /// The answers to all updates since the last look, in order. Nothing else was sent.
    fn all_updated(&mut self) -> Vec<Result<Updated, UpdateError>> {
        let result = |(_, message)| match message {
            Message::Nsmf(nsmf::Message::UpdateSmContextResponse(response)) => response.result,
            other => panic!("unexpected {other:?}"),
        };
        self.sent().into_iter().map(result).collect()
    }

    fn send_update(&mut self, amf: NodeId, operation: UpdateSmContext) {
        let id = self.next();
        let says_something = operation.nas.is_some() || operation.gnb.is_some();
        let operation = UpdateSmContext {
            after: self.passed_on.filter(|_| says_something),
            ..operation
        };
        let request = nsmf::Message::UpdateSmContext(Request { id, operation });
        self.network.arrive_at_smf(amf, request);
    }

    /// The gNB says something, and the SMF answers at once and sends something else after
    /// that.
    fn gnb_says(
        &mut self,
        context: SmContextRef,
        what: FromGnb,
    ) -> (Result<Updated, UpdateError>, Vec<Message>) {
        self.update_from(AMF, context, None, Some(what));
        self.updated()
    }

    /// The same for the phone.
    fn phone_says(
        &mut self,
        context: SmContextRef,
        transaction: Option<Transaction>,
        what: impl Into<Body>,
    ) -> (Result<Updated, UpdateError>, Vec<Message>) {
        self.update_from(AMF, context, Some(message(transaction, what)), None);
        self.updated()
    }

    /// The answer to the last update, and what else the SMF sent.
    fn updated(&mut self) -> (Result<Updated, UpdateError>, Vec<Message>) {
        let last = RequestId(self.last);
        let mut answers = Vec::new();
        let mut others = Vec::new();
        for (_, message) in self.sent() {
            match message {
                Message::Nsmf(nsmf::Message::UpdateSmContextResponse(response)) => {
                    assert_eq!(response.id, last);
                    answers.push(response.result);
                }
                other => others.push(other),
            }
        }
        assert_eq!(answers.len(), 1, "{answers:?}, {others:?}");
        (answers.remove(0), others)
    }

    /// A session that works, and that the UDM knows.
    fn opened(&mut self, phone: u32) -> SmContextRef {
        let (context, transfer) = self.offered(phone);
        self.answer_transfer(&transfer, Ok(Transferred::Initiated));
        let (answer, sent) = self.gnb_says(context, gnb_is_ready());
        assert_eq!(answer, Ok(Updated::default()));
        self.registered(&sent);
        assert!(matches!(
            self.reported()[..],
            [Event::DataSessionOpened { .. }]
        ));
        context
    }

    /// The UDM learns that the SMF serves a session.
    fn registered(&mut self, sent: &[Message]) {
        let [Message::Nudm(nudm::Message::RegisterSmf(request))] = sent else {
            panic!("{sent:?}");
        };
        let answer = nudm::Message::RegisterSmfResponse(request.respond(Ok(())));
        self.network.arrive_at_smf(UDM, answer);
    }

    /// Nothing is left in the UPF, no timer does anything any more, and two phones can have
    /// the two addresses at the same time.
    fn assert_nothing_is_left(&mut self) {
        assert_eq!(self.sent(), []);
        self.network.run(SECONDS * 300);
        assert_eq!(self.sent(), []);
        assert_eq!(self.network.sessions_of_upf(), []);
        assert_eq!(self.network.sessions_of_smf(), []);
        let contexts = [8, 9].map(|phone| self.offered(phone).0);
        for context in contexts {
            self.release(context);
            assert_eq!(self.sent().len(), 1);
        }
        self.network.settle();
    }

    /// The operator ends the session of the first phone.
    fn command(&mut self, cause: SmCause) {
        let command = Command::ReleaseSession {
            supi: supi(1),
            session: number(),
            cause,
        };
        self.network.arrive_at_smf(OPERATOR, command);
    }

    /// The AMF ends a session.
    fn release(&mut self, context: SmContextRef) {
        let operation = ReleaseSmContext { context };
        let id = self.next();
        let request = nsmf::Message::ReleaseSmContext(Request { id, operation });
        self.network.arrive_at_smf(AMF, request);
    }

    /// The UPF loses the only session, and the SMF does something about that as soon as it
    /// finds out.
    fn restart_upf(&mut self) -> Request<N1N2MessageTransfer> {
        self.network.restart_upf(SECONDS * 5);
        while self.network.outbox.is_empty() {
            self.network.run(SECONDS);
        }
        self.network.run(SECONDS * 6);
        self.transfer()
    }

    /// From now on, no request of this kind reaches the UPF. The test can answer with
    /// [`Self::upf_refuses`].
    fn catch(&mut self, kind: u8) -> Rc<RefCell<Vec<u8>>> {
        let caught = Rc::new(RefCell::default());
        let copy = Rc::clone(&caught);
        self.network.fate = Box::new(move |from, octets| {
            if octets[1] == kind {
                *copy.borrow_mut() = octets.to_vec();
                return Vec::new();
            }
            deliver(from, octets)
        });
        caught
    }

    /// The first phone asks for a session, and the UPF says that it restarted.
    fn waits_for_upf(&mut self) -> SmContextRef {
        let caught = self.catch(common::ESTABLISHMENT);
        self.create(1);
        self.answer_question(Ok(subscription()));
        let context = self.created().unwrap();
        self.upf_refuses(&caught, pfcp::Cause::NoEstablishedPfcpAssociation);
        assert_eq!(self.sent(), []);
        // With several UPFs, it says before which one it chose.
        assert_eq!(self.reported().last(), Some(&waits()));
        context
    }

    /// The UPF refuses the request that was caught. The real one accepts all that the SMF
    /// asks for.
    fn upf_refuses(&mut self, caught: &RefCell<Vec<u8>>, cause: pfcp::Cause) {
        self.network.run(Duration::ZERO);
        let request = pfcp::Message::decode(&caught.borrow()).unwrap().message;
        let (session, body) = match request.body {
            pfcp::Body::SessionEstablishmentRequest(request) => {
                let response = pfcp::SessionEstablishmentResponse {
                    node: pfcp::NodeId::Name("upf.example".into()),
                    cause,
                    offending_element: None,
                    up_seid: None,
                    created_pdrs: vec![],
                    failed_rule: None,
                    overload: None,
                };
                (request.cp_seid.seid, response.into())
            }
            pfcp::Body::SessionModificationRequest(_) => {
                let response = pfcp::SessionModificationResponse {
                    cause,
                    offending_element: None,
                    created_pdrs: vec![],
                    usage: vec![],
                    failed_rule: None,
                    more_reports: None,
                    overload: None,
                };
                (self.network.sessions_of_smf()[0], response.into())
            }
            pfcp::Body::SessionDeletionRequest(_) => {
                let response = pfcp::SessionDeletionResponse {
                    cause,
                    offending_element: None,
                    usage: vec![],
                    more_reports: None,
                    overload: None,
                    flags: pfcp::DeletionResponseFlags::default(),
                };
                (self.network.sessions_of_smf()[0], response.into())
            }
            other => panic!("{other:?}"),
        };
        let header = pfcp::Header {
            sequence: request.header.sequence,
            session: Some(session),
            priority: None,
        };
        let response = pfcp::Message { header, body };
        let response = Datagram(response.encode().unwrap());
        self.network.fate = Box::new(deliver);
        self.network.arrive_at_smf(UPF, response);
    }

    fn rules(&self) -> &rusty_core_upf::Rules {
        let (_, session) = self.network.upf.sessions().next().unwrap();
        session.rules()
    }
}

fn transfer_in(message: Message) -> Request<N1N2MessageTransfer> {
    let Message::Namf(namf::Message::N1N2MessageTransfer(request)) = message else {
        panic!("{message:?}");
    };
    request
}

/// Whether these messages, and no others, tell the AMF that a session is gone, and the
/// UDM too if it knew it.
#[track_caller]
fn assert_ended(sent: &[Message], context: SmContextRef, was_registered: bool) {
    let mut sent = sent.iter();
    if was_registered {
        let message = sent.next().unwrap();
        let Message::Nudm(nudm::Message::DeregisterSmf(request)) = message else {
            panic!("{message:?}");
        };
        let nudm::DeregisterSmf {
            supi: of, session, ..
        } = request.operation;
        assert_eq!((of, session), (supi(1), number()));
    }
    let message = sent.next().unwrap();
    let Message::Nsmf(nsmf::Message::NotifySmContextStatus(request)) = message else {
        panic!("{message:?}");
    };
    let gone = NotifySmContextStatus {
        supi: supi(1),
        session: number(),
        context,
    };
    assert_eq!(request.operation, gone);
    assert_eq!(sent.next(), None);
}

fn release_command(gnb: Option<&ToGnb>) -> Cause {
    let Some(ToGnb::Release(transfer)) = gnb else {
        panic!("{gnb:?}");
    };
    ReleaseCommandTransfer::decode(&transfer.0).unwrap().cause
}

fn released(phone: u32) -> Event {
    Event::DataSessionReleased {
        supi: supi(phone),
        session: number(),
    }
}

/// TS 23.502 §4.3.2.2.1, and what each function gets to know.
#[test]
fn a_phone_gets_an_ipv4_session_after_local_policy() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);

    let operation = &transfer.operation;
    assert_eq!((operation.supi, operation.session), (supi(1), number()));
    assert!(!operation.skip_if_idle);
    let (transaction, body) = read(operation.nas.as_ref());
    assert_eq!(transaction, OPENING);
    let Body::EstablishmentAccept(accept) = body else {
        panic!("{body:?}");
    };
    let one = Qfi::new(1).unwrap();
    let EstablishmentAccept {
        session_type,
        ssc_mode,
        qos_rules,
        ambr: limit,
        cause,
        address,
        slice,
        flows,
        dnn,
    } = accept;
    assert_eq!(session_type, SessionType::Ipv4);
    assert_eq!(ssc_mode, SscMode::Mode1);
    let rule = QosRule {
        id: 1,
        default: true,
        filters: vec![PacketFilter {
            id: 0,
            direction: Direction::Both,
            matches: Matches::All,
        }],
        // The highest, as TS 24.501 §6.2.5.1.1.2 demands.
        precedence: 255,
        flow: one,
    };
    assert_eq!(qos_rules, [rule]);
    assert_eq!((limit, cause), (ambr(100), None));
    assert_eq!(address, Some(PduAddress::V4(FIRST)));
    assert_eq!(slice, Some("1".parse().unwrap()));
    assert_eq!(dnn, Some("internet".parse().unwrap()));
    assert_eq!(flows.len(), 1);
    assert_eq!((flows[0].flow, flows[0].five_qi), (one, qos(9).five_qi));

    let Some(ToGnb::SetUp(setup)) = &operation.gnb else {
        panic!("{:?}", operation.gnb);
    };
    let setup = SetupRequestTransfer::decode(&setup.0).unwrap();
    assert_eq!(setup.ambr, Some(ambr(100)));
    assert_eq!(setup.session_type, SessionType::Ipv4);
    assert_eq!(setup.flows.len(), 1);
    let flow = &setup.flows[0];
    assert_eq!(
        (flow.id, flow.five_qi, flow.arp),
        (one, qos(9).five_qi, qos(9).arp)
    );
    let uplink = core.network.upf.session_of_tunnel(setup.uplink.teid);
    assert!(uplink.is_some(), "the gNB sends to a tunnel of the UPF");

    // Packets for the phone wait for the tunnel of the gNB.
    let rules = core.rules();
    assert_eq!(rules.fars[&FarId(1)].action, ApplyAction::FORW);
    assert_eq!(rules.fars[&FarId(2)].action, ApplyAction::BUFF);
    let network = NetworkInstance(b"internet".to_vec());
    assert_eq!(rules.pdrs[&PdrId(2)].detection.network, Some(network));
    assert_eq!(rules.pdrs[&PdrId(1)].detection.flows, [one]);
    let limits = &rules.qers[&QerId(1)];
    let kilobits = BitRates {
        uplink: 50_000,
        downlink: 100_000,
    };
    assert_eq!((limits.maximum, limits.qfi), (Some(kilobits), Some(one)));

    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    assert_eq!(core.reported(), []);
    let (answer, sent) = core.gnb_says(context, gnb_is_ready());
    assert_eq!(answer, Ok(Updated::default()));
    let [Message::Nudm(nudm::Message::RegisterSmf(register))] = &sent[..] else {
        panic!("{sent:?}");
    };
    let registration = nudm::RegisterSmf {
        supi: supi(1),
        session: number(),
        slice: "1".parse().unwrap(),
        dnn: "internet".parse().unwrap(),
        plmn: "999-70".parse().unwrap(),
        recovery_time: RecoveryTime::ZERO,
    };
    assert_eq!(register.operation, registration);
    let far = &core.rules().fars[&FarId(2)];
    let gnb = pfcp::Tunnel {
        teid: Teid(77),
        addresses: Addresses::V4(GNB),
    };
    assert_eq!(far.action, ApplyAction::FORW);
    let forwarding = far.forwarding.as_ref().unwrap();
    assert_eq!(forwarding.outer_header, Some(OuterHeaderCreation(gnb)));
    let opened = Event::DataSessionOpened {
        supi: supi(1),
        session: number(),
        address: FIRST,
        flows: vec![],
    };
    assert_eq!(core.reported(), [opened]);
}

#[test]
fn a_session_stays_although_the_udm_does_not_answer() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    let (_, first) = core.gnb_says(context, gnb_is_ready());
    core.confirms_nothing = true;
    core.network.run(SECONDS * 300);
    let copies = core.sent();
    assert_eq!(copies.len(), 7);
    let is_same = |(to, copy): &(NodeId, Message)| (*to, copy) == (UDM, &first[0]);
    assert!(copies.iter().all(is_same), "{copies:?}");
    core.network.run(SECONDS * 600);
    assert_eq!(core.sent(), []);
    assert_eq!(core.network.sessions_of_upf().len(), 1);
}

/// A copy would bring a session back at the UDM that has ended there.
#[test]
fn a_session_that_ended_is_not_registered_again() {
    for by_network in [false, true] {
        let mut core = Core::new();
        let (context, transfer) = core.offered(1);
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        core.gnb_says(context, gnb_is_ready()).0.unwrap();
        if by_network {
            // The SMF asks the AMF something meanwhile.
            core.command(SmCause::RegularDeactivation);
            core.sent();
            core.gnb_says(context, gnb_released()).0.unwrap();
            let complete = message(None, sm::ReleaseComplete { cause: None });
            core.update_from(AMF, context, Some(complete), None);
        } else {
            core.release(context);
        }
        let sent = core.sent();
        let is_end = |(_, message): &(NodeId, Message)| {
            matches!(message, Message::Nudm(nudm::Message::DeregisterSmf(_)))
        };
        assert!(sent.iter().any(is_end), "{sent:?}");
        core.network.run(SECONDS * 300);
        assert_eq!(core.sent(), []);
    }
}

#[test]
fn a_subscription_goes_before_local_policy() {
    let mut core = Core::new();
    core.create_from(AMF, 1, "1", "Internet", wants(SessionType::Ipv4v6));
    core.answer_question(Ok(SessionData {
        types: Allowed {
            default: SessionType::Ipv4v6,
            other: vec![],
        },
        default_qos: Some(qos(7)),
        ambr: Some(ambr(20)),
        ..subscription()
    }));
    let transfer = transfer_in(core.sent().pop().unwrap().1);
    let (_, body) = read(transfer.operation.nas.as_ref());
    let Body::EstablishmentAccept(accept) = body else {
        panic!("{body:?}");
    };
    assert_eq!(accept.session_type, SessionType::Ipv4);
    assert_eq!(accept.cause, Some(SmCause::OnlyIpv4Allowed));
    assert_eq!(accept.ambr, ambr(20));
    assert_eq!(accept.flows[0].five_qi, qos(7).five_qi);
}

/// TS 24.501 §6.4.1.4.1.
#[test]
fn an_unknown_network_is_refused() {
    let unknown = SmCause::MissingOrUnknownDnn;
    let elsewhere = SmCause::MissingOrUnknownDnnInSlice;
    for (slice, dnn, cause) in [
        ("1", "nowhere", unknown),
        ("3", "nowhere", unknown),
        ("1", "company", elsewhere),
        ("3", "company", elsewhere),
    ] {
        let mut core = Core::new();
        core.create_from(AMF, 1, slice, dnn, wants(SessionType::Ipv4));
        core.assert_refused(nsmf::Error::DnnNotSupported, cause);
    }
}

/// TS 24.501 §6.4.1.4.1. The table of all combinations is tested where they are compared.
#[test]
fn an_unsupported_type_or_mode_is_refused() {
    use nsmf::Error::{PduTypeDenied, SscDenied};
    for (wish, cause) in [
        (SessionType::Ipv6, SmCause::OnlyIpv4Allowed),
        (SessionType::Ethernet, SmCause::UnknownPduSessionType),
        (SessionType::Unstructured, SmCause::UnknownPduSessionType),
    ] {
        let mut core = Core::new();
        core.create_from(AMF, 1, "1", "internet", wants(wish));
        core.answer_question(Ok(subscription()));
        core.assert_refused(PduTypeDenied, cause);
    }

    let mut core = Core::new();
    let request = EstablishmentRequest {
        ssc_mode: Some(SscMode::Mode3),
        ..EstablishmentRequest::default()
    };
    core.create_from(AMF, 1, "1", "internet", message(OPENING, request));
    core.answer_question(Ok(subscription()));
    let refusal = core.created().unwrap_err();
    assert_eq!(refusal.error, SscDenied);
    let expected = EstablishmentReject {
        cause: SmCause::NotSupportedSscMode,
        back_off: None,
        allowed_ssc_modes: Some(SscModes {
            mode_1: true,
            ..SscModes::default()
        }),
    };
    assert_eq!(read(refusal.nas.as_ref()), (OPENING, expected.into()));
    core.assert_nothing_is_left();
}

/// TS 29.524 §5.3.3.2.
#[test]
fn a_phone_that_may_not_have_a_session_is_refused() {
    use SmCause::{
        NetworkFailure, RequestedServiceOptionNotSubscribed as NotSubscribed,
        UserAuthenticationOrAuthorizationFailed as NotAuthorized,
    };
    use nsmf::Error::{DnnDenied, SubscriptionDenied, SystemFailure};
    for (answer, error, cause) in [
        (nudm::Error::UserNotFound, SubscriptionDenied, NotAuthorized),
        (nudm::Error::DataNotFound, DnnDenied, NotSubscribed),
        (nudm::Error::SystemFailure, SystemFailure, NetworkFailure),
    ] {
        let mut core = Core::new();
        core.create(1);
        core.answer_question(Err(answer));
        core.assert_refused(error, cause);
    }
    // A 5QI for flows with a guaranteed rate, and a rate that a phone cannot be told.
    let odd = BitRate::new(1_500).unwrap();
    let odd = Ambr {
        downlink: odd,
        uplink: odd,
    };
    for wrong in [
        SessionData {
            default_qos: Some(qos(1)),
            ..subscription()
        },
        SessionData {
            ambr: Some(odd),
            ..subscription()
        },
    ] {
        let mut core = Core::new();
        core.create(1);
        core.answer_question(Ok(wrong));
        core.assert_refused(SystemFailure, NetworkFailure);
    }
}

/// TS 23.501 §5.19.7.3.
#[test]
fn an_smf_with_too_much_to_do_refuses_new_sessions() {
    let mut core = Core::with(smf::Config {
        back_off: Some(Duration::from_mins(10)),
        ..config()
    });
    let open = core.opened(1);
    core.sent();
    core.reported();
    core.network
        .arrive_at_smf(OPERATOR, Message::Overloaded(true));
    let mut times = BTreeSet::new();
    for phone in 2..40 {
        core.create(phone);
        let refusal = core.created().unwrap_err();
        assert_eq!(refusal.error, nsmf::Error::DnnCongestion);
        let (transaction, body) = read(refusal.nas.as_ref());
        let Body::EstablishmentReject(reject) = body else {
            panic!("{body:?}");
        };
        assert_eq!(transaction, OPENING);
        assert_eq!(reject.cause, SmCause::InsufficientResources);
        let Some(nas::Timer::Seconds(seconds)) = reject.back_off else {
            panic!("{reject:?}");
        };
        assert!((300..=600).contains(&seconds), "{seconds}");
        times.insert(seconds);
        let refused = Event::DataSessionRefused {
            supi: supi(phone),
            session: number(),
            cause: reject.cause,
        };
        assert_eq!(core.reported(), [refused]);
    }
    assert!(times.len() > 5, "they come back together: {times:?}");

    // What is there can end, and a network that does not exist is still the reason that counts.
    core.create_from(AMF, 50, "1", "company", wants(SessionType::Ipv4));
    let refusal = core.created().unwrap_err();
    assert_eq!(refusal.error, nsmf::Error::DnnNotSupported);
    core.reported();
    core.release(open);
    core.sent();
    core.reported();
    core.reported();

    core.network
        .arrive_at_smf(OPERATOR, Message::Overloaded(false));
    core.opened(2);

    // Nobody has to do that.
    let mut core = Core::with(config());
    core.network
        .arrive_at_smf(OPERATOR, Message::Overloaded(true));
    core.opened(1);
}

/// TS 29.500 §6.4.3.5.2, as for the UDM.
#[test]
fn a_pcf_with_too_much_to_do_gets_fewer_questions() {
    let mut core = Core::with(smf::Config {
        back_off: Some(Duration::from_mins(10)),
        pcf: Some(policy::PCF),
        ..config()
    });
    let answer = npcf::Message::DeleteSmPolicyResponse(Response::to(RequestId(0), Ok(())));
    let overload = OverloadControl {
        timestamp: core.network.now,
        reduction: 100,
        validity: VALIDITY,
    };
    core.network
        .arrive_at_smf(policy::PCF, answer.telling(Some(overload)));
    core.sent();
    core.create(1);
    core.assert_told_to_wait();
}

/// TS 29.500 §6.4.3.5.2. What it asked for goes on, but nothing new.
#[test]
fn a_udm_with_too_much_to_do_gets_fewer_questions() {
    let mut core = Core::with(smf::Config {
        back_off: Some(Duration::from_mins(10)),
        ..config()
    });
    let tells = |core: &mut Core, reduction| {
        let answer = nudm::Message::DeregisterSmfResponse(Response::to(RequestId(0), Ok(())));
        let overload = OverloadControl {
            timestamp: core.network.now,
            reduction,
            validity: VALIDITY,
        };
        core.network
            .arrive_at_smf(UDM, answer.telling(Some(overload)));
    };
    core.opened(1);
    tells(&mut core, 100);
    core.sent();
    core.create(2);
    core.assert_told_to_wait();
    core.network.run(SECONDS);
    tells(&mut core, 0);
    core.reported();
    core.opened(2);
}

/// TS 29.244 §6.2.4. The UPF says it in its answers.
#[test]
fn a_upf_with_too_much_to_do_gets_fewer_sessions() {
    let mut core = Core::with(smf::Config {
        back_off: Some(Duration::from_mins(10)),
        ..config()
    });
    let now = core.network.now;
    let overload = core.network.upf.overload();
    *overload = OwnOverload::new(Some(Duration::from_millis(10)));
    overload.set(true, now);
    core.network.run(SECONDS);
    core.opened(1);
    core.sent();
    core.create(2);
    core.answer_question(Ok(subscription()));
    core.assert_told_to_wait();

    // Without another answer, it holds only for a while.
    core.network.run(VALIDITY);
    core.sent();
    core.reported();
    core.opened(3);
}

/// Whoever it is that has too much to do (TS 23.501 §5.19.7.1, TS 29.244 §6.2.4.5.1).
#[test]
fn sessions_with_priority_are_not_held_back() {
    for has_priority in [true, false] {
        for upf_is_busy in [true, false] {
            let mut core = Core::with(smf::Config {
                back_off: Some(Duration::from_mins(10)),
                ..config()
            });
            core.have_priority = has_priority;
            if upf_is_busy {
                let now = core.network.now;
                let overload = core.network.upf.overload();
                *overload = OwnOverload::new(Some(Duration::from_millis(10)));
                overload.set(true, now);
                core.network.run(SECONDS);
                // The SMF hears of it with the answer about this one.
                core.opened(1);
                core.sent();
            } else {
                core.network
                    .arrive_at_smf(OPERATOR, Message::Overloaded(true));
            }
            if has_priority {
                core.opened(2);
                continue;
            }
            core.create(2);
            if upf_is_busy {
                core.answer_question(Ok(subscription()));
            }
            core.assert_told_to_wait();
        }
    }
}

/// It also says so when a packet waits for a phone.
#[test]
fn a_upf_can_say_first_that_it_has_too_much_to_do() {
    let mut core = Core::with(smf::Config {
        back_off: Some(Duration::from_mins(10)),
        ..config()
    });
    let context = core.opened(1);
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    let now = core.network.now;
    let overload = core.network.upf.overload();
    *overload = OwnOverload::new(Some(Duration::from_millis(10)));
    overload.set(true, now);
    core.network.run(SECONDS);
    data_arrives(&mut core);
    core.sent();
    core.reported();
    core.create(2);
    core.answer_question(Ok(subscription()));
    core.assert_told_to_wait();
}

#[test]
fn a_udm_that_does_not_answer_does_not_keep_the_phone_waiting() {
    let mut core = Core::new();
    core.create(1);
    let (_, question) = core.sent_one();
    core.network.run(SECONDS * 9);
    assert_eq!(core.sent(), []);
    core.network.run(SECONDS);
    core.assert_refused(nsmf::Error::PeerNotResponding, SmCause::NetworkFailure);

    // Its answer comes too late.
    let Message::Nudm(nudm::Message::GetSessionData(question)) = question else {
        panic!("{question:?}");
    };
    let answer = nudm::Message::GetSessionDataResponse(question.respond(Ok(subscription())));
    core.network.arrive_at_smf(UDM, answer);
    core.assert_nothing_is_left();
}

#[test]
fn only_the_udm_can_say_what_a_phone_may_have() {
    let mut core = Core::new();
    core.create(1);
    let (_, sent) = core.sent_one();
    let Message::Nudm(nudm::Message::GetSessionData(question)) = sent else {
        panic!("{sent:?}");
    };
    let answer = nudm::Message::GetSessionDataResponse(question.respond(Ok(subscription())));
    core.network.arrive_at_smf(OTHER_AMF, answer.clone());
    assert_eq!(core.sent(), []);
    core.network.arrive_at_smf(UDM, answer);
    assert_eq!(core.sent().len(), 2);
}

#[test]
fn addresses_run_out_and_come_back() {
    let mut core = Core::new();
    let first = core.opened(1);
    let second = core.opened(2);
    core.create(3);
    core.answer_question(Ok(subscription()));
    let refusal = core.created().unwrap_err();
    assert_eq!(refusal.error, nsmf::Error::InsufficientResources);
    let cause = SmCause::InsufficientSliceAndDnnResources;
    assert_eq!(read(refusal.nas.as_ref()), reject(cause));

    core.release(first);
    core.sent();
    let (_, transfer) = core.offered(3);
    let (_, body) = read(transfer.operation.nas.as_ref());
    let Body::EstablishmentAccept(accept) = body else {
        panic!("{body:?}");
    };
    assert_eq!(accept.address, Some(PduAddress::V4(FIRST)));
    core.release(second);
    core.sent();
    assert_eq!(core.network.sessions_of_upf().len(), 1);
}

/// The UPF still sends packets with the address until it has deleted the session.
#[test]
fn an_address_stays_reserved_until_the_upf_lets_it_go() {
    let mut core = Core::new();
    let first = core.opened(1);
    core.opened(2);
    core.network.fate = Box::new(|from, octets| {
        let is_answer = from == UPF && octets[1] == common::DELETION + 1;
        vec![SECONDS * u32::from(is_answer)]
    });
    core.release(first);
    core.sent();
    for is_free in [false, true] {
        core.create(3);
        core.answer_question(Ok(subscription()));
        let sent = core.sent();
        let Message::Nsmf(nsmf::Message::CreateSmContextResponse(response)) = &sent[0].1 else {
            panic!("{sent:?}");
        };
        assert_eq!(response.result.is_ok(), is_free);
        core.network.run(SECONDS);
    }
}

#[test]
fn the_upf_is_asked_to_delete_a_session_until_it_does() {
    use pfcp::Cause::{PfcpEntityInCongestion, SystemFailure};
    let mut core = Core::new();
    let first = core.opened(1);
    let second = core.opened(2);
    let mut caught = core.catch(common::DELETION);
    core.release(first);
    core.sent();
    for cause in [PfcpEntityInCongestion, SystemFailure] {
        core.upf_refuses(&caught, cause);
        // Both addresses are still in use, and nothing is sent right away.
        core.create(3);
        core.answer_question(Ok(subscription()));
        assert_eq!(
            core.created().unwrap_err().error,
            nsmf::Error::InsufficientResources
        );
        caught = core.catch(common::DELETION);
        core.network.run(SECONDS * 29);
        assert!(caught.borrow().is_empty());
        core.network.run(SECONDS);
        assert!(!caught.borrow().is_empty());
    }
    // Now it gets the request.
    core.network.fate = Box::new(deliver);
    core.network.run(SECONDS * 5);
    core.offered(3);
    // The session of the other phone went on all the time.
    assert_eq!(core.network.sessions_of_upf().len(), 2);
    core.release(second);
    core.sent();
    assert_eq!(core.network.sessions_of_upf().len(), 1);
}

/// The phone uses a gNB that no UPF reaches (TS 24.501 §6.4.1.4.1).
#[test]
fn a_session_without_a_upf_near_the_phone_is_refused() {
    let mut config = config();
    for network in config.networks.values_mut().flat_map(BTreeMap::values_mut) {
        network.anchors[0].gnbs = Some(["000002/24".parse().unwrap()].into());
    }
    let mut core = Core::with(config);
    core.create(1);
    core.answer_question(Ok(subscription()));
    let refusal = core.created().unwrap_err();
    assert_eq!(refusal.error, nsmf::Error::PeerNotResponding);
    let cause = SmCause::InsufficientResources;
    assert_eq!(read(refusal.nas.as_ref()), reject(cause));
    let refused = Event::DataSessionRefused {
        supi: supi(1),
        session: number(),
        cause,
    };
    assert_eq!(core.reported(), [refused]);
    assert_eq!(core.network.sessions_of_upf().len(), 0);
}

/// With more than one UPF, the SMF says which one it takes and why, or why none.
#[test]
fn the_smf_says_why_it_chose_a_upf() {
    let other = NodeId::new(UPF.group(), UPF.index() + 1);
    for (gnbs, chosen) in [
        (None, Ok(smf::UpfReason::OnlyOneInReach)),
        (Some("000002/24"), Err(smf::NoUpf::OutOfReach)),
    ] {
        let mut config = config();
        config.upfs.insert(other);
        for network in config.networks.values_mut().flat_map(BTreeMap::values_mut) {
            network.anchors[0].gnbs = gnbs.map(|gnb| [gnb.parse().unwrap()].into());
        }
        let mut core = Core::with(config);
        core.create(1);
        core.answer_question(Ok(subscription()));
        let (supi, session) = (supi(1), number());
        let expected = match chosen {
            Ok(reason) => Event::UpfChosen {
                supi,
                session,
                upf: UPF,
                through: vec![],
                reason,
            },
            Err(reason) => Event::NoUpf {
                supi,
                session,
                reason,
            },
        };
        assert_eq!(core.reported().first(), Some(&expected));
    }
}

/// The association takes the session with it, so nothing is left to delete.
#[test]
fn a_refused_deletion_is_not_tried_again_while_the_association_ends() {
    let mut core = Core::new();
    let context = core.opened(1);
    let caught = core.catch(common::DELETION);
    core.release(context);
    core.sent();
    core.upf_refuses(&caught, pfcp::Cause::SystemFailure);
    core.network.run(SECONDS * 28);
    core.network.sent.clear();
    // The answer to the release comes after the next try would be due.
    core.network.fate = Box::new(|from, _| vec![SECONDS * u32::from(from == UPF) * 5 / 2]);
    core.network.smf_does(|smf, ctx| {
        smf.release(UPF, ctx);
        smf.associate(UPF, ctx);
    });
    core.network.run(SECONDS * 5);
    core.network.fate = Box::new(deliver);
    assert!(!core.network.sent.contains(&common::DELETION));
    core.assert_nothing_is_left();
}

#[test]
fn phones_in_one_data_network_cannot_get_the_same_address() {
    let mut config = config();
    assert!(Smf::new(config.clone()).is_ok(), "the names differ");
    let slices = ["1", "2"].map(|slice| slice.parse().unwrap());
    let dnn: Dnn = "Internet".parse().unwrap();
    let mut network = internet();
    network.anchors[0].upf = NodeId::new(2, 1);
    let of_second = config.networks.get_mut(&slices[1]).unwrap();
    of_second.insert(dnn.clone(), network);
    let error = Smf::new(config).unwrap_err();
    assert_eq!(
        error,
        smf::SharedAddresses {
            dnn: dnn.clone(),
            slices
        }
    );
    assert_eq!(
        error.to_string(),
        "the slices 1 and 2 have the same addresses in the data network `internet`"
    );

    // Neither can two UPFs of one slice, also if another range is in between.
    let range = |first: [u8; 4], last: [u8; 4]| AddressRange::new(first.into(), last.into());
    let anchors = |ranges: [AddressRange; 3]| {
        let mut network = internet();
        network.anchors = (ranges.into_iter().zip(0..))
            .map(|(addresses, number)| Anchor {
                upf: NodeId::new(2, number),
                gnbs: None,
                weight: 1,
                addresses,
            })
            .collect();
        let networks = BTreeMap::from([(dnn.clone(), network)]);
        Smf::new(smf::Config {
            networks: [(slices[0], networks)].into(),
            ..smf_config()
        })
    };
    let [low, middle, high] = [
        range([10, 0, 0, 1], [10, 0, 0, 9]).unwrap(),
        range([10, 0, 0, 10], [10, 0, 0, 19]).unwrap(),
        range([10, 0, 0, 20], [10, 0, 0, 29]).unwrap(),
    ];
    assert!(anchors([high, low, middle]).is_ok());
    let wide = range([10, 0, 0, 0], [10, 0, 0, 25]).unwrap();
    let error = anchors([high, wide, middle]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "two UPFs have the same addresses for the slice 1 in the data network `Internet`"
    );
}

/// An element that a receiver must understand, but does not (TS 24.007 §11.2.4).
const UNKNOWN_ELEMENT: [u8; 3] = [0x0E, 1, 0];

/// TS 24.501 §7.3.2 b.
fn release_reject() -> (Option<Transaction>, Body) {
    let cause = SmCause::InvalidSessionIdentity;
    (OPENING, ReleaseReject { cause }.into())
}

#[test]
fn a_message_that_does_not_ask_for_a_session_is_refused() {
    let status = |cause, transaction| Some((transaction, Status { cause }.into()));
    let request = EstablishmentRequest::default();
    let release = ReleaseRequest { cause: None };
    let refusal = EstablishmentReject::new(SmCause::NetworkFailure);
    let mut other_session = message(OPENING, request);
    other_session.0[1] = 6;
    let mut unknown_type = message(OPENING, request);
    unknown_type.0[3] = 0xff;
    let mut no_session = message(OPENING, release);
    no_session.0[1] = 0;
    let mut nothing = no_session.clone();
    nothing.0[2] = 0;
    let complete = message(OPENING, ReleaseComplete { cause: None });
    let mut faulty_complete = complete.clone();
    faulty_complete.0.extend(UNKNOWN_ELEMENT);
    // TS 24.501 §7.3 and §7.4.
    for (nas, answer) in [
        (
            message(None, request),
            status(SmCause::InvalidPtiValue, None),
        ),
        (
            message(OPENING, release),
            status(SmCause::MessageTypeNotCompatible, OPENING),
        ),
        (
            message(None, release),
            status(SmCause::InvalidPtiValue, None),
        ),
        // Only the network sends this one.
        (
            message(OPENING, refusal),
            status(SmCause::MessageTypeNotImplemented, OPENING),
        ),
        (
            unknown_type,
            status(SmCause::MessageTypeNotImplemented, OPENING),
        ),
        (other_session, None),
        (no_session, Some(release_reject())),
        (nothing, status(SmCause::InvalidPtiValue, None)),
        (complete, status(SmCause::PtiMismatch, OPENING)),
        (faulty_complete, status(SmCause::PtiMismatch, OPENING)),
        (NasContainer(vec![0x2e]), None),
    ] {
        let mut core = Core::new();
        // The answer is about the session that the phone named.
        let session = nas.0.get(1).and_then(|&id| PduSessionId::new(id).ok());
        core.create_from(AMF, 1, "1", "internet", nas);
        let refusal = core.created().unwrap_err();
        assert_eq!(refusal.error, nsmf::Error::N1SmError);
        let refused = refusal.nas.map(|nas| read_about(session, &nas));
        assert_eq!(refused, answer);
        core.assert_nothing_is_left();
    }
}

#[test]
fn without_an_association_nothing_is_kept() {
    let mut core = Core::new();
    core.network.smf_does(|smf, ctx| smf.release(UPF, ctx));
    core.create(1);
    core.answer_question(Ok(subscription()));
    let refusal = core.created().unwrap_err();
    assert_eq!(refusal.error, nsmf::Error::PeerNotResponding);
    let cause = SmCause::InsufficientResources;
    assert_eq!(read(refusal.nas.as_ref()), reject(cause));

    core.network.smf_does(|smf, ctx| smf.associate(UPF, ctx));
    core.assert_nothing_is_left();
}

/// What the SMF says when the first phone has to wait for the UPF.
fn waits() -> Event {
    Event::DataSessionWaits {
        supi: supi(1),
        session: number(),
    }
}

/// The phone is told that it has no session, and the AMF that the context is gone.
#[track_caller]
fn assert_rejected_late(core: &mut Core, context: SmContextRef, cause: SmCause) {
    let mut sent: Vec<_> = core
        .sent()
        .into_iter()
        .map(|(_, message)| message)
        .collect();
    let reject_message = transfer_in(sent.remove(0)).operation;
    assert_eq!(reject_message.gnb, None);
    assert!(reject_message.skip_if_idle);
    assert_eq!(read(reject_message.nas.as_ref()), reject(cause));
    assert_ended(&sent, context, false);
    let refused = Event::DataSessionRefused {
        supi: supi(1),
        session: number(),
        cause,
    };
    assert_eq!(core.reported(), [refused]);
}

/// The AMF knows the session already when the UPF fails, so the phone is told in a message
/// of its own (TS 23.502 §4.3.2.2.1, step 18).
#[test]
fn a_upf_that_fails_leaves_nothing_behind() {
    let mut core = Core::new();
    core.network.fate = common::lose_first(common::ESTABLISHMENT, usize::MAX);
    core.create(1);
    core.answer_question(Ok(subscription()));
    let context = core.created().unwrap();
    core.network.run(SECONDS * 60);
    assert_rejected_late(&mut core, context, SmCause::InsufficientResources);
    core.network.fate = Box::new(deliver);
    core.network.run(SECONDS * 60);
    core.assert_nothing_is_left();
}

/// TS 29.524 §5.4.2.
#[test]
fn a_upf_that_refuses_a_session_leaves_nothing_behind() {
    use pfcp::Cause::{
        NoResourcesAvailable, PfcpEntityInCongestion, RequestRejected, SystemFailure,
    };
    for (refusal, cause) in [
        (NoResourcesAvailable, SmCause::InsufficientResources),
        (PfcpEntityInCongestion, SmCause::InsufficientResources),
        (RequestRejected, SmCause::RequestRejectedUnspecified),
        (SystemFailure, SmCause::RequestRejectedUnspecified),
    ] {
        let mut core = Core::new();
        let caught = core.catch(common::ESTABLISHMENT);
        core.create(1);
        core.answer_question(Ok(subscription()));
        let context = core.created().unwrap();
        core.upf_refuses(&caught, refusal);
        assert_rejected_late(&mut core, context, cause);
        core.assert_nothing_is_left();
    }
}

#[test]
fn a_upf_that_refuses_the_tunnel_leaves_nothing_behind() {
    use pfcp::Cause::{RequestRejected, SessionContextNotFound};
    for refusal in [RequestRejected, SessionContextNotFound] {
        let mut core = Core::new();
        let (context, _) = core.offered(1);
        let caught = core.catch(common::MODIFICATION);
        if refusal == SessionContextNotFound {
            // The SMF does not know yet that the UPF lost the session.
            core.network.restart_upf(SECONDS);
        }
        core.update_from(AMF, context, None, Some(gnb_is_ready()));
        core.upf_refuses(&caught, refusal);
        let (answer, sent) = core.updated();
        assert_eq!(answer.unwrap_err().error, nsmf::Error::UpfNotResponding);
        assert_eq!(sent.len(), 1);
        let release = transfer_in(sent[0].clone()).operation;
        finish_release(&mut core, context, &release, false);
    }
}

/// The UPF at the data network could not send anything to the other one.
#[test]
fn a_second_upf_without_a_tunnel_for_the_first_leaves_nothing_behind() {
    let at_gnb = NodeId::new(UPF.group(), UPF.index() + 1);
    let mut config = config();
    config.upfs.insert(at_gnb);
    let gnb = "000001/24".parse().unwrap();
    for network in config.networks.values_mut().flat_map(BTreeMap::values_mut) {
        network.anchors[0].gnbs = Some([].into());
    }
    let waypoint = |upf, gnbs: &[GnbId], next| Waypoint {
        upf,
        gnbs: Some(gnbs.iter().copied().collect()),
        slices: None,
        upfs: [next].into(),
    };
    config.waypoints = vec![waypoint(UPF, &[], at_gnb), waypoint(at_gnb, &[gnb], UPF)];
    let mut core = Core::with(config);

    // The test plays the second UPF.
    let answer = |core: &mut Core, caught: &RefCell<Vec<u8>>, body: pfcp::Body| {
        core.network.run(Duration::ZERO);
        let request = pfcp::Message::decode(&caught.borrow()).unwrap().message;
        let session = match request.body {
            pfcp::Body::SessionEstablishmentRequest(request) => Some(request.cp_seid.seid),
            _ => None,
        };
        let header = pfcp::Header {
            sequence: request.header.sequence,
            session,
            priority: None,
        };
        let response = pfcp::Message { header, body }.encode().unwrap();
        core.network.fate = Box::new(deliver);
        core.network.arrive_at_smf(at_gnb, Datagram(response));
    };
    let node = pfcp::NodeId::Name("second.example".into());
    let cause = pfcp::Cause::RequestAccepted;
    let caught = core.catch(common::HEARTBEAT);
    core.network.run(SECONDS * 5);
    let started = pfcp::Timestamp::from_unix(1_800_000_000);
    answer(
        &mut core,
        &caught,
        pfcp::HeartbeatResponse { started }.into(),
    );
    let caught = core.catch(common::SETUP);
    core.network.run(SECONDS);
    let accepted = pfcp::AssociationSetupResponse {
        node: node.clone(),
        cause,
        started: Some(started),
        up_features: pfcp::UpFeatures::FTUP | pfcp::UpFeatures::EMPU,
        cp_features: pfcp::CpFeatures::default(),
    };
    answer(&mut core, &caught, accepted.into());

    core.create(1);
    let caught = Rc::new(RefCell::<Vec<u8>>::default());
    let (copy, mut is_second) = (Rc::clone(&caught), false);
    core.network.fate = Box::new(move |from, octets| {
        if octets[1] == common::ESTABLISHMENT && std::mem::replace(&mut is_second, true) {
            *copy.borrow_mut() = octets.to_vec();
            return Vec::new();
        }
        deliver(from, octets)
    });
    core.answer_question(Ok(subscription()));
    let context = core.created().unwrap();
    let addresses = Addresses::V4(GNB);
    let tunnel = pfcp::Tunnel {
        teid: Teid(5),
        addresses,
    };
    let established = pfcp::SessionEstablishmentResponse {
        node,
        cause,
        offending_element: None,
        up_seid: Some(pfcp::FSeid {
            seid: pfcp::Seid(9),
            addresses,
        }),
        created_pdrs: vec![pfcp::CreatedPdr {
            id: PdrId(1),
            tunnel: Some(tunnel),
            phone: vec![],
        }],
        failed_rule: None,
        overload: None,
    };
    core.network.smf_events.clear();
    answer(&mut core, &caught, established.into());
    assert_rejected_late(&mut core, context, SmCause::NetworkFailure);
    assert_eq!(core.network.sessions_of_upf(), []);
}

/// TS 24.501 §6.4.1.7 e.
#[test]
fn a_gnb_that_cannot_set_the_session_up_leaves_nothing_behind() {
    let mut core = Core::new();
    let (context, _) = core.offered(1);
    let (answer, sent) = core.gnb_says(context, gnb_failed());
    let answer = answer.unwrap();
    assert_eq!(answer.gnb, None);
    let cause = SmCause::InsufficientResources;
    assert_eq!(read(answer.nas.as_ref()), reject(cause));
    assert_ended(&sent, context, false);
    core.assert_nothing_is_left();
}

/// The new gNB is asked, because this one only says that the phone goes there (TS 23.502 §4.9.1.2.1).
#[test]
fn a_phone_that_goes_to_another_gnb_gets_its_session_there() {
    let going = |cause| {
        let cause = Cause::RadioNetwork(cause);
        let failure = SetupFailureTransfer {
            cause,
            diagnostics: None,
        };
        FromGnb::NotSetUp(failure.encode().unwrap())
    };
    for cause in [
        CauseRadioNetwork::XnHandoverTriggered,
        CauseRadioNetwork::NgIntraSystemHandoverTriggered,
    ] {
        let mut core = Core::new();
        let (context, first) = core.offered(1);
        for _ in 1..5 {
            assert_eq!(core.gnb_says(context, going(cause)), (DONE, vec![]));
            core.network.run(SECONDS * 2);
            assert_eq!(core.transfer().operation, first.operation);
        }
        // It never gets there.
        let (answer, sent) = core.gnb_says(context, going(cause));
        assert!(answer.unwrap().nas.is_some());
        assert_ended(&sent, context, false);
        core.assert_nothing_is_left();
    }
}

/// The phone may have the session already, so both have to release it.
#[test]
fn a_tunnel_that_cannot_be_used_leaves_nothing_behind() {
    let ipv6 = TunnelAddress::V6("2001:db8::1".parse().unwrap());
    for answer in [
        set_up(ipv6, 1),
        set_up(TunnelAddress::V4(GNB), 2),
        FromGnb::SetUp(Transfer(vec![0xff])),
    ] {
        let mut core = Core::new();
        let (context, _) = core.offered(1);
        let (answer, sent) = core.gnb_says(context, answer);
        assert_eq!(answer.unwrap_err().error, nsmf::Error::N2SmError);
        let [Message::Namf(_)] = &sent[..] else {
            panic!("{sent:?}");
        };
        let release = transfer_in(sent[0].clone()).operation;
        assert!(release.skip_if_idle);
        finish_release(&mut core, context, &release, false);
    }
}

/// The phone and the gNB do what a release of the network asks for.
#[track_caller]
fn finish_release(
    core: &mut Core,
    context: SmContextRef,
    release: &N1N2MessageTransfer,
    was_registered: bool,
) {
    let command = ReleaseCommand {
        cause: SmCause::NetworkFailure,
        back_off: None,
    };
    assert_eq!(read(release.nas.as_ref()), (None, command.into()));
    let cause = CauseRadioNetwork::ReleaseDueTo5gcGeneratedReason;
    assert_eq!(
        release_command(release.gnb.as_ref()),
        Cause::RadioNetwork(cause)
    );
    assert_eq!(core.network.sessions_of_upf(), []);

    let done = Ok(Updated::default());
    assert_eq!(
        core.gnb_says(context, gnb_released()),
        (done.clone(), vec![])
    );
    let (answer, sent) = core.phone_says(context, None, ReleaseComplete { cause: None });
    assert_eq!(answer, done);
    assert_ended(&sent, context, was_registered);
    assert_eq!(core.reported(), [released(1)]);
    core.assert_nothing_is_left();
}

#[test]
fn a_upf_that_does_not_take_the_tunnel_leaves_nothing_behind() {
    let mut core = Core::new();
    let (context, _) = core.offered(1);
    core.network.fate = common::lose_first(common::MODIFICATION, usize::MAX);
    core.update_from(AMF, context, None, Some(gnb_is_ready()));
    core.network.run(SECONDS * 15);
    let (answer, sent) = core.updated();
    assert_eq!(answer.unwrap_err().error, nsmf::Error::UpfNotResponding);
    let release = transfer_in(sent[0].clone()).operation;
    // The UPF may still have it, until there is a new association.
    core.network.fate = Box::new(deliver);
    core.network.run(SECONDS * 10);
    assert_eq!(sent.len(), 1);
    finish_release(&mut core, context, &release, false);
}

#[test]
fn a_session_ends_if_the_upf_loses_it() {
    let mut core = Core::new();
    let context = core.opened(1);
    let release = core.restart_upf().operation;
    finish_release(&mut core, context, &release, true);
}

/// The UPF is not asked to delete a session if the end of the association does that.
#[test]
fn a_session_ends_with_the_association() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.network.smf_does(|smf, ctx| {
        smf.release(UPF, ctx);
        smf.associate(UPF, ctx);
    });
    // The phone wants to end it at the same time.
    let request = ReleaseRequest { cause: None };
    let nas = message(CLOSING, request);
    core.update_from(AMF, context, Some(nas), None);
    let (answer, sent) = core.updated();
    assert!(answer.is_ok_and(|answer| answer.nas.is_some() && answer.gnb.is_some()));
    assert_eq!(sent, []);
    core.release(context);
    assert_eq!(core.sent().len(), 2);
    core.network.run(SECONDS * 10);
    core.assert_nothing_is_left();
}

#[test]
fn a_session_that_the_udm_does_not_accept_ends() {
    let mut core = Core::new();
    let (context, _) = core.offered(1);
    let (_, sent) = core.gnb_says(context, gnb_is_ready());
    let [Message::Nudm(nudm::Message::RegisterSmf(request))] = &sent[..] else {
        panic!("{sent:?}");
    };
    let answer = request.respond(Err(nudm::Error::SystemFailure));
    let answer = nudm::Message::RegisterSmfResponse(answer);
    core.network.arrive_at_smf(UDM, answer);
    core.network.settle();
    let release = core.transfer().operation;
    finish_release(&mut core, context, &release, false);
}

#[test]
fn a_gnb_that_does_not_answer_leaves_nothing_behind() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.network.run(SECONDS * 59);
    assert_eq!(core.sent(), []);
    core.network.run(SECONDS);
    let release = core.transfer().operation;
    finish_release(&mut core, context, &release, false);
}

/// Why the AMF may take a message for a phone only later.
const BUSY: [namf::Error; 2] = [
    namf::Error::RegistrationOngoing,
    namf::Error::InsufficientResources,
];

#[test]
fn a_phone_that_is_busy_gets_its_answer_later() {
    for error in BUSY {
        gets_its_answer_later(Err(error));
    }
}

fn gets_its_answer_later(ongoing: Result<Transferred, namf::Error>) {
    let mut core = Core::new();
    let (context, mut transfer) = core.offered(1);
    for _ in 0..4 {
        core.answer_transfer(&transfer, ongoing);
        assert_eq!(core.sent(), []);
        core.network.run(SECONDS * 2);
        let again = core.transfer();
        assert_eq!(again.operation, transfer.operation);
        assert_ne!(again.id, transfer.id);
        transfer = again;
    }
    // Not forever.
    core.answer_transfer(&transfer, ongoing);
    let sent: Vec<_> = core
        .sent()
        .into_iter()
        .map(|(_, message)| message)
        .collect();
    assert_ended(&sent, context, false);
    assert_eq!(core.reported(), [released(1)]);
    core.assert_nothing_is_left();
}

#[test]
fn a_phone_that_cannot_be_reached_has_no_session() {
    for error in [
        namf::Error::ContextNotFound,
        namf::Error::UeNotReachable,
        namf::Error::SystemFailure,
    ] {
        let mut core = Core::new();
        let (context, transfer) = core.offered(1);
        core.answer_transfer(&transfer, Err(error));
        let sent: Vec<_> = core
            .sent()
            .into_iter()
            .map(|(_, message)| message)
            .collect();
        assert_ended(&sent, context, false);
        core.assert_nothing_is_left();
    }
}

/// The phone has another session with this number at another SMF, so the AMF is not told
/// that this one is gone (TS 29.518 §5.2.2.3.1.2).
#[test]
fn a_session_that_another_smf_replaced_ends_without_a_notice() {
    let mut core = Core::new();
    let (_, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Err(namf::Error::InvalidSmContext));
    assert_eq!(core.sent(), []);
    assert_eq!(core.reported(), [released(1)]);
    core.assert_nothing_is_left();
}

/// TS 24.501 §6.4.3.3 and TS 23.502 §4.3.4.2.
#[test]
fn a_phone_releases_its_session() {
    // The phone and the gNB answer in any order.
    for gnb_is_first in [true, false] {
        let mut core = Core::new();
        let context = core.opened(1);
        let request = ReleaseRequest { cause: None };
        let (answer, sent) = core.phone_says(context, CLOSING, request);
        assert_eq!(sent, []);
        let answer = answer.unwrap();
        let command = ReleaseCommand {
            cause: SmCause::RegularDeactivation,
            back_off: None,
        };
        assert_eq!(read(answer.nas.as_ref()), (CLOSING, command.into()));
        let normal = Cause::Nas(CauseNas::NormalRelease);
        assert_eq!(release_command(answer.gnb.as_ref()), normal);
        assert_eq!(core.network.sessions_of_upf(), []);

        // It asks again, because the answer is slow (TS 24.501 §6.3.3.5 c).
        let done = Ok(Updated::default());
        let ignored = (done.clone(), vec![]);
        assert_eq!(core.phone_says(context, CLOSING, request), ignored);

        let complete = ReleaseComplete { cause: None };
        // Of another procedure (TS 24.501 §7.3.1 a).
        let (answer, sent) = core.phone_says(context, OPENING, complete);
        let mismatch = Status {
            cause: SmCause::PtiMismatch,
        };
        let answer = answer.unwrap();
        assert_eq!(read(answer.nas.as_ref()), (OPENING, mismatch.into()));
        assert_eq!(sent, []);

        let (answer, sent) = if gnb_is_first {
            assert_eq!(core.gnb_says(context, gnb_released()), ignored);
            core.phone_says(context, CLOSING, complete)
        } else {
            assert_eq!(core.phone_says(context, CLOSING, complete), ignored);
            core.gnb_says(context, gnb_released())
        };
        assert_eq!(answer, done);
        assert_ended(&sent, context, true);
        assert_eq!(core.reported(), [released(1)]);

        // Now nobody knows it.
        let (answer, _) = core.phone_says(context, CLOSING, complete);
        let error = answer.unwrap_err().error;
        assert_eq!(error, nsmf::Error::ContextNotFound);
        core.assert_nothing_is_left();
    }
}

/// TS 23.502 §4.3.4.2, step 1e, and TS 24.501 §6.3.3.2.
#[test]
fn the_operator_ends_a_session() {
    for (cause, for_gnb) in [
        (
            SmCause::RegularDeactivation,
            Cause::Nas(CauseNas::NormalRelease),
        ),
        (
            SmCause::OperatorDeterminedBarring,
            Cause::RadioNetwork(CauseRadioNetwork::ReleaseDueTo5gcGeneratedReason),
        ),
    ] {
        let mut core = Core::new();
        let context = core.opened(1);
        core.command(cause);
        let transfer = core.transfer();
        let N1N2MessageTransfer { nas, gnb, .. } = &transfer.operation;
        let command = ReleaseCommand {
            cause,
            back_off: None,
        };
        assert_eq!(read(nas.as_ref()), (None, command.into()));
        assert_eq!(release_command(gnb.as_ref()), for_gnb);
        assert_eq!(core.network.sessions_of_upf(), []);
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));

        // The operator repeats it, and the phone wants the same (TS 24.501 §6.3.3.5 c).
        core.command(cause);
        assert_eq!(core.sent(), []);
        let ignored = (Ok(Updated::default()), vec![]);
        let request = ReleaseRequest { cause: None };
        assert_eq!(core.phone_says(context, CLOSING, request), ignored);

        assert_eq!(core.gnb_says(context, gnb_released()), ignored);
        let (_, sent) = core.phone_says(context, None, ReleaseComplete { cause: None });
        assert_ended(&sent, context, true);
        assert_eq!(core.reported(), [released(1)]);

        core.command(cause);
        let nothing = Event::NothingToRelease {
            supi: supi(1),
            session: number(),
        };
        assert_eq!(core.reported(), [nothing]);
        core.assert_nothing_is_left();
    }
}

/// The phone learns why if it can be told (TS 24.501 §6.4.1.4.1).
#[test]
fn the_operator_ends_a_session_that_is_being_set_up() {
    for (cause, refusal) in [
        (
            SmCause::RegularDeactivation,
            SmCause::RequestRejectedUnspecified,
        ),
        (
            SmCause::OperatorDeterminedBarring,
            SmCause::OperatorDeterminedBarring,
        ),
    ] {
        // The UDM has not answered.
        let mut core = Core::new();
        core.create(1);
        assert_eq!(core.sent().len(), 1);
        core.command(cause);
        core.assert_refused(nsmf::Error::SystemFailure, refusal);

        // The UPF has not answered.
        let mut core = Core::new();
        core.network.fate = Box::new(|from, _| vec![SECONDS * u32::from(from == UPF)]);
        core.create(1);
        core.answer_question(Ok(subscription()));
        let context = core.created().unwrap();
        core.command(cause);
        assert_rejected_late(&mut core, context, refusal);

        // The phone is registering.
        let mut core = Core::new();
        let (context, transfer) = core.offered(1);
        core.answer_transfer(&transfer, Err(namf::Error::RegistrationOngoing));
        core.command(cause);
        assert_rejected_late(&mut core, context, refusal);
    }
}

/// The phone and the gNB may have the session already.
#[test]
fn the_operator_ends_a_session_that_the_gnb_sets_up() {
    // The gNB answers before or after the command, or not at all.
    for gnb_answers in [Some(true), Some(false), None] {
        let mut core = Core::new();
        let (context, transfer) = core.offered(1);
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        if gnb_answers == Some(true) {
            core.network.fate = Box::new(|from, _| vec![SECONDS * u32::from(from == UPF)]);
            core.update_from(AMF, context, None, Some(gnb_is_ready()));
            assert_eq!(core.sent(), []);
            core.command(SmCause::RegularDeactivation);
            let (answer, mut sent) = core.updated();
            assert_eq!(answer, Ok(Updated::default()));
            assert_eq!(sent.len(), 1);
            let transfer = transfer_in(sent.remove(0));
            release_command(transfer.operation.gnb.as_ref());
            core.network.run(SECONDS * 3);
            core.network.fate = Box::new(deliver);
        } else {
            core.command(SmCause::RegularDeactivation);
            release_command(core.transfer().operation.gnb.as_ref());
        }
        let ignored = (Ok(Updated::default()), vec![]);
        if gnb_answers == Some(false) {
            assert_eq!(core.gnb_says(context, gnb_is_ready()), ignored);
        }
        assert_eq!(core.gnb_says(context, gnb_released()), ignored);
        let (_, sent) = core.phone_says(context, None, ReleaseComplete { cause: None });
        assert_ended(&sent, context, false);
        assert_eq!(core.reported(), [released(1)]);
        core.assert_nothing_is_left();
    }
}

/// TS 24.501 §6.3.3.5 a.
#[test]
fn a_release_is_asked_for_five_times() {
    let mut core = Core::new();
    let context = core.opened(1);
    let (answer, _) = core.phone_says(context, CLOSING, ReleaseRequest { cause: None });
    let Updated { nas, gnb } = answer.unwrap();
    assert_eq!(core.gnb_says(context, gnb_released()).1, []);
    assert!(gnb.is_some());
    for _ in 0..4 {
        core.network.run(SECONDS * 16);
        let again = core.transfer();
        assert_eq!(again.operation.nas, nas);
        // The gNB is done.
        assert_eq!(again.operation.gnb, None);
        core.answer_transfer(&again, Ok(Transferred::Initiated));
        assert_eq!(core.sent(), []);
    }
    core.network.run(SECONDS * 16);
    let sent: Vec<_> = core
        .sent()
        .into_iter()
        .map(|(_, message)| message)
        .collect();
    assert_ended(&sent, context, true);
    core.assert_nothing_is_left();
}

/// The AMF has no time, so nobody was told, and T3592 does not run yet (TS 23.502 §4.2.3.3, step 3b).
#[test]
fn a_phone_that_is_busy_hears_of_the_release_soon() {
    for error in BUSY {
        let mut core = Core::new();
        core.opened(1);
        core.command(SmCause::RegularDeactivation);
        let first = core.transfer();
        let mut asked = first.clone();
        for _ in 0..5 {
            core.answer_transfer(&asked, Err(error));
            assert_eq!(core.sent(), []);
            core.network.run(SECONDS * 2);
            asked = core.transfer();
            assert_eq!(asked.operation, first.operation);
        }
        // From now on it is asked as seldom as a phone that does not answer, and as often.
        for _ in 0..4 {
            core.answer_transfer(&asked, Err(error));
            core.network.run(SECONDS * 15);
            assert_eq!(core.sent(), []);
            core.network.run(SECONDS);
            asked = core.transfer();
        }
        core.network.run(SECONDS * 16);
        assert_eq!(core.reported(), [released(1)]);
        core.sent();
        core.assert_nothing_is_left();
    }
}

/// TS 23.502 §4.3.4.2, step 3b.
#[test]
fn a_phone_that_is_not_connected_need_not_be_told() {
    for result in [Ok(Transferred::Skipped), Err(namf::Error::UeInCmIdle)] {
        let mut core = Core::new();
        let context = core.opened(1);
        let release = core.restart_upf();
        core.answer_transfer(&release, result);
        let sent: Vec<_> = core
            .sent()
            .into_iter()
            .map(|(_, message)| message)
            .collect();
        assert_ended(&sent, context, true);
        core.assert_nothing_is_left();
    }
}

/// TS 24.501 §6.5.3.
#[test]
fn a_phone_that_does_not_accept_the_session_does_not_keep_it() {
    for (cause, transaction) in [
        (SmCause::PtiMismatch, OPENING),
        (SmCause::InvalidMandatoryInformation, OPENING),
        (SmCause::InvalidSessionIdentity, CLOSING),
    ] {
        let mut core = Core::new();
        let context = core.opened(1);
        // One that is about something else changes nothing.
        let other = Status {
            cause: SmCause::PtiMismatch,
        };
        let ignored = (Ok(Updated::default()), vec![]);
        assert_eq!(core.phone_says(context, CLOSING, other), ignored);

        let (answer, sent) = core.phone_says(context, transaction, Status { cause });
        let answer = answer.unwrap();
        assert_eq!((answer.nas, sent), (None, vec![]));
        release_command(answer.gnb.as_ref());
        let (_, sent) = core.gnb_says(context, gnb_released());
        assert_ended(&sent, context, true);
        core.assert_nothing_is_left();
    }
}

/// TS 24.501 §7.3.1 c and §7.4.
#[test]
fn a_message_that_does_not_fit_changes_nothing() {
    let request = Body::from(EstablishmentRequest::default());
    let refusal = EstablishmentReject::new(SmCause::NetworkFailure).into();
    for (transaction, message, cause) in [
        (None, request.clone(), SmCause::InvalidPtiValue),
        (OPENING, request, SmCause::MessageTypeNotCompatible),
        (OPENING, refusal, SmCause::MessageTypeNotImplemented),
    ] {
        let mut core = Core::new();
        let context = core.opened(1);
        let (answer, sent) = core.phone_says(context, transaction, message);
        let answer = answer.unwrap();
        let expected = (transaction, Status { cause }.into());
        assert_eq!(read(answer.nas.as_ref()), expected);
        assert_eq!((answer.gnb, sent), (None, vec![]));
    }
}

/// The numbers of a message come before its type and its content (TS 24.501 §7.1 and §7.3).
#[test]
fn a_faulty_message_is_first_checked_for_its_transaction() {
    let complete = ReleaseComplete { cause: None };
    let other = Transaction::new(7);
    let nas = |transaction, code: u8, rest: &[u8]| {
        let mut nas = message(transaction, complete);
        nas.0[3] = code;
        nas.0.extend(rest);
        nas
    };
    let answer = |core: &mut Core, context, nas: NasContainer| {
        let session = PduSessionId::new(nas.0[1]).ok();
        core.update_from(AMF, context, Some(nas), None);
        let (answer, sent) = core.updated();
        assert_eq!(sent, []);
        match answer {
            Ok(updated) => Ok(updated.nas.map(|nas| read_about(session, &nas))),
            Err(error) => Err(error.nas.map(|nas| read_about(session, &nas))),
        }
    };
    let status = |transaction, cause| Some((transaction, Status { cause }.into()));

    // No release is under way, and never a change of a session.
    let mut core = Core::new();
    let context = core.opened(1);
    for transaction in [None, OPENING, other] {
        // For the AMF, only a message that cannot be read is an error, such as a refusal without a
        // cause.
        for (code, rest, is_readable) in [
            (212, &UNKNOWN_ELEMENT[..], false),
            (204, &[], true),
            (205, &[83], true),
            (205, &[], false),
        ] {
            let nas = nas(transaction, code, rest);
            let status = status(transaction, SmCause::PtiMismatch);
            let expected = if is_readable { Ok(status) } else { Err(status) };
            assert_eq!(answer(&mut core, context, nas), expected, "{code}");
        }
    }
    // A request without a session gets the same answer whether its content is correct or not.
    for rest in [&[][..], &UNKNOWN_ELEMENT] {
        let mut nas = nas(OPENING, 209, rest);
        nas.0[1] = 0;
        assert_eq!(answer(&mut core, context, nas), Err(Some(release_reject())));
    }

    // Now one is, and only its transaction gets as far as the content.
    let request = ReleaseRequest { cause: None };
    core.phone_says(context, other, request).0.unwrap();
    for (transaction, cause) in [
        (other, SmCause::InvalidMandatoryInformation),
        (OPENING, SmCause::PtiMismatch),
        (None, SmCause::PtiMismatch),
    ] {
        let nas = nas(transaction, 212, &UNKNOWN_ELEMENT);
        let expected = status(transaction, cause);
        assert_eq!(answer(&mut core, context, nas), Err(expected));
    }
}

/// TS 24.501 §6.4.3.6 a.
#[test]
fn a_session_that_is_not_there_yet_cannot_be_released() {
    let mut core = Core::new();
    core.network.fate = Box::new(|from, _| vec![SECONDS * u32::from(from == UPF)]);
    core.create(1);
    core.answer_question(Ok(subscription()));
    let context = core.created().unwrap();
    let (answer, _) = core.phone_says(context, CLOSING, ReleaseRequest { cause: None });
    let expected = ReleaseReject {
        cause: SmCause::InvalidSessionIdentity,
    };
    let answer = answer.unwrap();
    assert_eq!(read(answer.nas.as_ref()), (CLOSING, expected.into()));

    // The AMF gives up while the UPF is still busy.
    core.release(context);
    assert_eq!(core.sent().len(), 1);
    core.network.run(SECONDS * 2);
    core.network.fate = Box::new(deliver);
    assert_eq!(core.reported(), [released(1)]);
    core.assert_nothing_is_left();
}

/// The AMF does not need to be told what it wanted itself (TS 29.502 §5.2.2.5).
#[test]
fn the_amf_ends_a_session() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.release(context);
    let sent = core.sent();
    let [
        (UDM, Message::Nudm(nudm::Message::DeregisterSmf(_))),
        (AMF, Message::Nsmf(nsmf::Message::ReleaseSmContextResponse(response))),
    ] = &sent[..]
    else {
        panic!("{sent:?}");
    };
    assert_eq!(response.result, Ok(()));
    assert_eq!(core.reported(), [released(1)]);

    core.release(context);
    let not_found = Response {
        overload: None,
        id: RequestId(core.last),
        result: Err(nsmf::ReleaseError {
            error: nsmf::Error::ContextNotFound,
            recovery_time: RecoveryTime::at(core.network.now),
        }),
    };
    let not_found = nsmf::Message::ReleaseSmContextResponse(not_found);
    assert_eq!(core.sent_one(), (AMF, not_found.into()));
    core.assert_nothing_is_left();
}

/// TS 23.502 §4.3.4.2, step 1f: the AMF does not let the phone use the slice any more.
#[test]
fn the_amf_has_a_session_released() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.lose_slice(context);
    let (answer, sent) = core.updated();
    assert_eq!(sent, []);
    let first = answer.unwrap();
    let command = ReleaseCommand {
        cause: SmCause::RegularDeactivation,
        back_off: None,
    };
    let command = (None, command.into());
    assert_eq!(read(first.nas.as_ref()), command);
    release_command(first.gnb.as_ref());
    assert_eq!(core.network.sessions_of_upf(), []);

    // The phone was registering, so the AMF could not pass that on, and asks again.
    core.lose_slice(context);
    let (answer, sent) = core.updated();
    assert_eq!(sent, []);
    let again = answer.unwrap();
    assert_eq!(read(again.nas.as_ref()), command);
    assert_eq!(again.gnb, first.gnb);

    // The gNB is done, and only the phone is not.
    let nothing = (Ok(Updated::default()), vec![]);
    assert_eq!(core.gnb_says(context, gnb_released()), nothing);
    core.lose_slice(context);
    let again = core.updated().0.unwrap();
    assert_eq!(read(again.nas.as_ref()), command);
    assert_eq!(again.gnb, None);
    let (_, sent) = core.phone_says(context, None, ReleaseComplete { cause: None });
    assert_ended(&sent, context, true);
    assert_eq!(core.reported(), [released(1)]);
    core.assert_nothing_is_left();
}

/// The phone does not have the session yet, so it gets a refusal.
#[test]
fn the_amf_has_a_session_released_that_is_being_set_up() {
    let refusal = SmCause::RequestRejectedUnspecified;
    let done = Ok(Updated::default());
    // The UPF has not answered.
    let mut core = Core::new();
    core.network.fate = Box::new(|from, _| vec![SECONDS * u32::from(from == UPF)]);
    core.create(1);
    core.answer_question(Ok(subscription()));
    let context = core.created().unwrap();
    core.lose_slice(context);
    let (answer, mut sent) = core.updated();
    assert_eq!((answer, sent.len()), (done.clone(), 2));
    let transfer = transfer_in(sent.remove(0));
    assert_eq!(read(transfer.operation.nas.as_ref()), reject(refusal));

    // The phone is registering.
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Err(namf::Error::RegistrationOngoing));
    core.lose_slice(context);
    let (answer, mut sent) = core.updated();
    assert_eq!((answer, sent.len()), (done, 2));
    let transfer = transfer_in(sent.remove(0));
    assert_eq!(read(transfer.operation.nas.as_ref()), reject(refusal));
}

/// The phone lost its session and uses the number again (TS 24.501 §6.4.1.7 c).
#[test]
fn a_new_session_replaces_one_with_the_same_number() {
    for (amf, is_told) in [(AMF, false), (OTHER_AMF, true)] {
        let mut core = Core::new();
        let old = core.opened(1);
        core.create_from(amf, 1, "1", "internet", wants(SessionType::Ipv4));
        assert_eq!(core.network.sessions_of_upf().len(), 1);
        let mut sent = core.sent();
        let question = sent.pop().unwrap().1;
        assert!(sent.iter().all(|(to, _)| *to == AMF || *to == UDM));
        let sent: Vec<_> = sent.into_iter().map(|(_, message)| message).collect();
        if is_told {
            assert_ended(&sent, old, true);
        } else {
            assert_eq!(sent.len(), 1);
        }
        assert_eq!(core.network.sessions_of_upf(), []);
        let Message::Nudm(nudm::Message::GetSessionData(question)) = question else {
            panic!("{question:?}");
        };
        let answer = nudm::Message::GetSessionDataResponse(question.respond(Ok(subscription())));
        core.network.arrive_at_smf(UDM, answer);
        assert_eq!(core.sent().len(), 2);
        assert_eq!(core.network.sessions_of_upf().len(), 1);

        // The old one is gone, and the new one belongs to the AMF that asked for it.
        core.update_from(AMF, old, None, Some(gnb_is_ready()));
        let (answer, _) = core.updated();
        assert_eq!(answer.unwrap_err().error, nsmf::Error::ContextNotFound);
    }
}

/// TS 29.502 §5.2.3.3.1.2. The numbers of different AMFs say nothing about their order.
#[test]
fn a_late_request_does_not_end_the_session_for_which_the_amf_asked_after_it() {
    for (amf, is_late) in [(AMF, true), (OTHER_AMF, false)] {
        let mut core = Core::new();
        core.last = 10;
        let context = core.opened(1);
        let newest = std::mem::replace(&mut core.last, 9);
        core.create_from(amf, 1, "1", "internet", wants(SessionType::Ipv4));
        if is_late {
            let refusal = core.created().unwrap_err();
            assert_eq!(refusal.error, nsmf::Error::LateOverlappingRequest);
            assert_eq!(refusal.nas, None);
            assert_eq!(core.network.sessions_of_upf().len(), 1);
            core.last = newest;
            core.suspend(context);
            assert_eq!(core.updated().0, DONE);
        } else {
            core.sent();
            assert_eq!(core.network.sessions_of_upf(), []);
        }
    }
}

/// The first answer can be lost.
#[test]
fn a_copy_of_a_request_only_gets_the_same_answer() {
    fn again(core: &mut Core) {
        core.last -= 1;
    }
    let mut core = Core::new();
    core.create(1);
    again(&mut core);
    core.create(1);
    core.answer_question(Ok(subscription()));
    let sent = core.sent();
    assert_eq!(sent.len(), 2);
    again(&mut core);
    core.create(1);
    let answer = core.sent();
    assert_eq!(answer.len(), 1);
    assert!(sent.contains(&answer[0]));

    let mut core = Core::new();
    let context = core.opened(1);
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    again(&mut core);
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);

    let id = core.next();
    let operation = ReleaseSmContext { context };
    let [first, second] = [(); 2].map(|()| {
        let operation = operation.clone();
        let release = nsmf::Message::ReleaseSmContext(Request { id, operation });
        core.network.arrive_at_smf(AMF, release);
        core.sent()
    });
    // The answer, and a word to the UDM.
    assert_eq!((first.len(), second.len()), (2, 1));
    assert!(first.contains(&second[0]));
}

/// Says that a request comes too late, and that nothing changed.
#[track_caller]
fn assert_overtaken(core: &mut Core) -> Option<ToGnb> {
    let error = core.updated().0.unwrap_err();
    assert_eq!(
        (error.error, error.nas),
        (nsmf::Error::TimedOutRequest, None)
    );
    error.gnb
}

/// TS 29.500 §6.11.2. Each of these would send the packets of the phone to the wrong place.
#[test]
fn a_late_word_about_the_tunnel_does_not_undo_a_later_one() {
    let late = [
        gnb_is_ready(),
        gnb_failed(),
        has_moved(1),
        wants_tunnel(NEW_GNB, 1),
        FromGnb::NoPathSwitch(Transfer(vec![])),
        FromGnb::LetGo(Transfer(vec![])),
    ];
    let mut core = Core::new();
    let context = core.opened(1);
    core.last += 100;
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    core.activate(context);
    core.updated().0.unwrap();
    let before = core.last;
    core.last -= 50;
    for what in late {
        let (is_switch, is_move) = (
            matches!(what, FromGnb::PathSwitch(_)),
            matches!(what, FromGnb::MoveTunnel(_)),
        );
        core.update_from(AMF, context, None, Some(what));
        let answer = assert_overtaken(&mut core);
        assert_eq!(
            matches!(answer, Some(ToGnb::PathNotSwitched(_))),
            is_switch,
            "{answer:?}"
        );
        assert_eq!(
            matches!(answer, Some(ToGnb::TunnelNotMoved(_))),
            is_move,
            "{answer:?}"
        );
    }
    core.suspend(context);
    assert_eq!(assert_overtaken(&mut core), None);
    core.activate(context);
    assert_eq!(assert_overtaken(&mut core), None);
    // What does not say where the packets go still counts.
    assert_eq!(core.gnb_says(context, gnb_released()).0, DONE);

    core.last = before;
    assert_eq!(core.gnb_says(context, gnb_is_ready()).0, DONE);
    assert_eq!(gnb_of_upf(&core), Some(GNB));
}

/// The AMF gave a handover up, and then the request arrives that began it.
#[test]
fn a_late_handover_does_not_begin_after_its_end() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.last += 100;
    // There is none, but this is what the AMF said last.
    let answer = core.hand_over(context, HandoverState::Cancelled, None);
    assert_eq!(answer, DONE);
    let before = core.last;
    core.last -= 50;
    let answer = core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()));
    assert_eq!(answer.unwrap_err().error, nsmf::Error::TimedOutRequest);
    core.last = before;
    core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
        .unwrap();
}

/// The same while the UPF is busy with another tunnel of the old gNB, after each step of a handover.
#[test]
fn a_late_word_does_not_disturb_a_handover_while_the_upf_is_busy() {
    let steps = [
        (HandoverState::Preparing, Some(wants_to_move())),
        (HandoverState::Prepared, Some(takes_over(1))),
        (HandoverState::Completed, None),
    ];
    let late: [fn(&mut Core, SmContextRef); 3] = [
        |core, context| core.update_from(AMF, context, None, Some(wants_tunnel(GNB, 1))),
        Core::suspend,
        |core, context| core.say_in_handover(context, HandoverState::Cancelled, None),
    ];
    for arrives in late {
        for moment in 0..steps.len() {
            let mut core = Core::new();
            let context = core.opened(1);
            core.network.fate = common::lose_first(common::MODIFICATION, 1);
            core.update_from(AMF, context, None, Some(wants_tunnel(GNB, 1)));
            for (number, (state, said)) in steps.iter().enumerate() {
                core.last += 100;
                core.say_in_handover(context, *state, said.clone());
                if number == moment {
                    let before = core.last;
                    core.last -= 50;
                    arrives(&mut core, context);
                    core.last = before;
                }
            }
            core.network.run(SECONDS * 15);
            let answers = core.all_updated();
            let errors = answers.iter().filter_map(|answer| answer.as_ref().err());
            let errors: Vec<_> = errors.map(|error| error.error).collect();
            assert_eq!(errors, [nsmf::Error::TimedOutRequest], "{moment}");
            assert_eq!(answers.len(), 5);
            assert_eq!(gnb_of_upf(&core), Some(NEW_GNB), "{moment}");
        }
    }
}

/// A session that is being set up does not move, so the word of its gNB still counts.
#[test]
fn a_refused_handover_does_not_make_the_gnb_late() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.last += 100;
    let answer = core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()));
    assert!(answer.is_err());
    core.last -= 50;
    assert_eq!(core.gnb_says(context, gnb_is_ready()).0, DONE);
    assert_eq!(gnb_of_upf(&core), Some(GNB));
}

#[test]
fn a_request_that_is_replaced_gets_an_answer_and_nothing_else() {
    for amf in [AMF, OTHER_AMF] {
        let mut core = Core::new();
        core.create(1);
        core.sent_one();
        core.create_from(amf, 1, "1", "internet", wants(SessionType::Ipv4));
        let mut sent = core.sent();
        let (_, question) = sent.pop().unwrap();
        assert!(matches!(question, Message::Nudm(_)));
        let [(AMF, Message::Nsmf(nsmf::Message::CreateSmContextResponse(response)))] = &sent[..]
        else {
            panic!("{sent:?}");
        };
        assert_eq!(response.id, RequestId(core.last - 1));
        assert!(response.result.is_err());
    }
}

#[test]
fn only_the_amf_of_a_session_can_use_it() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.update_from(OTHER_AMF, context, None, None);
    let (answer, _) = core.updated();
    assert_eq!(answer.unwrap_err().error, nsmf::Error::ContextNotFound);

    core.update_from(AMF, context, None, None);
    assert_eq!(core.updated(), (Ok(Updated::default()), vec![]));
    let nas = message(CLOSING, ReleaseRequest { cause: None });
    core.update_from(AMF, context, Some(nas), Some(gnb_released()));
    let (answer, _) = core.updated();
    assert_eq!(answer.unwrap_err().error, nsmf::Error::SystemFailure);
    assert_eq!(core.network.sessions_of_upf().len(), 1);
}

/// Late messages from before the restart do not find a session of after it.
#[test]
fn a_restart_forgets_all_sessions() {
    let mut core = Core::new();
    let old = core.opened(1);
    core.network.restart_smf(config(), SECONDS * 2);
    core.network.settle();
    assert_eq!(core.network.sessions_of_upf(), []);
    let new = core.opened(1);
    assert_ne!(old, new);
    let (answer, _) = core.gnb_says(old, gnb_is_ready());
    assert_eq!(answer.unwrap_err().error, nsmf::Error::ContextNotFound);
}

/// Late packets for the old session must not reach the phone that has the new one.
#[test]
fn an_address_does_not_come_again_right_after_a_restart() {
    let address = |core: &mut Core| {
        let (_, transfer) = core.offered(1);
        let Body::EstablishmentAccept(accept) = read(transfer.operation.nas.as_ref()).1 else {
            panic!("no session");
        };
        accept.address.unwrap()
    };
    let last = Ipv4Addr::new(10, 45, 255, 254);
    let mut large = internet();
    large.anchors[0].addresses = AddressRange::new(FIRST, last).unwrap();
    let networks = BTreeMap::from([("internet".parse().unwrap(), large)]);
    let config = smf::Config {
        networks: [("1".parse().unwrap(), networks)].into(),
        ..smf_config()
    };
    let mut core = Core::with(config.clone());
    let old = address(&mut core);
    assert_eq!(old, PduAddress::V4(FIRST));
    core.network.restart_smf(config, SECONDS * 2);
    core.network.settle();
    assert_ne!(address(&mut core), old);
}

/// Packets for the phone wait, and those from it can still come.
fn assert_suspended(core: &Core) {
    let waits = ApplyAction::BUFF | ApplyAction::NOCP;
    assert_eq!(core.rules().fars[&FarId(2)].action, waits);
    assert_eq!(core.rules().fars[&FarId(1)].action, ApplyAction::FORW);
}

/// Nobody hears of packets for the phone.
fn assert_drops(core: &Core) {
    assert_eq!(core.rules().fars[&FarId(2)].action, ApplyAction::DROP);
    assert_eq!(core.rules().fars[&FarId(1)].action, ApplyAction::FORW);
}

const DONE: Result<Updated, UpdateError> = Ok(Updated {
    nas: None,
    gnb: None,
});

/// TS 23.502 §4.2.6, steps 5 to 7. The session and its address stay.
#[test]
fn a_session_outlasts_the_connection_of_the_phone() {
    let mut core = Core::new();
    let context = core.opened(1);
    assert_eq!(core.rules().fars[&FarId(2)].action, ApplyAction::FORW);
    // Also if the AMF says it twice.
    for _ in 0..2 {
        core.suspend(context);
        assert_eq!(core.updated(), (DONE, vec![]));
        assert_suspended(&core);
    }
    core.network.run(SECONDS * 300);
    assert_eq!(core.sent(), []);
    assert_eq!(core.reported(), []);
    let (_, transfer) = core.offered(2);
    let Body::EstablishmentAccept(accept) = read(transfer.operation.nas.as_ref()).1 else {
        panic!("no second session");
    };
    assert_eq!(accept.address, Some(PduAddress::V4(SECOND)));
}

/// The gNB does not have the session any more, so only the phone is told.
#[test]
fn a_session_without_a_connection_can_end() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    let request = ReleaseRequest { cause: None };
    let (answer, sent) = core.phone_says(context, CLOSING, request);
    let answer = answer.unwrap();
    assert!(answer.nas.is_some());
    assert_eq!((answer.gnb, sent), (None, vec![]));
    assert_eq!(core.network.sessions_of_upf(), []);
    let complete = ReleaseComplete { cause: None };
    let (answer, sent) = core.phone_says(context, CLOSING, complete);
    assert_eq!(answer, DONE);
    assert_ended(&sent, context, true);
    core.assert_nothing_is_left();

    // The operator ends it, and the phone finds out later.
    let mut core = Core::new();
    let context = core.opened(1);
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    core.command(SmCause::RegularDeactivation);
    let transfer = core.transfer();
    assert_eq!(transfer.operation.gnb, None);
    core.answer_transfer(&transfer, Ok(Transferred::Skipped));
    let sent = Vec::from_iter(core.sent().into_iter().map(|(_, message)| message));
    assert_ended(&sent, context, true);
    core.assert_nothing_is_left();
}

/// The connection ends while the UPF still learns of the tunnel.
#[test]
fn a_tunnel_can_go_as_soon_as_it_comes() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.update_from(AMF, context, None, Some(gnb_is_ready()));
    core.suspend(context);
    core.suspend(context);
    let sent = core.sent();
    let answers = sent.iter().filter(|(_, message)| {
        matches!(message, Message::Nsmf(nsmf::Message::UpdateSmContextResponse(answer))
            if answer.result == DONE)
    });
    assert_eq!(answers.count(), 3);
    // The UDM learns of the session nevertheless.
    assert_eq!(sent.len(), 4);
    assert_suspended(&core);
    assert!(matches!(
        core.reported()[..],
        [Event::DataSessionOpened { .. }]
    ));
}

/// The same, but then the UPF fails or the phone wants the session to end. No gNB has it.
#[test]
fn nobody_asks_the_gnb_once_the_tunnel_has_to_go() {
    let connecting = || {
        let mut core = Core::new();
        let (context, transfer) = core.offered(1);
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        (core, context)
    };

    let (mut core, context) = connecting();
    core.network.fate = common::lose_first(common::MODIFICATION, usize::MAX);
    core.update_from(AMF, context, None, Some(gnb_is_ready()));
    core.suspend(context);
    core.network.run(SECONDS * 15);
    let sent = core.sent();
    let transfers = sent.into_iter().filter_map(|(_, message)| match message {
        Message::Namf(namf::Message::N1N2MessageTransfer(request)) => Some(request.operation.gnb),
        _ => None,
    });
    assert_eq!(Vec::from_iter(transfers), [None]);

    let (mut core, context) = connecting();
    core.update_from(AMF, context, None, Some(gnb_is_ready()));
    core.suspend(context);
    let request = message(CLOSING, ReleaseRequest { cause: None });
    core.update_from(AMF, context, Some(request), None);
    let answers = core
        .sent()
        .into_iter()
        .filter_map(|(_, message)| match message {
            Message::Nsmf(nsmf::Message::UpdateSmContextResponse(answer)) => answer.result.ok(),
            _ => None,
        });
    let answers = Vec::from_iter(answers);
    assert_eq!(answers.len(), 3);
    assert!(answers.iter().all(|answer| answer.gnb.is_none()));
    assert!(answers.iter().any(|answer| answer.nas.is_some()));
    let complete = ReleaseComplete { cause: None };
    let (answer, sent) = core.phone_says(context, CLOSING, complete);
    assert_eq!(answer, DONE);
    assert_ended(&sent, context, false);
    core.assert_nothing_is_left();
}

/// The phone may not have the session, so nobody keeps it.
#[test]
fn a_session_that_the_gnb_did_not_confirm_ends_with_the_connection() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.suspend(context);
    let (answer, sent) = core.updated();
    assert_eq!(answer, DONE);
    let [sent] = <[Message; 1]>::try_from(sent).unwrap();
    let release = transfer_in(sent);
    assert_eq!(release.operation.gnb, None);
    core.answer_transfer(&release, Ok(Transferred::Skipped));
    let sent = Vec::from_iter(core.sent().into_iter().map(|(_, message)| message));
    assert_ended(&sent, context, false);
    core.assert_nothing_is_left();
}

/// The gNB cannot answer any more, and does not have to.
#[test]
fn a_release_does_not_wait_for_a_gnb_without_the_phone() {
    let mut core = Core::new();
    let context = core.opened(1);
    let request = ReleaseRequest { cause: None };
    assert!(core.phone_says(context, CLOSING, request).0.is_ok());
    let complete = ReleaseComplete { cause: None };
    let (_, sent) = core.phone_says(context, CLOSING, complete);
    assert_eq!(sent, []);
    core.suspend(context);
    let (answer, sent) = core.updated();
    assert_eq!(answer, DONE);
    assert_ended(&sent, context, true);
    core.assert_nothing_is_left();
}

#[test]
fn a_upf_that_keeps_the_tunnel_loses_the_session() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.network.fate = common::lose_first(common::MODIFICATION, usize::MAX);
    core.suspend(context);
    core.network.run(SECONDS * 15);
    let (answer, sent) = core.updated();
    assert_eq!(answer.unwrap_err().error, nsmf::Error::UpfNotResponding);
    let release = transfer_in(sent.into_iter().next().unwrap());
    assert_eq!(release.operation.gnb, None);
}

/// TS 24.501 §7.3.2 b. Nobody else has to confirm it.
#[test]
fn a_session_without_a_connection_ends_if_the_phone_does_not_know_it() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    let cause = SmCause::InvalidSessionIdentity;
    let (answer, sent) = core.phone_says(context, None, Status { cause });
    assert_eq!(answer, DONE);
    assert_ended(&sent, context, true);
    core.assert_nothing_is_left();
}

/// What the gNB has to set up, as at the start.
fn again(first: &Request<N1N2MessageTransfer>) -> Updated {
    let gnb = first.operation.gnb.clone();
    assert!(matches!(gnb, Some(ToGnb::SetUp(_))));
    Updated { nas: None, gnb }
}

/// A session whose phone lost its connection, with what its gNB was told.
fn suspended() -> (Core, SmContextRef, Request<N1N2MessageTransfer>) {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    let (_, sent) = core.gnb_says(context, gnb_is_ready());
    let [Message::Nudm(nudm::Message::RegisterSmf(request))] = &sent[..] else {
        panic!("{sent:?}");
    };
    let answer = nudm::Message::RegisterSmfResponse(request.respond(Ok(())));
    core.network.arrive_at_smf(UDM, answer);
    core.reported();
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    assert_suspended(&core);
    (core, context, transfer)
}

fn assert_tunnel(core: &Core, address: Ipv4Addr) {
    let far = &core.rules().fars[&FarId(2)];
    assert_eq!(far.action, ApplyAction::FORW);
    let header = far.forwarding.as_ref().unwrap().outer_header.unwrap();
    assert_eq!(header.0.addresses, Addresses::V4(address));
}

/// TS 23.502 §4.2.3.2. The phone can come back in another cell.
#[test]
fn a_session_gets_a_tunnel_to_the_new_gnb() {
    let (mut core, context, transfer) = suspended();
    for address in [2, 3].map(|last| Ipv4Addr::new(192, 0, 2, last)) {
        core.activate(context);
        assert_eq!(core.updated(), (Ok(again(&transfer)), vec![]));
        assert_suspended(&core);
        // The UDM knows the session, and nobody hears of a new one.
        let ready = set_up(TunnelAddress::V4(address), 1);
        assert_eq!(core.gnb_says(context, ready), (DONE, vec![]));
        assert_tunnel(&core, address);
        core.suspend(context);
        assert_eq!(core.updated(), (DONE, vec![]));
        assert_suspended(&core);
    }
    core.network.run(SECONDS * 300);
    assert_eq!((core.sent(), core.reported()), (vec![], vec![]));
}

/// TS 29.502 §5.2.2.3.2.2, step 3. The phone can try again.
#[test]
fn a_session_stays_if_its_tunnel_does_not_come_back() {
    let (mut core, context, transfer) = suspended();
    core.activate(context);
    assert_eq!(core.updated().0, Ok(again(&transfer)));
    assert_eq!(core.gnb_says(context, gnb_failed()), (DONE, vec![]));
    assert_drops(&core);
    // The phone may try again. The connection ends before the gNB answers.
    core.activate(context);
    assert_eq!(core.updated().0, Ok(again(&transfer)));
    core.suspend(context);
    assert_eq!(core.updated(), (DONE, vec![]));
    assert_suspended(&core);
    core.activate(context);
    assert_eq!(core.updated().0, Ok(again(&transfer)));
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    assert_eq!(core.rules().fars[&FarId(2)].action, ApplyAction::FORW);
}

/// What the gNB says about the new tunnel gets lost. The next packet for the phone starts all over.
#[test]
fn a_session_does_not_wait_forever_for_its_tunnel() {
    let (mut core, context, transfer) = suspended();
    core.activate(context);
    assert_eq!(core.updated().0, Ok(again(&transfer)));
    core.network.after(Duration::ZERO);
    let changes = core.network.after(SECONDS * 59).1;
    assert_eq!(changes, []);
    let changes = core.network.after(SECONDS).1;
    assert_eq!(changes.len(), 1);
    assert_suspended(&core);
    assert_eq!(core.sent(), []);
    // The answer comes after all.
    assert_eq!(core.gnb_says(context, gnb_is_ready()), (DONE, vec![]));
    assert_tunnel(&core, GNB);
}

/// A call for the phone was late, and the AMF had the gNB make another tunnel. The one that the SMF
/// knows is gone.
#[test]
fn what_the_gnb_did_last_counts() {
    let tunnel = |last| set_up(TunnelAddress::V4(Ipv4Addr::new(192, 0, 2, last)), 1);
    let mut core = Core::new();
    let context = core.opened(1);
    assert_eq!(core.gnb_says(context, tunnel(2)), (DONE, vec![]));
    assert_tunnel(&core, Ipv4Addr::new(192, 0, 2, 2));
    assert_eq!(core.gnb_says(context, gnb_failed()), (DONE, vec![]));
    assert_suspended(&core);

    // The UPF is slow.
    core.activate(context);
    core.updated().0.unwrap();
    core.update_from(AMF, context, None, Some(tunnel(3)));
    core.update_from(AMF, context, None, Some(tunnel(4)));
    core.update_from(AMF, context, None, Some(tunnel(5)));
    let answers = core.all_updated();
    assert_eq!(answers.len(), 3);
    assert_eq!(answers.iter().filter(|it| **it == DONE).count(), 2);
    assert_tunnel(&core, Ipv4Addr::new(192, 0, 2, 5));
    core.update_from(AMF, context, None, Some(tunnel(6)));
    core.update_from(AMF, context, None, Some(gnb_failed()));
    assert_eq!(core.all_updated(), [DONE, DONE]);
    assert_suspended(&core);
}

/// The AMF does not wait for the UPF between its requests.
#[test]
fn a_new_tunnel_waits_for_the_end_of_the_old_one() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    core.suspend(context);
    core.activate(context);
    assert_eq!(core.all_updated(), [DONE, Ok(again(&transfer))]);
    assert_suspended(&core);
    core.gnb_says(context, gnb_is_ready()).0.unwrap();

    // TS 29.502 §5.2.2.3.2.2, step 2a: the AMF does not know that there is one.
    core.activate(context);
    assert_eq!(core.all_updated(), [Ok(again(&transfer))]);
    assert_suspended(&core);
    core.gnb_says(context, gnb_is_ready()).0.unwrap();

    // The connection ends at once, or the AMF asks twice. Each question gets one answer.
    let failed = |answer: &Result<Updated, UpdateError>| {
        answer
            .as_ref()
            .is_err_and(|error| error.error == nsmf::Error::SystemFailure)
    };
    core.suspend(context);
    core.activate(context);
    core.activate(context);
    core.suspend(context);
    let answers = core.all_updated();
    assert_eq!(answers.len(), 4);
    assert_eq!(answers.iter().filter(|it| failed(it)).count(), 2);
    assert_eq!(answers.iter().filter(|it| **it == DONE).count(), 2);
    assert_suspended(&core);
}

/// The connection ends and the phone comes back before the UPF has answered about the tunnel
/// to the old gNB.
#[test]
fn a_new_tunnel_waits_for_the_old_one_to_be_set_up() {
    let failed = |answer: &Result<Updated, UpdateError>| {
        let error = answer.as_ref().err().map(|error| error.error);
        error == Some(nsmf::Error::SystemFailure)
    };
    let (mut core, context, transfer) = suspended();
    let address = |last| TunnelAddress::V4(Ipv4Addr::new(192, 0, 2, last));
    for is_lost in [true, false] {
        core.activate(context);
        assert_eq!(core.all_updated(), [Ok(again(&transfer))]);
        core.update_from(AMF, context, None, Some(set_up(address(2), 1)));
        if is_lost {
            core.suspend(context);
        }
        core.activate(context);
        let mut answers = core.all_updated();
        assert_eq!(answers.pop(), Some(Ok(again(&transfer))));
        assert_eq!(answers, vec![DONE; 1 + usize::from(is_lost)]);
        assert_suspended(&core);
        core.gnb_says(context, set_up(address(3), 1)).0.unwrap();
        assert_tunnel(&core, Ipv4Addr::new(192, 0, 2, 3));
    }

    // The new connection ends too, or the AMF asks twice.
    core.activate(context);
    core.all_updated();
    core.update_from(AMF, context, None, Some(set_up(address(2), 1)));
    core.activate(context);
    core.activate(context);
    core.suspend(context);
    let answers = core.all_updated();
    assert_eq!(answers.len(), 4);
    assert_eq!(answers.iter().filter(|it| failed(it)).count(), 2);
    assert_eq!(answers.iter().filter(|it| **it == DONE).count(), 2);
    assert_suspended(&core);
}

/// A session that is not there yet, or not for long.
#[test]
fn a_session_that_the_phone_does_not_have_gets_no_tunnel() {
    let mut core = Core::new();
    let (context, _) = core.offered(1);
    core.activate(context);
    let error = core.updated().0.unwrap_err().error;
    assert_eq!(error, nsmf::Error::SystemFailure);

    let (mut core, context, transfer) = suspended();
    core.activate(context);
    assert_eq!(core.updated().0, Ok(again(&transfer)));
    // The gNB may have it by now, so it has to release it.
    let (answer, _) = core.phone_says(context, CLOSING, ReleaseRequest { cause: None });
    assert!(matches!(answer.unwrap().gnb, Some(ToGnb::Release(_))));
    core.activate(context);
    let error = core.updated().0.unwrap_err().error;
    assert_eq!(error, nsmf::Error::SystemFailure);
}

/// A packet for the phone arrives in the UPF. Returns what the UPF reported.
fn data_arrives(core: &mut Core) -> Vec<upf::Event> {
    let echo = Echo {
        kind: EchoKind::Request,
        source: Ipv4Addr::new(203, 0, 113, 1),
        destination: FIRST,
        identifier: 1,
        sequence: 1,
        data: &[],
    };
    let packet = IpPacket {
        octets: echo.encode().unwrap(),
        stands_for: None,
        departure: None,
    };
    core.network
        .arrive_at_upf(INTERNET, upf::Message::N6(packet));
    core.network.settle().1
}

/// The phone did not answer the call of the AMF.
fn not_reached(core: &mut Core, amf: NodeId, context: SmContextRef) {
    let operation = NotifyTransferFailure { context };
    let id = core.next();
    let request = namf::Message::NotifyTransferFailure(Request { id, operation });
    core.network.arrive_at_smf(amf, request);
}

fn dropped(events: &[upf::Event]) -> usize {
    let is_dropped = |event: &&upf::Event| matches!(event, upf::Event::Dropped { .. });
    events.iter().filter(is_dropped).count()
}

/// TS 23.502 §4.2.3.3, steps 1 to 5.
#[test]
fn a_phone_is_called_for_packets_that_wait() {
    let (mut core, context, first) = suspended();
    let calls = |core: &mut Core| {
        assert_eq!(dropped(&data_arrives(core)), 0);
        let call = core.transfer();
        let N1N2MessageTransfer {
            nas,
            gnb,
            skip_if_idle,
            notify,
            ..
        } = &call.operation;
        assert_eq!((nas, gnb), (&None, &first.operation.gnb));
        assert_eq!((*skip_if_idle, *notify), (false, Some(context)));
        // More packets change nothing.
        assert_eq!(dropped(&data_arrives(core)), 0);
        assert_eq!(core.sent(), []);
        call
    };

    // The phone does not answer, and the next packet makes the AMF call it again.
    let call = calls(&mut core);
    core.answer_transfer(&call, Ok(Transferred::Attempting));
    core.network.run(SECONDS * 20);
    assert_eq!(core.sent(), []);
    not_reached(&mut core, OTHER_AMF, context);
    not_reached(&mut core, AMF, context);
    let answers = core.sent().into_iter().map(|(_, message)| match message {
        Message::Namf(namf::Message::NotifyTransferFailureResponse(answer)) => answer.result,
        other => panic!("unexpected {other:?}"),
    });
    let unknown = Err(namf::Error::ContextNotFound);
    assert_eq!(Vec::from_iter(answers), [unknown, Ok(())]);
    assert_eq!(dropped(&core.network.settle().1), 2);
    assert_suspended(&core);

    // The AMF cannot reach it at all.
    let call = calls(&mut core);
    core.answer_transfer(&call, Err(namf::Error::UeNotReachable));
    assert_eq!(dropped(&core.network.settle().1), 2);

    // It answers.
    let call = calls(&mut core);
    core.answer_transfer(&call, Ok(Transferred::Attempting));
    core.activate(context);
    assert_eq!(core.updated(), (Ok(again(&first)), vec![]));
    assert_eq!(core.gnb_says(context, gnb_is_ready()), (DONE, vec![]));
    assert_eq!(dropped(&core.network.settle().1), 0);
    // This comes too late.
    not_reached(&mut core, AMF, context);
    core.sent();
    assert_tunnel(&core, GNB);
}

/// The phone came back and sleeps again, and other packets wait for it.
#[test]
fn a_late_word_that_a_phone_does_not_answer_drops_nothing() {
    let (mut core, context, _) = suspended();
    core.last += 100;
    core.activate(context);
    core.updated().0.unwrap();
    core.suspend(context);
    core.updated().0.unwrap();
    data_arrives(&mut core);
    core.transfer();
    core.last -= 50;
    not_reached(&mut core, AMF, context);
    let (_, sent) = core.sent_one();
    let Message::Namf(namf::Message::NotifyTransferFailureResponse(answer)) = sent else {
        panic!("{sent:?}");
    };
    assert_eq!(answer.result, Err(namf::Error::TimedOutRequest));
    assert_eq!(dropped(&core.network.settle().1), 0);
}

/// Step 4a: the phone has a connection, only not for this session.
#[test]
fn a_connected_phone_gets_its_user_plane_at_once() {
    let (mut core, context, _) = suspended();
    data_arrives(&mut core);
    let call = core.transfer();
    core.answer_transfer(&call, Ok(Transferred::Initiated));
    assert_eq!(core.gnb_says(context, gnb_is_ready()), (DONE, vec![]));
    assert_tunnel(&core, GNB);
}

#[test]
fn the_amf_is_asked_again_when_it_has_no_time() {
    for error in [
        namf::Error::RegistrationOngoing,
        namf::Error::AlreadyPaging,
        namf::Error::InsufficientResources,
    ] {
        let (mut core, context, _) = suspended();
        data_arrives(&mut core);
        for _ in 0..3 {
            let call = core.transfer();
            core.answer_transfer(&call, Err(error));
            assert_eq!(core.sent(), []);
            core.network.run(SECONDS * 2);
        }
        // The phone comes back by itself before the next try.
        let call = core.transfer();
        core.answer_transfer(&call, Err(error));
        core.activate(context);
        assert!(core.updated().0.is_ok());
        core.network.run(SECONDS * 10);
        assert_eq!(core.sent(), []);
    }
}

/// The connection ends before the gNB has the session, so the first packet still waits.
#[test]
fn a_phone_that_is_lost_again_is_called_again() {
    let (mut core, context, _) = suspended();
    data_arrives(&mut core);
    let call = core.transfer();
    core.answer_transfer(&call, Ok(Transferred::Attempting));
    core.activate(context);
    assert!(core.updated().0.is_ok());
    core.suspend(context);
    let (answer, sent) = core.updated();
    assert_eq!((answer, sent.len()), (DONE, 1));
    transfer_in(sent[0].clone());
    // The call goes on for the packets that come now.
    data_arrives(&mut core);
    assert_eq!(core.sent(), []);
}

/// The UPF reports packets before the SMF knows that it keeps them.
#[test]
fn a_report_that_comes_too_early_is_not_forgotten() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.network.fate = common::lose_first(common::MODIFICATION + 1, 1);
    core.suspend(context);
    assert_eq!(core.sent(), []);
    data_arrives(&mut core);
    core.network.run(SECONDS * 10);
    let (answer, sent) = core.updated();
    assert_eq!((answer, sent.len()), (DONE, 1));
    transfer_in(sent[0].clone());
}

/// The request to the AMF or a word of it can get lost.
#[test]
fn the_amf_is_asked_again_when_it_does_not_answer() {
    let (mut core, context, _) = suspended();
    data_arrives(&mut core);
    let first = core.transfer();
    core.network.run(SECONDS * 30);
    let second = core.transfer();
    // The first answer comes late, and says nothing about the second request.
    core.answer_transfer(&first, Err(namf::Error::UeNotReachable));
    assert_suspended(&core);
    core.answer_transfer(&second, Ok(Transferred::Attempting));
    core.network.run(SECONDS * 30);
    core.transfer();

    // Only the answer is lost.
    not_reached(&mut core, AMF, context);
    core.sent();
    assert_eq!(dropped(&core.network.settle().1), 1);
    core.network.run(SECONDS * 60);
    assert_eq!(core.sent(), []);
    data_arrives(&mut core);
    core.transfer();
}

/// Step 4a, but the gNB is quicker than the answer of the AMF, or the answer is lost.
#[test]
fn a_gnb_can_answer_before_the_amf() {
    let (mut core, context, _) = suspended();
    data_arrives(&mut core);
    let call = core.transfer();
    assert_eq!(core.gnb_says(context, gnb_is_ready()), (DONE, vec![]));
    core.answer_transfer(&call, Ok(Transferred::Initiated));
    core.network.run(SECONDS * 60);
    assert_eq!(core.sent(), []);
    assert_eq!(dropped(&core.network.settle().1), 0);
    assert_tunnel(&core, GNB);
}

/// The phone is back and gone again before the AMF has answered the call.
#[test]
fn a_late_answer_to_a_call_does_not_count_for_the_next_one() {
    for gnb_answers in [true, false] {
        let (mut core, context, _) = suspended();
        data_arrives(&mut core);
        let first = core.transfer();
        if gnb_answers {
            assert_eq!(core.gnb_says(context, gnb_is_ready()), (DONE, vec![]));
        } else {
            core.activate(context);
            assert!(core.updated().0.is_ok());
            assert_eq!(core.gnb_says(context, gnb_is_ready()), (DONE, vec![]));
        }
        core.suspend(context);
        assert_eq!(core.updated(), (DONE, vec![]));
        core.answer_transfer(&first, Ok(Transferred::Initiated));
        assert_suspended(&core);
        data_arrives(&mut core);
        core.transfer();
    }
}

/// Otherwise the gNB would be asked again and again.
#[test]
fn packets_are_lost_if_the_gnb_does_not_take_the_session() {
    for is_answered in [true, false] {
        let (mut core, context, _) = suspended();
        let mut tries = 0;
        // The AMF hears of them less and less often. The last one is after a gNB took the session.
        for wait in [10, 20, 40, 60, 60, 10] {
            let wait = SECONDS * wait;
            assert_eq!(dropped(&data_arrives(&mut core)), 0);
            let call = core.transfer();
            if is_answered {
                core.answer_transfer(&call, Ok(Transferred::Initiated));
            }
            assert_eq!(core.gnb_says(context, gnb_failed()), (DONE, vec![]));
            assert_eq!(dropped(&core.network.settle().1), 1);
            core.network
                .run(wait.checked_sub(Duration::from_millis(1)).unwrap());
            assert_drops(&core);
            assert_eq!(dropped(&data_arrives(&mut core)), 1);
            core.network.run(Duration::from_millis(1));
            core.network.settle();
            assert_suspended(&core);
            assert_eq!(core.sent(), []);
            tries += 1;
            if tries == 5 {
                core.activate(context);
                core.updated().0.unwrap();
                core.gnb_says(context, gnb_is_ready()).0.unwrap();
                core.suspend(context);
                core.updated().0.unwrap();
            }
        }
    }
}

/// The AMF says when the phone is at another gNB, which may do better.
#[test]
fn packets_can_come_again_as_soon_as_the_phone_is_elsewhere() {
    let moved = |core: &mut Core, context| {
        let operation = UpdateSmContext {
            context,
            nas: None,
            gnb: None,
            user_plane: None,
            handover: None,
            location: GnbId::new(2, 24).ok(),
            release: None,
            after: None,
        };
        core.send_update(AMF, operation);
    };
    let (mut core, context, _) = suspended();
    for is_early in [false, false, true] {
        core.activate(context);
        core.updated().0.unwrap();
        core.update_from(AMF, context, None, Some(gnb_failed()));
        if !is_early {
            core.network.settle();
            assert_drops(&core);
        }
        moved(&mut core, context);
        core.network.settle();
        assert_suspended(&core);
        core.sent();
    }
    data_arrives(&mut core);
    core.transfer();
    // The next wait is a first one again.
    core.gnb_says(context, gnb_failed()).0.unwrap();
    core.network.run(SECONDS * 9);
    assert_drops(&core);
    core.network.run(SECONDS);
    core.network.settle();
    assert_suspended(&core);
    // It changes nothing for packets that wait, and for a session that the phone already wants back.
    data_arrives(&mut core);
    core.transfer();
    moved(&mut core, context);
    assert_eq!(core.updated(), (DONE, vec![]));
    core.gnb_says(context, gnb_failed()).0.unwrap();
    assert_drops(&core);
    core.activate(context);
    core.updated().0.unwrap();
    moved(&mut core, context);
    assert_eq!(core.updated(), (DONE, vec![]));
    assert_drops(&core);
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    moved(&mut core, context);
    assert_eq!(core.updated(), (DONE, vec![]));
    assert_eq!(core.rules().fars[&FarId(2)].action, ApplyAction::FORW);
}

/// The phone was going to another gNB, which can take the session at once. Or the gNB still had the
/// session, and the AMF has it let go of that one before the next try.
#[test]
fn packets_can_come_again_at_once_if_the_next_try_can_work() {
    for cause in [
        CauseRadioNetwork::XnHandoverTriggered,
        CauseRadioNetwork::MultiplePduSessionIdInstances,
    ] {
        let (mut core, context, _) = suspended();
        core.activate(context);
        core.updated().0.unwrap();
        let failure = SetupFailureTransfer {
            cause: Cause::RadioNetwork(cause),
            diagnostics: None,
        };
        let failure = FromGnb::NotSetUp(failure.encode().unwrap());
        core.gnb_says(context, failure).0.unwrap();
        assert_suspended(&core);
        data_arrives(&mut core);
        assert_eq!(core.transfer().operation.notify, Some(context));
    }
}

/// The phone itself may ask while the UPF drops packets for it. The end of that time then changes nothing.
#[test]
fn a_phone_can_come_back_while_its_packets_are_dropped() {
    let (mut core, context, _) = suspended();
    core.activate(context);
    core.updated().0.unwrap();
    core.gnb_says(context, gnb_failed()).0.unwrap();
    assert_drops(&core);
    core.activate(context);
    core.updated().0.unwrap();
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    core.network.run(SECONDS * 60);
    assert_eq!(core.rules().fars[&FarId(2)].action, ApplyAction::FORW);
}

/// The UDM is asked at the same time whether the session can stay, and its answer counts too.
#[test]
fn the_answer_of_the_udm_is_not_forgotten() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    let (_, sent) = core.gnb_says(context, gnb_is_ready());
    let [Message::Nudm(nudm::Message::RegisterSmf(request))] = &sent[..] else {
        panic!("{sent:?}");
    };
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    data_arrives(&mut core);
    assert_eq!(core.transfer().operation.notify, Some(context));
    let refused = Err(nudm::Error::UserNotFound);
    let answer = nudm::Message::RegisterSmfResponse(request.respond(refused));
    core.network.arrive_at_smf(UDM, answer);
    // The phone has to release it, and no gNB has it.
    let N1N2MessageTransfer { nas, gnb, .. } = core.transfer().operation;
    assert_eq!((nas.is_some(), gnb), (true, None));
}

/// What the old gNB says about a session that has to move.
fn wants_to_move() -> FromGnb {
    let transfer = HandoverRequiredTransfer::default().encode().unwrap();
    FromGnb::HandoverRequired(transfer)
}

/// The new gNB takes the session, and has a tunnel for this flow.
fn takes_over(flow: u8) -> FromGnb {
    let accepted = HandoverAcceptedTransfer {
        protected: None,
        downlink: ngap::Tunnel {
            address: TunnelAddress::V4(NEW_GNB),
            teid: Teid(78),
        },
        forwarding: None,
        flows: vec![FlowToMove {
            id: Qfi::new(flow).unwrap(),
            is_forwarded: false,
        }],
        failed_flows: vec![],
        bearers: vec![],
    };
    FromGnb::HandoverAccepted(accepted.encode().unwrap())
}

/// Where the UPF sends packets for the phone.
fn gnb_of_upf(core: &Core) -> Option<Ipv4Addr> {
    let far = &core.rules().fars[&FarId(2)];
    let tunnel = far.forwarding.as_ref()?.outer_header.as_ref()?.0;
    assert_eq!(far.action, ApplyAction::FORW);
    tunnel.addresses.v4()
}

/// The tunnels to gNBs of which the UPF said since the last time that nothing more comes there.
fn ended_tunnels(core: &mut Core) -> Vec<Teid> {
    let sent = std::mem::take(&mut core.network.user_traffic);
    let ended = sent.into_iter().map(|(_, message)| {
        let upf::Message::N3(TunnelDatagram { octets, .. }) = message else {
            panic!("{message:?}");
        };
        let packet = gtpu::Packet::decode(&octets).unwrap();
        assert_eq!(packet.message, gtpu::Message::EndMarker);
        packet.teid
    });
    ended.collect()
}

/// The session cannot move, and the old gNB is told so.
#[track_caller]
fn assert_not_moved(answer: Result<Updated, UpdateError>, why: nsmf::Error) {
    let UpdateError {
        error, nas, gnb, ..
    } = answer.unwrap_err();
    assert_eq!((error, nas), (why, None));
    let Some(ToGnb::DoNotHandOver(transfer)) = gnb else {
        panic!("{gnb:?}");
    };
    HandoverRefusedTransfer::decode(&transfer.0).unwrap();
}

/// TS 23.502 §4.9.1.3.
#[test]
fn the_tunnel_moves_when_the_phone_is_at_the_new_gnb() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.gnb_says(context, gnb_is_ready()).0.unwrap();

    let answer = core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()));
    assert_eq!(answer, Ok(again(&transfer)));
    let answer = core.hand_over(context, HandoverState::Prepared, Some(takes_over(1)));
    let Ok(Updated {
        nas: None,
        gnb: Some(ToGnb::HandOver(command)),
    }) = answer
    else {
        panic!("{answer:?}");
    };
    let command = HandoverCommandTransfer::decode(&command.0).unwrap();
    assert_eq!(command, HandoverCommandTransfer::default());
    assert_eq!(gnb_of_upf(&core), Some(GNB));
    assert_eq!(ended_tunnels(&mut core), []);

    let answer = core.hand_over(context, HandoverState::Completed, None);
    assert_eq!(answer, DONE);
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    assert_eq!(ended_tunnels(&mut core), [AT_GNB]);

    // It is over, so it cannot be completed again.
    let answer = core.hand_over(context, HandoverState::Completed, None);
    assert_eq!(answer.unwrap_err().error, nsmf::Error::SystemFailure);
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
}

/// TS 29.502 §5.2.2.3.4.2, step 4b, and §5.2.2.3.4.4. The session stays where it is, and can move
/// later.
#[test]
fn a_handover_that_ends_early_changes_nothing() {
    let mut core = Core::new();
    let context = core.opened(1);
    let refused = || Some(FromGnb::HandoverRefused(Transfer(vec![])));
    let garbage = || Some(FromGnb::HandoverAccepted(Transfer(vec![])));
    for (answer, why) in [
        (refused(), nsmf::Error::HandoverRefused),
        (garbage(), nsmf::Error::N2SmError),
        // The session has another flow.
        (Some(takes_over(2)), nsmf::Error::N2SmError),
    ] {
        core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
            .unwrap();
        let answer = core.hand_over(context, HandoverState::Prepared, answer);
        assert_not_moved(answer, why);
        let answer = core.hand_over(context, HandoverState::Completed, None);
        assert_eq!(answer.unwrap_err().error, nsmf::Error::SystemFailure);
    }
    core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
        .unwrap();
    core.hand_over(context, HandoverState::Prepared, Some(takes_over(1)))
        .unwrap();
    let answer = core.hand_over(context, HandoverState::Cancelled, None);
    assert_eq!(answer, DONE);
    core.hand_over(context, HandoverState::Completed, None)
        .unwrap_err();
    assert_eq!(gnb_of_upf(&core), Some(GNB));
}

/// TS 29.502 §5.2.2.3.4.2, step 2b: after an error, there is no handover any more, also not the
/// one from before.
#[test]
fn an_error_ends_a_handover() {
    let mut core = Core::new();
    let context = core.opened(1);
    let garbage = Some(FromGnb::HandoverRequired(Transfer(vec![])));
    for (state, said) in [
        (HandoverState::Preparing, garbage),
        (HandoverState::Preparing, None),
        (HandoverState::Prepared, Some(wants_to_move())),
        (HandoverState::Prepared, Some(takes_over(1))),
        (HandoverState::Completed, Some(takes_over(1))),
        (HandoverState::Cancelled, Some(takes_over(1))),
    ] {
        core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
            .unwrap();
        core.hand_over(context, HandoverState::Prepared, Some(takes_over(1)))
            .unwrap();
        core.hand_over(context, state, said).unwrap_err();
        core.hand_over(context, HandoverState::Completed, None)
            .unwrap_err();
        assert_eq!(gnb_of_upf(&core), Some(GNB), "{state:?}");
    }
}

/// Only a session with a tunnel can move, and what comes out of order is refused.
#[test]
fn a_session_without_a_tunnel_does_not_move() {
    let (mut core, context, _) = suspended();
    let answer = core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()));
    assert_not_moved(answer, nsmf::Error::SystemFailure);
    let answer = core.hand_over(context, HandoverState::Prepared, Some(takes_over(1)));
    assert_not_moved(answer, nsmf::Error::SystemFailure);
    let garbage = Some(FromGnb::HandoverRequired(Transfer(vec![])));
    let answer = core.hand_over(context, HandoverState::Preparing, garbage);
    assert_not_moved(answer, nsmf::Error::N2SmError);
    // Without a state, or with one that does not fit.
    let (answer, _) = core.gnb_says(context, wants_to_move());
    assert_eq!(answer.unwrap_err().error, nsmf::Error::SystemFailure);
    let answer = core.hand_over(context, HandoverState::Completed, Some(takes_over(1)));
    assert_eq!(answer.unwrap_err().error, nsmf::Error::N2SmError);
    // The AMF does not join it with what the phone says.
    let operation = UpdateSmContext {
        context,
        nas: Some(message(None, ReleaseRequest { cause: None })),
        gnb: None,
        user_plane: None,
        handover: Some(HandoverState::Cancelled),
        location: None,
        release: None,
        after: None,
    };
    core.send_update(AMF, operation);
    let error = core.updated().0.unwrap_err().error;
    assert_eq!(error, nsmf::Error::N2SmError);
    assert_suspended(&core);
}

/// The gNB wants to move the phone while the SMF waits for something else about the session. That
/// ends after the same time as without the wish.
#[test]
fn a_refused_handover_stops_no_other_procedure() {
    let being_set_up = || {
        let mut core = Core::new();
        let (context, transfer) = core.offered(1);
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        (core, context)
    };
    let being_released = || {
        let mut core = Core::new();
        let context = core.opened(1);
        core.command(SmCause::RegularDeactivation);
        core.sent();
        (core, context)
    };
    let being_activated = || {
        let (mut core, context, _) = suspended();
        core.activate(context);
        core.updated().0.unwrap();
        (core, context)
    };
    for prepare in [being_set_up, being_released, being_activated] {
        let end = |wants_handover: bool| {
            let (mut core, context) = prepare();
            core.reported();
            if wants_handover {
                let answer =
                    core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()));
                assert_not_moved(answer, nsmf::Error::SystemFailure);
            }
            core.network.run(SECONDS * 1000);
            // If the phone is still there, it can be called again.
            data_arrives(&mut core);
            (core.sent().len(), core.reported())
        };
        let undisturbed = end(false);
        assert_ne!(undisturbed, (0, vec![]));
        assert_eq!(end(true), undisturbed);
    }
}

/// The phone loses its connection in the middle of it. A tunnel that was prepared does not count
/// for the next connection.
#[test]
fn a_lost_connection_ends_a_handover() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
        .unwrap();
    core.hand_over(context, HandoverState::Prepared, Some(takes_over(1)))
        .unwrap();
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    assert_suspended(&core);
    core.activate(context);
    assert_eq!(core.updated().0, Ok(again(&transfer)));
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    core.hand_over(context, HandoverState::Completed, None)
        .unwrap_err();
    assert_eq!(gnb_of_upf(&core), Some(GNB));
}

// The new gNB can also want the packets that the phone left behind (TS 23.502 §4.9.1.3.2).

/// The tunnel of the new gNB for them.
const LEFT_BEHIND: Teid = Teid(79);
const NOT_FORWARDED: HandoverCommandTransfer = HandoverCommandTransfer {
    forwarding: None,
    flows: vec![],
    bearers: vec![],
};

fn flow(number: u8) -> Qfi {
    Qfi::new(number).unwrap()
}

/// Takes the session with its flow, and wants the packets of these flows in this tunnel.
fn wants_packets(address: TunnelAddress, flows: &[u8]) -> FromGnb {
    let taken = |id| FlowToMove {
        id: flow(id),
        is_forwarded: flows.contains(&id),
    };
    let accepted = HandoverAcceptedTransfer {
        protected: None,
        downlink: ngap::Tunnel {
            address: TunnelAddress::V4(NEW_GNB),
            teid: Teid(78),
        },
        forwarding: Some(ngap::Tunnel {
            address,
            teid: LEFT_BEHIND,
        }),
        flows: vec![taken(1)],
        failed_flows: vec![],
        bearers: vec![],
    };
    FromGnb::HandoverAccepted(accepted.encode().unwrap())
}

fn wants_all() -> FromGnb {
    wants_packets(TunnelAddress::V4(NEW_GNB), &[1])
}

/// What the old gNB is told.
#[track_caller]
fn commanded(answer: Result<Updated, UpdateError>) -> HandoverCommandTransfer {
    let Ok(Updated {
        nas: None,
        gnb: Some(ToGnb::HandOver(command)),
    }) = answer
    else {
        panic!("{answer:?}");
    };
    HandoverCommandTransfer::decode(&command.0).unwrap()
}

/// The tunnel between the gNBs through the UPF, and where its packets go.
fn relay_of_upf(core: &Core) -> Option<(Teid, pfcp::Tunnel)> {
    let rules = core.rules();
    let pdr = rules.pdrs.get(&PdrId(3));
    let far = rules.fars.get(&FarId(3));
    assert_eq!(pdr.is_some(), far.is_some());
    let tunnel = far?.forwarding.as_ref()?.outer_header.as_ref()?.0;
    let Some(LocalTunnel::Given(here)) = pdr?.detection.tunnel else {
        panic!("{pdr:?}");
    };
    Some((here.teid, tunnel))
}

impl Core {
    /// Why packets were not forwarded, since the last look.
    fn not_forwarded(&mut self) -> Vec<NotForwarded> {
        let events = std::mem::take(&mut self.network.smf_events);
        let reasons = events.into_iter().filter_map(|event| match event {
            smf::Event::NotForwarded { reason, .. } => Some(reason),
            _ => None,
        });
        reasons.collect()
    }

    /// The old gNB wants to hand the phone over, and the new one says this. The answer to that can
    /// have to wait for the UPF.
    fn prepare(&mut self, context: SmContextRef, said: FromGnb) {
        self.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
            .unwrap();
        self.say_in_handover(context, HandoverState::Prepared, Some(said));
    }

    fn say_in_handover(&mut self, context: SmContextRef, to: HandoverState, gnb: Option<FromGnb>) {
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
        self.send_update(AMF, operation);
    }
}

#[test]
fn packets_that_were_left_behind_go_through_the_upf() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.prepare(context, wants_all());
    let command = commanded(core.updated().0);
    let (teid, there) = relay_of_upf(&core).unwrap();
    assert_eq!(
        (there.addresses.v4(), there.teid),
        (Some(NEW_GNB), LEFT_BEHIND)
    );
    let expected = HandoverCommandTransfer {
        forwarding: Some(ngap::Tunnel {
            address: TunnelAddress::V4(Ipv4Addr::new(192, 0, 2, 5)),
            teid,
        }),
        flows: vec![flow(1)],
        bearers: vec![],
    };
    assert_eq!(command, expected);
    assert_eq!(gnb_of_upf(&core), Some(GNB));

    let answer = core.hand_over(context, HandoverState::Completed, None);
    assert_eq!(answer, DONE);
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    core.network.run(SECONDS * 29);
    assert_eq!(relay_of_upf(&core), Some((teid, there)));
    core.network.run(SECONDS);
    assert_eq!(relay_of_upf(&core), None);
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    core.network.run(SECONDS * 300);
    assert_eq!(core.sent(), []);
    assert_eq!(core.not_forwarded(), []);
}

/// TS 38.413 §9.3.4.14: the old gNB can say that it reaches the new one.
#[test]
fn gnbs_that_reach_each_other_do_without_the_upf() {
    let mut core = Core::new();
    let context = core.opened(1);
    let transfer = HandoverRequiredTransfer {
        has_direct_path: true,
    };
    let required = FromGnb::HandoverRequired(transfer.encode().unwrap());
    core.hand_over(context, HandoverState::Preparing, Some(required))
        .unwrap();
    let answer = core.hand_over(context, HandoverState::Prepared, Some(wants_all()));
    let expected = HandoverCommandTransfer {
        forwarding: Some(ngap::Tunnel {
            address: TunnelAddress::V4(NEW_GNB),
            teid: LEFT_BEHIND,
        }),
        flows: vec![flow(1)],
        bearers: vec![],
    };
    assert_eq!(commanded(answer), expected);
    assert_eq!(relay_of_upf(&core), None);
}

/// A radio bearer can have a tunnel of its own (TS 38.413 §9.3.1.77), also if no flow has one.
#[test]
fn tunnels_of_bearers_are_only_for_gnbs_that_reach_each_other() {
    for has_direct_path in [true, false] {
        let mut core = Core::new();
        let context = core.opened(1);
        let transfer = HandoverRequiredTransfer { has_direct_path };
        let required = FromGnb::HandoverRequired(transfer.encode().unwrap());
        core.hand_over(context, HandoverState::Preparing, Some(required))
            .unwrap();
        let FromGnb::HandoverAccepted(transfer) = takes_over(1) else {
            panic!("the new gNB takes the session");
        };
        let mut accepted = HandoverAcceptedTransfer::decode(&transfer.0).unwrap();
        accepted.bearers = vec![BearerForwarding {
            id: 1.try_into().unwrap(),
            downlink: Some(accepted.downlink),
            uplink: None,
        }];
        let said = FromGnb::HandoverAccepted(accepted.encode().unwrap());
        let answer = core.hand_over(context, HandoverState::Prepared, Some(said));
        let expected = HandoverCommandTransfer {
            bearers: if has_direct_path {
                accepted.bearers
            } else {
                vec![]
            },
            ..NOT_FORWARDED
        };
        assert_eq!(commanded(answer), expected);
    }
}

/// The new gNB names no flow or an address that the UPF cannot use.
#[test]
fn a_phone_moves_without_its_packets_if_need_be() {
    let v6 = TunnelAddress::V6(std::net::Ipv6Addr::LOCALHOST);
    for (said, reported) in [
        (wants_packets(TunnelAddress::V4(NEW_GNB), &[]), &[][..]),
        (wants_packets(v6, &[]), &[]),
        (wants_packets(v6, &[1]), &[NotForwarded::Unusable]),
    ] {
        let mut core = Core::new();
        let context = core.opened(1);
        core.prepare(context, said);
        assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
        assert_eq!(core.not_forwarded(), reported);
        assert_eq!(relay_of_upf(&core), None);
        let answer = core.hand_over(context, HandoverState::Completed, None);
        assert_eq!(answer, DONE);
        assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    }
}

#[test]
fn a_upf_can_refuse_to_pass_packets_on() {
    let mut core = Core::new();
    let context = core.opened(1);
    let caught = core.catch(common::MODIFICATION);
    core.prepare(context, wants_all());
    core.upf_refuses(&caught, pfcp::Cause::RequestRejected);
    assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
    assert_eq!(core.not_forwarded(), [NotForwarded::Refused]);
    // The session works on.
    let answer = core.hand_over(context, HandoverState::Completed, None);
    assert_eq!(answer, DONE);
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    core.network.run(SECONDS * 300);
    assert_eq!(core.sent(), []);
}

/// It says that it has made the tunnel, but not where.
#[test]
fn a_tunnel_without_an_address_is_reported() {
    let mut core = Core::new();
    let context = core.opened(1);
    let caught = core.catch(common::MODIFICATION);
    core.prepare(context, wants_all());
    core.upf_refuses(&caught, pfcp::Cause::RequestAccepted);
    assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
    assert_eq!(core.not_forwarded(), [NotForwarded::Unusable]);
}

/// It changes nothing then (TS 29.244 §6.3.3.3), so the tunnel from before is still there.
#[test]
fn a_upf_can_refuse_to_replace_or_remove_the_tunnel() {
    let refusal = pfcp::Cause::RequestRejected;
    let mut core = Core::new();
    let context = core.opened(1);
    core.prepare(context, wants_all());
    core.updated().0.unwrap();
    let first = relay_of_upf(&core);
    assert!(first.is_some());
    // The next handover does without.
    let caught = core.catch(common::MODIFICATION);
    core.prepare(context, wants_all());
    core.upf_refuses(&caught, refusal);
    assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
    assert_eq!(relay_of_upf(&core), first);
    // The SMF has not forgotten it, and tries again if that is refused too.
    let caught = core.catch(common::MODIFICATION);
    core.network.run(SECONDS * 30);
    core.upf_refuses(&caught, refusal);
    core.network.fate = Box::new(deliver);
    assert_eq!(relay_of_upf(&core), first);
    core.network.run(SECONDS * 31);
    assert_eq!(relay_of_upf(&core), None);
    core.prepare(context, wants_all());
    assert_ne!(commanded(core.updated().0), NOT_FORWARDED);
}

/// The other gNB must not be able to send as the phone for longer than needed.
#[test]
fn the_tunnel_goes_when_the_phone_stays() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.prepare(context, wants_all());
    core.updated().0.unwrap();
    let answer = core.hand_over(context, HandoverState::Cancelled, None);
    assert_eq!(answer, DONE);
    assert_eq!(relay_of_upf(&core), None);

    // Also if the UPF had not made it yet. The AMF gets both answers.
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    core.prepare(context, wants_all());
    core.say_in_handover(context, HandoverState::Cancelled, None);
    let answers = core.all_updated();
    assert_eq!(answers.len(), 2);
    assert_eq!(commanded(answers[0].clone()), NOT_FORWARDED);
    assert_eq!(answers[1], DONE);
    core.network.run(SECONDS);
    assert_eq!(relay_of_upf(&core), None);
    assert_eq!(core.sent(), []);

    // One of a handover that worked stays when the next one makes none and is cancelled.
    core.prepare(context, wants_all());
    core.updated().0.unwrap();
    core.hand_over(context, HandoverState::Completed, None)
        .unwrap();
    for said in [None, Some(takes_over(1))] {
        core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
            .unwrap();
        if said.is_some() {
            core.hand_over(context, HandoverState::Prepared, said)
                .unwrap();
        }
        core.hand_over(context, HandoverState::Cancelled, None)
            .unwrap();
    }
    core.network.run(SECONDS * 29);
    assert!(relay_of_upf(&core).is_some());
    core.network.run(SECONDS * 2);
    assert_eq!(relay_of_upf(&core), None);
}

/// Our AMF gives a handover up after a second without an answer.
#[test]
fn a_slow_upf_does_not_stop_a_handover() {
    const LATE: Duration = Duration::from_millis(1200);
    let mut core = Core::new();
    let context = core.opened(1);
    core.network.fate = Box::new(|_, octets| {
        let is_late = octets[1] == common::MODIFICATION;
        vec![if is_late { LATE } else { Duration::ZERO }]
    });
    core.prepare(context, wants_all());
    core.network.run(Duration::from_millis(699));
    assert_eq!(core.sent(), []);
    core.network.run(Duration::from_millis(1));
    assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
    assert_eq!(core.not_forwarded(), [NotForwarded::TooSlow]);
    core.say_in_handover(context, HandoverState::Completed, None);
    // The tunnel comes too late and goes at once.
    core.network.run(Duration::from_millis(500));
    assert!(relay_of_upf(&core).is_some());
    assert_eq!(gnb_of_upf(&core), Some(GNB));
    core.network.run(LATE);
    assert_eq!(relay_of_upf(&core), None);
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    assert_eq!(core.updated().0, DONE);

    // The same with one from before, which the UPF does not replace.
    core.network.fate = Box::new(deliver);
    core.network.run(SECONDS * 5);
    core.prepare(context, wants_all());
    core.updated().0.unwrap();
    let caught = core.catch(common::MODIFICATION);
    core.prepare(context, wants_all());
    core.network.run(Duration::from_millis(700));
    assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
    assert!(relay_of_upf(&core).is_some());
    core.network.fate = Box::new(deliver);
    core.upf_refuses(&caught, pfcp::Cause::RequestRejected);
    core.network.run(Duration::ZERO);
    assert_eq!(relay_of_upf(&core), None);
}

/// It has one tunnel for each session, and one request about it at a time.
#[test]
fn a_handover_does_not_wait_while_the_upf_works_on_the_last_tunnel() {
    let mut core = Core::new();
    let context = core.opened(1);
    let _caught = core.catch(common::MODIFICATION);
    core.prepare(context, wants_all());
    core.network.run(Duration::from_millis(700));
    assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
    core.not_forwarded();
    core.prepare(context, wants_all());
    assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
    assert_eq!(core.not_forwarded(), [NotForwarded::Busy]);

    let mut core = Core::new();
    let context = core.opened(1);
    core.prepare(context, wants_all());
    core.updated().0.unwrap();
    let _caught = core.catch(common::MODIFICATION);
    core.hand_over(context, HandoverState::Cancelled, None)
        .unwrap();
    core.prepare(context, wants_all());
    assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
    assert_eq!(core.not_forwarded(), [NotForwarded::Busy]);
}

/// TS 29.244 §6.4: the UPF can get several requests at once.
#[test]
fn nothing_else_waits_for_the_tunnel() {
    // The phone arrives, which the AMF would only say in this order after a fault.
    let mut core = Core::new();
    let context = core.opened(1);
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    core.prepare(context, wants_all());
    assert_eq!(core.sent(), []);
    let answer = core.hand_over(context, HandoverState::Completed, None);
    assert_eq!(answer, DONE);
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    assert_eq!(relay_of_upf(&core), None);
    core.network.run(SECONDS);
    assert_ne!(commanded(core.all_updated().remove(0)), NOT_FORWARDED);
    assert!(relay_of_upf(&core).is_some());

    // The connection ends in the same moment.
    let mut core = Core::new();
    let context = core.opened(1);
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    core.prepare(context, wants_all());
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    assert_suspended(&core);
    core.network.run(SECONDS);
    assert_ne!(commanded(core.all_updated().remove(0)), NOT_FORWARDED);
    assert_suspended(&core);

    // And while the tunnel goes.
    let mut core = Core::new();
    let context = core.opened(1);
    core.prepare(context, wants_all());
    core.updated().0.unwrap();
    core.hand_over(context, HandoverState::Completed, None)
        .unwrap();
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    core.network.run(SECONDS * 30);
    assert!(relay_of_upf(&core).is_some());
    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    assert_suspended(&core);
    core.network.run(SECONDS);
    assert_eq!(relay_of_upf(&core), None);
}

/// Nor does the tunnel wait for something else.
#[test]
fn the_tunnel_goes_while_the_upf_changes_something_else() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.prepare(context, wants_all());
    core.updated().0.unwrap();
    core.hand_over(context, HandoverState::Completed, None)
        .unwrap();
    core.network.run(Duration::from_millis(29_900));
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    core.suspend(context);
    core.network.run(Duration::from_millis(200));
    assert_eq!(core.sent(), []);
    assert_eq!(relay_of_upf(&core), None);
    core.network.run(SECONDS);
    assert_eq!(core.updated().0, DONE);
    assert_suspended(&core);
}

/// The answer about the tunnel can be the first sign that a UPF knows nothing of a session.
#[test]
fn a_upf_can_forget_a_session_before_it_makes_the_tunnel() {
    for is_released in [false, true] {
        let mut core = Core::new();
        let context = core.opened(1);
        let caught = core.catch(common::MODIFICATION);
        core.prepare(context, wants_all());
        core.network.run(Duration::ZERO);
        let about_tunnel = RefCell::new(caught.borrow().clone());
        if is_released {
            // The deletion waits for the change that is under way.
            core.suspend(context);
            core.release(context);
        }
        core.upf_refuses(&about_tunnel, pfcp::Cause::SessionContextNotFound);
        assert_eq!(core.network.sessions_of_smf(), []);
        let events = core.network.smf_events;
        let is_lost = events
            .iter()
            .any(|event| matches!(event, smf::Event::SessionLost(_)));
        assert_eq!(is_lost, !is_released, "{events:?}");
    }
}

/// A UPF that forgot the SMF gets a new association.
#[test]
fn a_upf_can_forget_the_smf_before_it_makes_the_tunnel() {
    let mut core = Core::new();
    let context = core.opened(1);
    let caught = core.catch(common::MODIFICATION);
    core.prepare(context, wants_all());
    core.upf_refuses(&caught, pfcp::Cause::NoEstablishedPfcpAssociation);
    assert_eq!(core.network.sessions_of_smf(), []);
}

#[test]
fn the_next_handover_replaces_the_tunnel() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.prepare(context, wants_all());
    core.updated().0.unwrap();
    let (first, _) = relay_of_upf(&core).unwrap();
    core.hand_over(context, HandoverState::Completed, None)
        .unwrap();
    core.network.run(SECONDS * 20);
    core.prepare(context, wants_all());
    let command = commanded(core.updated().0);
    let (second, _) = relay_of_upf(&core).unwrap();
    assert_ne!(first, second);
    assert_eq!(command.forwarding.unwrap().teid, second);
    // It has its own time.
    core.network.run(SECONDS * 29);
    assert!(relay_of_upf(&core).is_some());
    core.network.run(SECONDS);
    assert_eq!(relay_of_upf(&core), None);

    // While the UPF still makes or removes one, the next handover does without.
    core.prepare(context, wants_all());
    core.updated().0.unwrap();
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    core.network.run(SECONDS * 30);
    core.prepare(context, wants_all());
    assert_eq!(commanded(core.updated().0), NOT_FORWARDED);
    core.network.run(SECONDS * 10);
    assert_eq!(relay_of_upf(&core), None);
    assert_eq!(core.sent(), []);
}

/// The AMF still gets an answer.
#[test]
fn a_session_can_end_while_the_upf_makes_the_tunnel() {
    let mut core = Core::new();
    let context = core.opened(1);
    let _caught = core.catch(common::MODIFICATION);
    core.prepare(context, wants_all());
    assert_eq!(core.sent(), []);
    core.network.fate = Box::new(deliver);
    core.release(context);
    let answers = core
        .sent()
        .into_iter()
        .filter_map(|(_, message)| match message {
            Message::Nsmf(nsmf::Message::UpdateSmContextResponse(response)) => {
                Some(response.result)
            }
            _ => None,
        });
    let answers: Vec<_> = answers.collect();
    assert_eq!(answers.len(), 1);
    assert_not_moved(answers[0].clone(), nsmf::Error::UpfNotResponding);
    core.network.run(SECONDS * 300);
    core.sent();
    core.assert_nothing_is_left();
}

#[test]
fn a_upf_that_stops_cannot_pass_packets_on() {
    let mut core = Core::new();
    let context = core.opened(1);
    let _caught = core.catch(common::MODIFICATION);
    core.prepare(context, wants_all());
    core.network.fate = Box::new(deliver);
    core.network.restart_upf(SECONDS * 5);
    core.network.run(SECONDS * 60);
    let sent = core.sent();
    let answers = sent.iter().filter(|(_, message)| {
        matches!(
            message,
            Message::Nsmf(nsmf::Message::UpdateSmContextResponse(_))
        )
    });
    assert_eq!(answers.count(), 1, "{sent:?}");
}

/// What the new gNB says after the phone moved there without the AMF. It has a tunnel for this
/// flow.
fn has_moved(flow: u8) -> FromGnb {
    let transfer = PathSwitchTransfer {
        security: Some((STRICT, PROTECTED)),
        downlink: ngap::Tunnel {
            address: TunnelAddress::V4(NEW_GNB),
            teid: Teid(78),
        },
        flows: vec![Qfi::new(flow).unwrap()],
    };
    FromGnb::PathSwitch(transfer.encode().unwrap())
}

/// TS 29.502 §5.2.2.3.3, step 2a. Also if the old gNB had no time to say that it set the session up
/// again.
#[test]
fn the_tunnel_follows_a_phone_that_moved() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    let Some(ToGnb::SetUp(set_up)) = again(&transfer).gnb else {
        panic!("{transfer:?}");
    };
    let uplink = SetupRequestTransfer::decode(&set_up.0).unwrap().uplink;
    let answer = Updated {
        nas: None,
        gnb: Some(ToGnb::PathSwitched(
            PathSwitchedTransfer {
                security: None,
                uplink: Some(uplink),
            }
            .encode()
            .unwrap(),
        )),
    };

    assert_eq!(
        core.gnb_says(context, has_moved(1)),
        (Ok(answer.clone()), vec![])
    );
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    assert_eq!(ended_tunnels(&mut core), [AT_GNB]);

    core.suspend(context);
    assert_eq!(core.updated().0, DONE);
    core.activate(context);
    core.updated().0.unwrap();
    assert_eq!(core.gnb_says(context, has_moved(1)), (Ok(answer), vec![]));
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    // Nothing went anywhere in the meantime.
    assert_eq!(ended_tunnels(&mut core), []);
}

/// A new session has no old tunnel.
#[test]
fn only_a_phone_that_moves_ends_a_tunnel() {
    let mut core = Core::new();
    let marks = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&marks);
    core.network.fate = Box::new(move |_, octets| {
        let message = pfcp::Message::decode(octets).unwrap().message;
        if let pfcp::Body::SessionModificationRequest(request) = message.body {
            let new = request
                .update_fars
                .into_iter()
                .filter_map(|far| far.forwarding);
            let flags = new.map(|new| new.flags.contains(pfcp::ModificationFlags::SNDEM));
            seen.borrow_mut().extend(flags);
        }
        vec![Duration::ZERO]
    });
    let context = core.opened(1);
    assert_eq!(marks.take(), [false]);
    core.gnb_says(context, has_moved(1)).0.unwrap();
    assert_eq!(marks.take(), [true]);
}

/// TS 29.244 §5.3.2. A UPF without the feature might refuse the whole request.
#[test]
fn a_upf_that_cannot_send_end_markers_is_not_asked_to() {
    let mut core = Core::new();
    let setup = Rc::new(RefCell::new(None));
    let seen = Rc::clone(&setup);
    // The test answers in place of the UPF.
    core.network.fate = Box::new(move |from, octets| {
        if from != UPF && octets[1] == common::SETUP {
            seen.replace(Some(octets.to_vec()));
        }
        let is_answer = from == UPF && octets[1] == common::SETUP + 1;
        vec![Duration::ZERO; usize::from(!is_answer)]
    });
    core.network.smf_does(|smf, ctx| smf.release(UPF, ctx));
    core.network.settle();
    core.network.smf_does(|smf, ctx| smf.associate(UPF, ctx));
    core.network.settle();
    let request = pfcp::Message::decode(&setup.take().unwrap()).unwrap();
    let answer = pfcp::Message {
        header: request.message.header,
        body: pfcp::AssociationSetupResponse {
            node: pfcp::NodeId::Name("upf.example".into()),
            cause: pfcp::Cause::RequestAccepted,
            started: Some(pfcp::Timestamp(1)),
            up_features: pfcp::UpFeatures::FTUP,
            cp_features: pfcp::CpFeatures::default(),
        }
        .into(),
    };
    let answer = Datagram(answer.encode().unwrap());
    core.network.arrive_at_smf(UPF, answer);
    core.network.fate = Box::new(deliver);
    core.network.settle();

    let context = core.opened(1);
    core.gnb_says(context, has_moved(1)).0.unwrap();
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
    assert_eq!(ended_tunnels(&mut core), []);
}

/// The phone moved as soon as it had the session, and what the old gNB says about that is slower.
#[test]
fn a_phone_can_move_before_its_session_is_open() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.reported();
    let (answer, sent) = core.gnb_says(context, has_moved(1));
    let gnb = answer.unwrap().gnb;
    assert!(matches!(gnb, Some(ToGnb::PathSwitched(_))), "{gnb:?}");
    assert!(
        matches!(sent[..], [Message::Nudm(nudm::Message::RegisterSmf(_))]),
        "{sent:?}"
    );
    let reported = core.reported();
    let is_open = |event: &Event| matches!(event, Event::DataSessionOpened { .. });
    assert!(reported.iter().any(is_open), "{reported:?}");
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
}

/// The phone moves on, or the request comes twice, before the UPF has answered. The latest request
/// counts, and what waited before it is over.
#[test]
fn the_tunnel_follows_a_phone_that_moves_on() {
    let mut core = Core::new();
    let context = core.opened(1);
    let moved = |core: &mut Core| {
        core.update_from(AMF, context, None, Some(has_moved(1)));
        RequestId(core.last)
    };
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    let first = moved(&mut core);
    let second = moved(&mut core);
    assert_eq!(core.sent(), []);
    core.suspend(context);
    let suspended = RequestId(core.last);
    core.activate(context);
    let activated = RequestId(core.last);
    let last = moved(&mut core);
    core.network.run(SECONDS * 15);
    let answers = core.sent().into_iter().map(|(_, message)| match message {
        Message::Nsmf(nsmf::Message::UpdateSmContextResponse(response)) => {
            (response.id, response.result.map_err(|error| error.gnb))
        }
        other => panic!("{other:?}"),
    });
    let answers: BTreeMap<_, _> = answers.collect();
    assert_eq!(answers.len(), 5);
    for switched in [first, last] {
        let gnb = answers[&switched].as_ref().unwrap().gnb.as_ref();
        assert!(matches!(gnb, Some(ToGnb::PathSwitched(_))), "{gnb:?}");
    }
    assert!(matches!(
        answers[&second],
        Err(Some(ToGnb::PathNotSwitched(_)))
    ));
    assert_eq!(answers[&suspended], Ok(Updated::default()));
    assert_eq!(answers[&activated], Err(None));
    assert_eq!(gnb_of_upf(&core), Some(NEW_GNB));
}

/// The old gNB could not tell the phone that its session ends, so the new one has to. If the session did
/// not move, the phone might lose its connection (TS 23.502 §4.9.1.2.1).
#[test]
fn a_session_that_ends_moves_with_its_phone() {
    let is_switched = |answer: Result<Updated, UpdateError>| {
        let gnb = answer.unwrap().gnb;
        assert!(matches!(gnb, Some(ToGnb::PathSwitched(_))), "{gnb:?}");
    };
    // The old gNB may have let it go.
    for was_released in [false, true] {
        let mut core = Core::new();
        let context = core.opened(1);
        core.command(SmCause::RegularDeactivation);
        let first = core.transfer();
        core.answer_transfer(&first, Ok(Transferred::Initiated));
        if was_released {
            assert_eq!(core.gnb_says(context, gnb_released()), (DONE, vec![]));
        }
        let (answer, sent) = core.gnb_says(context, has_moved(1));
        is_switched(answer);
        assert_eq!(sent, []);
        core.network.run(SECONDS * 2);
        let second = core.transfer();
        assert_eq!(second.operation, first.operation);

        // It comes back at once, and the phone gets the first message there. Then the gNB should not
        // keep the session for longer than the phone.
        is_switched(core.gnb_says(context, has_moved(1)).0);
        let complete = ReleaseComplete { cause: None };
        let (answer, sent) = core.phone_says(context, None, complete);
        assert_eq!(answer, DONE);
        let [release] = &sent[..] else {
            panic!("{sent:?}");
        };
        let release = transfer_in(release.clone()).operation;
        assert_eq!((release.nas, release.gnb), (None, first.operation.gnb));
        let (answer, sent) = core.gnb_says(context, gnb_released());
        assert_eq!(answer, DONE);
        assert_ended(&sent, context, true);
        core.reported();
        core.assert_nothing_is_left();
    }
}

/// The phone ends its session at the new gNB, while the UPF is still busy with the tunnel to that.
#[test]
fn a_session_can_end_while_its_phone_moves() {
    for moves_on in [false, true] {
        let mut core = Core::new();
        let context = core.opened(1);
        core.network.fate = common::lose_first(common::MODIFICATION, 1);
        core.update_from(AMF, context, None, Some(has_moved(1)));
        let mut moves = vec![RequestId(core.last)];
        core.suspend(context);
        let suspended = RequestId(core.last);
        if moves_on {
            core.update_from(AMF, context, None, Some(has_moved(1)));
            moves.push(RequestId(core.last));
            core.sent();
            moves.remove(0);
        }
        let request = message(CLOSING, ReleaseRequest { cause: None });
        core.update_from(AMF, context, Some(request), None);
        let asked = RequestId(core.last);
        let mut answers = BTreeMap::new();
        for (_, message) in core.sent() {
            if let Message::Nsmf(nsmf::Message::UpdateSmContextResponse(response)) = message {
                answers.insert(response.id, response.result.unwrap());
            }
        }
        for id in moves {
            let gnb = answers[&id].gnb.as_ref();
            assert!(matches!(gnb, Some(ToGnb::PathSwitched(_))), "{gnb:?}");
        }
        if !moves_on {
            assert_eq!(answers[&suspended], Updated::default());
        }
        let command = answers.remove(&asked).unwrap();
        assert!(command.nas.is_some());
        // Otherwise the AMF has the gNB let it go.
        assert_eq!(command.gnb.is_some(), moves_on);
    }

    // The gNB has made two tunnels in turn, and the phone did not move.
    let mut core = Core::new();
    let context = core.opened(1);
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    for _ in 0..2 {
        core.update_from(AMF, context, None, Some(gnb_is_ready()));
    }
    let request = message(CLOSING, ReleaseRequest { cause: None });
    core.update_from(AMF, context, Some(request), None);
    let answers = core.all_updated();
    assert_eq!(answers[..2], [DONE, DONE]);
    let command = answers[2].as_ref().unwrap();
    assert!(command.nas.is_some() && command.gnb.is_some());
}

/// Step 2b. The AMF then takes the user plane down.
#[test]
fn a_tunnel_that_cannot_follow_stays() {
    let mut core = Core::new();
    let context = core.opened(1);
    let refused = |core: &mut Core, context, said, why| {
        let (answer, sent) = core.gnb_says(context, said);
        assert_eq!(sent, []);
        let UpdateError {
            error, nas, gnb, ..
        } = answer.unwrap_err();
        assert_eq!((error, nas), (why, None));
        let Some(ToGnb::PathNotSwitched(transfer)) = gnb else {
            panic!("{gnb:?}");
        };
        PathNotSwitchedTransfer::decode(&transfer.0).unwrap();
    };
    let garbage = FromGnb::PathSwitch(Transfer(vec![]));
    // The session has another flow.
    for said in [garbage, has_moved(2)] {
        refused(&mut core, context, said, nsmf::Error::N2SmError);
    }
    assert_eq!(gnb_of_upf(&core), Some(GNB));

    // The AMF said that the phone has no connection, and the UPF is not done with that.
    core.suspend(context);
    core.update_from(AMF, context, None, Some(has_moved(1)));
    let answers = core.all_updated();
    assert_eq!(answers[1], DONE);
    let error = answers[0].as_ref().unwrap_err().error;
    assert_eq!(error, nsmf::Error::SystemFailure);
    assert_suspended(&core);
}

/// The gNB of the phone wants its packets there, in a tunnel for this flow.
fn wants_tunnel(address: Ipv4Addr, flow: u8) -> FromGnb {
    let transfer = ModifyIndicationTransfer {
        downlink: ngap::Tunnel {
            address: TunnelAddress::V4(address),
            teid: if address == GNB { AT_GNB } else { Teid(78) },
        },
        flows: vec![Qfi::new(flow).unwrap()],
    };
    FromGnb::MoveTunnel(transfer.encode().unwrap())
}

/// TS 23.502 §4.14.1: another gNB serves the phone too, and then does not any more. The UPF ends the
/// tunnel before each time.
#[test]
fn a_gnb_can_have_packets_sent_to_another_one() {
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.gnb_says(context, gnb_is_ready()).0.unwrap();
    let Some(ToGnb::SetUp(set_up)) = again(&transfer).gnb else {
        panic!("{transfer:?}");
    };
    let confirm = ModifyConfirmTransfer {
        flows: vec![Qfi::new(1).unwrap()],
        uplink: SetupRequestTransfer::decode(&set_up.0).unwrap().uplink,
        failed_flows: Vec::new(),
    };
    let answer = Updated {
        nas: None,
        gnb: Some(ToGnb::TunnelMoved(confirm.encode().unwrap())),
    };
    for (to, ended) in [(NEW_GNB, AT_GNB), (GNB, Teid(78))] {
        let said = core.gnb_says(context, wants_tunnel(to, 1));
        assert_eq!(said, (Ok(answer.clone()), vec![]));
        assert_eq!(gnb_of_upf(&core), Some(to));
        assert_eq!(ended_tunnels(&mut core), [ended]);
    }
}

/// The gNB changes its mind before the UPF has answered. Then the connection ends.
#[test]
fn a_gnb_can_want_another_tunnel_soon() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    let wants = |core: &mut Core, address| {
        core.update_from(AMF, context, None, Some(wants_tunnel(address, 1)));
        RequestId(core.last)
    };
    let first = wants(&mut core, NEW_GNB);
    let second = wants(&mut core, NEW_GNB);
    let last = wants(&mut core, GNB);
    assert!(matches!(
        &core.sent()[..],
        [(_, Message::Nsmf(nsmf::Message::UpdateSmContextResponse(response)))]
            if response.id == second && is_not_moved(&response.result)
    ));
    core.network.run(SECONDS * 15);
    let answers = core.sent().into_iter().map(|(_, message)| match message {
        Message::Nsmf(nsmf::Message::UpdateSmContextResponse(response)) => {
            assert!(matches!(
                response.result.unwrap().gnb,
                Some(ToGnb::TunnelMoved(_))
            ));
            response.id
        }
        other => panic!("{other:?}"),
    });
    assert_eq!(answers.collect::<Vec<_>>(), [first, last]);
    assert_eq!(gnb_of_upf(&core), Some(GNB));

    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    wants(&mut core, NEW_GNB);
    core.suspend(context);
    let late = wants(&mut core, GNB);
    assert!(matches!(
        &core.sent()[..],
        [(_, Message::Nsmf(nsmf::Message::UpdateSmContextResponse(response)))]
            if response.id == late && is_not_moved(&response.result)
    ));
    core.network.run(SECONDS * 15);
    assert_suspended(&core);
}

/// The old gNB wants another tunnel at any time during a handover, and the UPF answers at once or late. The phone
/// moves with the session, and its packets follow.
#[test]
fn another_tunnel_does_not_stop_a_handover() {
    let third = Ipv4Addr::new(192, 0, 2, 3);
    let steps = [
        (HandoverState::Preparing, Some(wants_to_move())),
        (HandoverState::Prepared, Some(takes_over(1))),
        (HandoverState::Completed, None),
    ];
    for moment in 0..steps.len() {
        for is_quick in [false, true] {
            let mut core = Core::new();
            let context = core.opened(1);
            for (number, (state, said)) in steps.iter().enumerate() {
                if number == moment {
                    core.update_from(AMF, context, None, Some(wants_tunnel(third, 1)));
                    if is_quick {
                        core.network.run(SECONDS);
                    }
                    core.update_from(AMF, context, None, Some(wants_tunnel(GNB, 1)));
                }
                core.say_in_handover(context, *state, said.clone());
            }
            core.network.run(SECONDS * 15);
            let answers = core.all_updated();
            let refused = answers.iter().filter(|answer| answer.is_err()).count();
            // The UPF is slow, so the second tunnel is outdated before it gets to that.
            let outdated = usize::from(!is_quick);
            assert_eq!((answers.len(), refused), (5, outdated), "{answers:?}");
            assert_eq!(gnb_of_upf(&core), Some(NEW_GNB), "{moment}");
        }
    }
}

/// While the UPF is busy with the tunnel, the phone loses its connection, comes back, or moves without the
/// AMF. Then the handover is over, or does not begin.
#[test]
fn what_comes_after_another_tunnel_counts() {
    let busy = |begins: bool| {
        let mut core = Core::new();
        let context = core.opened(1);
        core.network.fate = common::lose_first(common::MODIFICATION, 1);
        core.update_from(AMF, context, None, Some(wants_tunnel(NEW_GNB, 1)));
        if begins {
            core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()))
                .unwrap();
            core.hand_over(context, HandoverState::Prepared, Some(takes_over(1)))
                .unwrap();
        }
        (core, context)
    };
    let events: [fn(&mut Core, SmContextRef); 3] =
        [Core::suspend, Core::activate, |core, context| {
            core.update_from(AMF, context, None, Some(has_moved(1)));
        }];
    for happens in events {
        let (mut core, context) = busy(true);
        happens(&mut core, context);
        let answer = core.hand_over(context, HandoverState::Completed, None);
        assert_eq!(answer.unwrap_err().error, nsmf::Error::SystemFailure);

        let (mut core, context) = busy(false);
        happens(&mut core, context);
        let answer = core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()));
        assert_not_moved(answer, nsmf::Error::SystemFailure);
    }

    // Nor before the UPF has the first tunnel.
    let mut core = Core::new();
    let (context, transfer) = core.offered(1);
    core.answer_transfer(&transfer, Ok(Transferred::Initiated));
    core.network.fate = common::lose_first(common::MODIFICATION, 1);
    core.update_from(AMF, context, None, Some(gnb_is_ready()));
    let answer = core.hand_over(context, HandoverState::Preparing, Some(wants_to_move()));
    assert_not_moved(answer, nsmf::Error::SystemFailure);
}

fn is_not_moved(result: &Result<Updated, UpdateError>) -> bool {
    let Err(UpdateError {
        gnb: Some(ToGnb::TunnelNotMoved(transfer)),
        ..
    }) = result
    else {
        return false;
    };
    PathNotSwitchedTransfer::decode(&transfer.0).is_ok()
}

#[test]
fn a_gnb_does_not_always_get_the_tunnel_that_it_wants() {
    let mut core = Core::new();
    let context = core.opened(1);
    let garbage = FromGnb::MoveTunnel(Transfer(vec![]));
    // The session has another flow.
    for said in [garbage, wants_tunnel(NEW_GNB, 2)] {
        let (answer, sent) = core.gnb_says(context, said);
        assert_eq!(sent, []);
        assert!(is_not_moved(&answer), "{answer:?}");
        assert_eq!(answer.unwrap_err().error, nsmf::Error::N2SmError);
    }
    assert_eq!(gnb_of_upf(&core), Some(GNB));

    let (mut core, context, _) = suspended();
    let (answer, _) = core.gnb_says(context, wants_tunnel(NEW_GNB, 1));
    assert!(is_not_moved(&answer), "{answer:?}");
    assert_suspended(&core);
}

/// The new gNB does not have the session, but the phone does (TS 29.502 §5.2.2.3.3). Or its gNB
/// let it go by itself, although the UPF has it (§5.2.2.3.2.3).
#[test]
fn a_session_that_the_gnb_does_not_have_is_suspended() {
    for said in [FromGnb::NoPathSwitch, FromGnb::LetGo] {
        let mut core = Core::new();
        let (context, transfer) = core.offered(1);
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        core.gnb_says(context, gnb_is_ready()).0.unwrap();
        let said = said(Transfer(vec![]));
        assert_eq!(core.gnb_says(context, said), (DONE, vec![]));
        assert_suspended(&core);
        core.activate(context);
        assert_eq!(core.updated().0, Ok(again(&transfer)));
    }
}

/// TS 23.527 §5.3.3.1. The SMF does not know yet that the UPF restarted, and asks it now.
#[test]
fn a_session_that_the_upf_lost_ends_when_the_gnb_lets_it_go() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.network.restart_upf(SECONDS);
    core.reported();
    let (answer, sent) = core.gnb_says(context, FromGnb::LetGo(Transfer(vec![])));
    assert_eq!(answer.unwrap_err().error, nsmf::Error::UpfNotResponding);
    // The phone is told, and no gNB has anything to release.
    let transfer = transfer_in(sent.into_iter().next().unwrap());
    assert_eq!(
        (transfer.operation.supi, transfer.operation.gnb),
        (supi(1), None)
    );
    assert!(transfer.operation.nas.is_some());
}

/// The phones and addresses of all sessions that the SMF knows.
fn known(core: &Core) -> Vec<(Supi, Option<Ipv4Addr>)> {
    let sessions = core.network.smf.data_sessions();
    let mut known: Vec<_> = sessions
        .map(|(supi, session, address)| {
            assert_eq!(session, number());
            (supi, address)
        })
        .collect();
    known.sort();
    known
}

/// TS 23.527 §6.4.2: nobody can use a session any more that an AMF asked for in its former life.
#[test]
fn the_sessions_of_an_amf_that_restarted_end() {
    let mut core = Core::new();
    core.opened(1);
    core.create_from(OTHER_AMF, 2, "1", "internet", wants(SessionType::Ipv4));
    core.sent_one();
    core.reported();

    core.amf_started = RecoveryTime(SECONDS);
    core.create(3);
    let (events, _) = core.network.settle();
    assert_eq!(events[..2], [Event::PeerRestarted(AMF), released(1)]);
    let sent = core.sent();
    let [
        (UDM, Message::Nudm(nudm::Message::DeregisterSmf(gone))),
        (UDM, Message::Nudm(nudm::Message::GetSessionData(question))),
    ] = &sent[..]
    else {
        panic!("{sent:?}");
    };
    assert_eq!(gone.operation.supi, supi(1));
    assert_eq!(question.operation.supi, supi(3));
    assert_eq!(core.network.sessions_of_upf(), []);
    assert_eq!(known(&core), [(supi(2), None), (supi(3), None)]);
    let answer = nudm::Message::GetSessionDataResponse(question.respond(Ok(subscription())));
    core.network.arrive_at_smf(UDM, answer);
    core.sent();
    assert_eq!(known(&core), [(supi(2), None), (supi(3), Some(SECOND))]);

    // A request that the AMF sent before it restarted comes too late.
    core.amf_started = RecoveryTime::ZERO;
    core.create(3);
    let refusal = core.created().unwrap_err();
    assert_eq!(
        (refusal.error, refusal.nas),
        (nsmf::Error::SystemFailure, None)
    );
    assert_eq!(known(&core), [(supi(2), None), (supi(3), Some(SECOND))]);
}

/// Everything that an AMF compares after a restart: names of sessions are new, and answers say when
/// the SMF started. A message can arrive before the SMF was told to start.
#[test]
fn an_smf_that_restarted_can_be_told_from_its_former_life() {
    let mut core = Core::new();
    let mut contexts = vec![core.opened(1)];
    for _ in 0..2 {
        core.network.run(Duration::from_nanos(1));
        core.network.smf = Smf::new(config()).unwrap();
        core.update_from(AMF, contexts[0], None, None);
        let error = core.updated().0.unwrap_err();
        assert_eq!(error.error, nsmf::Error::ContextNotFound);
        assert_eq!(error.recovery_time, RecoveryTime::at(core.network.now));

        core.create_from(AMF, 1, "1", "unknown", wants(SessionType::Ipv4));
        let refusal = core.created().unwrap_err();
        assert_eq!(refusal.recovery_time, error.recovery_time);

        core.create(1);
        core.answer_question(Err(nudm::Error::UserNotFound));
        core.sent();
        core.network.restart_smf(config(), Duration::from_nanos(1));
        core.network.settle();
        let context = core.opened(1);
        assert!(!contexts.contains(&context), "{context:?} of {contexts:?}");
        contexts.push(context);
    }
}

/// A UPF that does not answer when the SMF deletes a session that it does not know may still have it.
/// The next association makes sure that it does not.
#[test]
fn an_unknown_session_that_cannot_be_deleted_ends_with_the_association() {
    let mut core = Core::new();
    core.network.fate = Box::new(|from, octets| match octets[1] {
        50 => vec![SECONDS * 2],
        54 => vec![],
        _ => deliver(from, octets),
    });
    core.create(1);
    core.answer_question(Ok(subscription()));
    core.sent();
    core.network.restart_smf(config(), SECONDS);
    core.network.run(SECONDS * 2);
    assert_eq!(core.network.sessions_of_upf().len(), 1);
    core.network.run(SECONDS * 30);
    assert_eq!(core.network.sessions_of_upf(), []);
    core.network.fate = Box::new(deliver);
    core.assert_nothing_is_left();
}

/// The former SMF asked the UPF for a session, which hears of it, also twice, after it associated
/// with the new one. Nobody else would ever delete that session.
#[test]
fn a_session_that_the_former_smf_asked_for_is_deleted() {
    let establishment = |octets: &[u8]| octets[1] == 50;
    let mut core = Core::new();
    core.network.fate = Box::new(move |from, octets| {
        if establishment(octets) {
            vec![SECONDS * 2, SECONDS * 3]
        } else {
            deliver(from, octets)
        }
    });
    core.create(1);
    core.answer_question(Ok(subscription()));
    core.sent();
    core.network.restart_smf(config(), SECONDS);
    core.network.settle();
    core.network.fate = Box::new(deliver);
    let context = core.opened(2);
    core.network.run(SECONDS);
    let (_, events) = core.network.settle();
    let created = |event: &&upf::Event| matches!(event, upf::Event::SessionEstablished(_));
    assert_eq!(events.iter().filter(created).count(), 1);
    core.network.run(SECONDS * 5);
    assert_eq!(core.network.sessions_of_upf().len(), 1);
    assert_eq!(core.sent(), []);

    // An answer that arrives twice does not delete the session that it is about.
    core.network.fate = Box::new(move |_, octets| {
        let is_answer = octets[1] == 51;
        vec![Duration::ZERO; 1 + usize::from(is_answer)]
    });
    let other = core.opened(3);
    assert_eq!(core.network.sessions_of_upf().len(), 2);
    for context in [context, other] {
        core.release(context);
        core.sent();
    }
    core.network.fate = Box::new(deliver);
    core.assert_nothing_is_left();
}

/// The same while the new SMF still waits for the answer that sets up its association.
#[test]
fn a_session_of_the_former_smf_is_deleted_before_the_new_one_is_associated() {
    let mut core = Core::new();
    core.network.fate = Box::new(|_, octets| {
        let delay = match octets[1] {
            common::ESTABLISHMENT => Duration::from_millis(1500),
            // The answer to the setup of the association.
            6 => SECONDS * 2,
            _ => Duration::ZERO,
        };
        vec![delay]
    });
    core.create(1);
    core.answer_question(Ok(subscription()));
    core.sent();
    core.network.restart_smf(config(), SECONDS);
    core.network.run(SECONDS);
    let deleted = |event: &upf::Event| matches!(event, upf::Event::SessionDeleted(_));
    let (_, events) = core.network.settle();
    assert_eq!(events.iter().filter(|event| deleted(event)).count(), 1);
    core.network.run(SECONDS * 5);
    core.network.fate = Box::new(deliver);
    core.assert_nothing_is_left();
}

/// The session is ending already, so the failure of the gNB counts as its release.
#[test]
fn a_gnb_can_fail_to_set_up_a_session_that_ends() {
    let mut core = Core::new();
    let context = core.opened(1);
    core.command(SmCause::RegularDeactivation);
    core.transfer();
    let (answer, _) = core.gnb_says(context, gnb_failed());
    assert_eq!(answer, Ok(Updated::default()));
}

/// TS 23.527 §4.3.2. The phone waits for 16 seconds, so it does not notice that the UPF restarted.
#[test]
fn the_first_sessions_after_a_restart_of_the_upf_are_opened() {
    let mut core = Core::new();
    core.network.restart_upf(SECONDS);
    core.create(1);
    core.answer_question(Ok(subscription()));
    let first = core.created().unwrap();
    // The SMF knows by now, and this one comes before the next association.
    core.create(2);
    core.answer_question(Ok(subscription()));
    let second = core.created().unwrap();
    assert_eq!(core.sent(), []);

    core.network.run(SECONDS * 5);
    let sent = core.sent();
    assert_eq!(sent.len(), 2);
    for ((_, message), (context, phone)) in sent.into_iter().zip([(first, 1), (second, 2)]) {
        let transfer = transfer_in(message);
        assert_eq!(transfer.operation.supi, supi(phone));
        core.answer_transfer(&transfer, Ok(Transferred::Initiated));
        let (answer, _) = core.gnb_says(context, gnb_is_ready());
        assert_eq!(answer, Ok(Updated::default()));
    }
    assert_eq!(core.network.sessions_of_upf().len(), 2);
    for context in [first, second] {
        core.release(context);
        core.sent();
    }
    core.assert_nothing_is_left();
}

/// The two would go on for ever otherwise.
#[test]
fn a_session_waits_for_a_upf_only_as_long_as_the_phone() {
    let mut core = Core::new();
    let context = core.waits_for_upf();
    for after in [5, 10, 15] {
        let caught = core.catch(common::ESTABLISHMENT);
        core.network.run(SECONDS * 5);
        core.upf_refuses(&caught, pfcp::Cause::NoEstablishedPfcpAssociation);
        if after < 15 {
            assert_eq!(core.reported(), [waits()], "{after}");
        }
    }
    assert_rejected_late(&mut core, context, SmCause::InsufficientResources);
    core.network.run(SECONDS * 60);
    core.assert_nothing_is_left();
}

#[test]
fn a_session_does_not_wait_for_a_upf_that_stays_away() {
    // The UPF answers nothing any more.
    let mut core = Core::new();
    let context = core.waits_for_upf();
    core.network.fate = Box::new(|_, _| vec![]);
    core.network.run(SECONDS * 30);
    assert_rejected_late(&mut core, context, SmCause::InsufficientResources);
    // The next phone is refused at once.
    core.create(1);
    core.answer_question(Ok(subscription()));
    let refusal = core.created().unwrap_err();
    assert_eq!(refusal.error, nsmf::Error::PeerNotResponding);
    core.reported();
    core.network.fate = Box::new(deliver);
    core.network.run(SECONDS * 60);
    core.assert_nothing_is_left();

    // It works, but its answer to the setup of the association never arrives.
    let mut core = Core::new();
    let context = core.waits_for_upf();
    core.network.fate = Box::new(|from, octets| {
        if octets[1] == 6 {
            vec![]
        } else {
            deliver(from, octets)
        }
    });
    core.network.run(SECONDS * 30);
    assert_rejected_late(&mut core, context, SmCause::InsufficientResources);

    // It wants no association with this SMF any more.
    let mut core = Core::new();
    let context = core.waits_for_upf();
    let mut stranger = common::upf_config();
    stranger.smfs.clear();
    core.network.restart_upf_with(stranger, SECONDS);
    core.network.run(SECONDS * 5);
    assert_rejected_late(&mut core, context, SmCause::InsufficientResources);

    // The operator ends the association, before the SMF asks the UPF again and after it.
    for after in [1, 6] {
        let mut core = Core::new();
        let context = core.waits_for_upf();
        core.network.fate = Box::new(|_, _| vec![]);
        core.network.run(SECONDS * after);
        core.network.smf_does(|smf, ctx| smf.release(UPF, ctx));
        core.network.run(SECONDS * 30);
        assert_rejected_late(&mut core, context, SmCause::InsufficientResources);
        // Nobody waits for it any more.
        core.create(1);
        core.answer_question(Ok(subscription()));
        let refusal = core.created().unwrap_err();
        assert_eq!(refusal.error, nsmf::Error::PeerNotResponding, "{after}");
    }
}

/// The UPF has two addresses. The last one is refused, instead of waiting for another restart.
#[test]
fn more_sessions_can_wait_than_the_upf_has_addresses() {
    let mut core = Core::new();
    core.waits_for_upf();
    for phone in [2, 3] {
        core.create(phone);
        core.answer_question(Ok(subscription()));
        core.created().unwrap();
    }
    core.reported();
    core.network.run(SECONDS * 5);
    let refused = Event::DataSessionRefused {
        supi: supi(3),
        session: number(),
        cause: SmCause::InsufficientSliceAndDnnResources,
    };
    assert_eq!(core.reported(), [refused]);
    assert_eq!(core.network.sessions_of_upf().len(), 2);
}

/// The SMF learns of the restart from a heartbeat, just before a phone asks.
#[test]
fn a_session_waits_for_a_upf_whose_restart_is_known() {
    let mut core = Core::new();
    core.network.restart_upf(SECONDS);
    let (events, _) = core.network.after(SECONDS * 60);
    let lost = Event::AssociationLost {
        upf: UPF,
        reason: rusty_core_smf::Loss::Restarted,
    };
    assert!(events.contains(&lost), "{events:?}");
    core.create(1);
    core.answer_question(Ok(subscription()));
    core.created().unwrap();
    assert_eq!(core.reported(), [waits()]);
    core.network.run(SECONDS * 5);
    assert_eq!(core.transfer().operation.supi, supi(1));
}

#[test]
fn a_session_can_end_while_it_waits_for_the_upf() {
    let mut core = Core::new();
    let context = core.waits_for_upf();
    core.release(context);
    assert_eq!(core.sent().len(), 1);
    core.reported();
    core.network.run(SECONDS * 6);
    core.assert_nothing_is_left();

    let mut core = Core::new();
    let context = core.waits_for_upf();
    core.suspend(context);
    assert_eq!(core.updated(), (Ok(Updated::default()), vec![]));
    core.lose_slice(context);
    let (answer, sent) = core.updated();
    assert_eq!((answer, sent.len()), (Ok(Updated::default()), 2));
    core.reported();
    core.network.run(SECONDS * 6);
    core.assert_nothing_is_left();
}

/// Another UPF never answers. The SMF tries it again and again, also while the session waits.
#[test]
fn a_session_waits_only_for_its_own_upf() {
    for start in 0..25 {
        let mut config = config();
        config.upfs.insert(NodeId::new(2, 1));
        let mut core = Core::with(config);
        core.network.run(SECONDS * start);
        core.waits_for_upf();
        core.network.fate = Box::new(deliver);
        core.network.run(SECONDS * 5);
        let transfer = core.transfer();
        assert_eq!(transfer.operation.supi, supi(1), "{start}");
        assert_eq!(core.network.sessions_of_upf().len(), 1, "{start}");
        let chosen = core.reported();
        assert!(matches!(chosen[..], [Event::UpfChosen { .. }]), "{start}");
    }
}

/// Any of these messages or their answers can be lost. TS 29.502 §5.2.2.5, TS 29.503 §5.3.2.4 and TS
/// 29.512 §4.2.5.
#[test]
fn the_end_of_a_session_is_repeated_until_it_is_confirmed() {
    let mut core = Core::new();
    core.confirms_nothing = true;
    let context = core.opened(1);
    core.lose_slice(context);
    core.sent();
    core.gnb_says(context, gnb_released()).0.unwrap();
    core.update_from(
        AMF,
        context,
        Some(message(None, sm::ReleaseComplete { cause: None })),
        None,
    );
    let mut first = core.sent();
    first.retain(|(_, message)| {
        !matches!(
            message,
            Message::Nsmf(nsmf::Message::UpdateSmContextResponse(_))
        )
    });
    assert_eq!(first.len(), 2);
    let mut times = Vec::new();
    for second in 1..=30 {
        core.network.run(SECONDS);
        let sent = core.sent();
        if !sent.is_empty() {
            assert_eq!(sent, first);
            times.push(second);
        }
    }
    assert_eq!(times, [2, 6, 14, 30]);
    // Somebody else cannot confirm it.
    core.confirm(OTHER_AMF, &first[0].1);
    core.confirm(OTHER_AMF, &first[1].1);
    core.confirm(first[1].0, &first[1].1);
    first.remove(1);
    core.network.run(SECONDS * 32);
    assert_eq!(core.sent(), first);
    core.network.run(SECONDS * 64);
    assert_eq!(core.sent(), first);
    core.network.run(SECONDS * 128);
    assert_eq!(core.sent(), first);
    // Nobody is told for ever, and the SMF forgets what it wanted to say.
    let waiting = |core: &Core| {
        let smf = serde_json::to_value(&core.network.smf).unwrap();
        smf["data_sessions"]["repeated"].as_object().unwrap().len()
    };
    assert_eq!(waiting(&core), 1);
    core.network.run(SECONDS * 3600);
    assert_eq!(core.sent(), []);
    assert_eq!(waiting(&core), 0);
}
