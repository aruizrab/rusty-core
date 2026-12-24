//! The AMF registers a phone, between a scripted phone, AUSF and UDM.
//!
//! The keys are made up, because only the AUSF and the SIM can tell. The whole core
//! with real keys is tested in the setup crate.

#![allow(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_amf::{Amf, Config, Event, Failure, Message as Sent, Registration};
use rusty_core_codec::{
    nas::{
        self, Algorithm, AuthenticationFailure, AuthenticationReject, AuthenticationResponse,
        GmmCause, GmmStatus, IdentityRequest, IdentityResponse, IdentityType, KeySet,
        MobileIdentity, NasContainer, RegistrationComplete, RegistrationKind, RegistrationReject,
        RegistrationRequest, SecurityContext, SecurityHeader, SecurityModeCommand,
        SecurityModeComplete, SecurityModeReject, Side, UeSecurityCapability,
    },
    ngap::{
        self, AmfUeNgapId, Cause, CauseNas, CauseRadioNetwork, CellIdentity, ErrorIndication,
        GlobalGnbId, InitialContextSetupFailure, InitialContextSetupRequest,
        InitialContextSetupResponse, InitialUeMessage, NasPdu, NgSetupRequest, PagingDrx,
        PlmnSupport, RanUeNgapId, RrcEstablishmentCause, SupportedTa, UeContextReleaseComplete,
        UeNgapIds, UeSecurityCapabilities, UplinkNasTransport, UserLocation,
    },
    sbi::{
        Challenge, RequestId, Response, SupiOrSuci,
        nausf::{self, Answer, AuthCtxId, Authentication, Confirmation},
        nudm::{self, AccessData, AuthData, HomeVector, SubscribedSlices},
    },
};
use rusty_core_crypto::{
    NasAlgorithm,
    key::{HresStar, KAmf, KAusf, KGnb, KSeaf, ResStar},
};
use rusty_core_node::{EventKind, HideKeys, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{GnbId, Snssai, Supi, Tac, Tai};

const AMF: NodeId = NodeId::new(1, 0);
const GNB: NodeId = NodeId::new(2, 0);
const OTHER_GNB: NodeId = NodeId::new(2, 1);
const AUSF: NodeId = NodeId::new(3, 0);
const UDM: NodeId = NodeId::new(4, 0);

const RAN_ID: RanUeNgapId = RanUeNgapId(5);
const CHALLENGE: Challenge = Challenge {
    rand: [1; 16],
    autn: [2; 16],
};
const RES_STAR: [u8; 16] = [3; 16];
const K_SEAF: [u8; 32] = [4; 32];
const CONTEXT: AuthCtxId = AuthCtxId(9);
const UNKNOWN_TYPE: [u8; 4] = [0x7E, 0, 0xFF, 0];

fn supi() -> Supi {
    "imsi-999700000000001".parse().unwrap()
}

fn suci() -> MobileIdentity {
    MobileIdentity::Suci("suci-0-999-70-0-0-0-0000000001".parse().unwrap())
}

fn guti() -> MobileIdentity {
    MobileIdentity::Guti("5g-guti-9997001004100000001".parse().unwrap())
}

fn slices(texts: &[&str]) -> Vec<Snssai> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

fn capability() -> UeSecurityCapability {
    UeSecurityCapability::nr(0xA0, 0x20)
}

/// What a phone without keys sends first: no slices, as those need protection.
fn request() -> RegistrationRequest {
    RegistrationRequest {
        kind: RegistrationKind::Initial,
        follow_on: false,
        key_set: None,
        identity: suci(),
        security_capability: Some(capability()),
        requested_slices: None,
        container: None,
    }
}

fn whole_request(slices: Vec<Snssai>) -> SecurityModeComplete {
    let request = RegistrationRequest {
        requested_slices: Some(slices),
        ..request()
    };
    SecurityModeComplete {
        container: Some(NasContainer(encoded(request))),
    }
}

fn encoded(message: impl Into<nas::Message>) -> Vec<u8> {
    message.into().encode().unwrap()
}

/// From a gNB that supports slices 1 to 3 in area 1, and only 2 in area 2.
fn setup(number: u32, plmn: &str) -> NgSetupRequest {
    let area = |tac, supported: &[&str]| SupportedTa {
        tac: Tac::new(tac).unwrap(),
        plmns: vec![PlmnSupport {
            plmn: plmn.parse().unwrap(),
            slices: slices(supported),
        }],
    };
    NgSetupRequest {
        gnb: GlobalGnbId {
            plmn: "999-70".parse().unwrap(),
            gnb: GnbId::new(number, 24).unwrap(),
        },
        name: None,
        tracking_areas: vec![area(1, &["1", "2", "3"]), area(2, &["2"])],
        default_paging_drx: Some(PagingDrx::V128),
    }
}

fn location(area: u32) -> UserLocation {
    let plmn = "999-70".parse().unwrap();
    UserLocation {
        cell_plmn: plmn,
        cell: CellIdentity::new(GnbId::new(1, 24).unwrap(), 1).unwrap(),
        tai: Tai {
            plmn,
            tac: Tac::new(area).unwrap(),
        },
        time_stamp: None,
    }
}

fn first_message(area: u32, nas: Vec<u8>) -> InitialUeMessage {
    InitialUeMessage {
        ran_ue_id: RAN_ID,
        nas: NasPdu(nas),
        location: location(area),
        establishment_cause: Some(RrcEstablishmentCause::MoSignalling),
        s_tmsi: None,
        context_requested: true,
        allowed_slices: None,
    }
}

/// What the AMF sent in answer to one input, and what it reported.
#[derive(Default)]
struct Log {
    /// To a gNB.
    n2: Vec<ngap::Message>,
    ausf: Vec<nausf::Message>,
    udm: Vec<nudm::Message>,
    reported: Vec<Event>,
}

impl Observer<Amf> for Log {
    fn event(&mut self, event: &RunEvent<'_, Sent, rusty_core_amf::Timer, Event>) {
        match event.kind {
            EventKind::Sent { message, .. } if event.node == AMF => match message.with_keys() {
                Sent::N2(octets) => self.n2.push(ngap::Message::decode(octets).unwrap().message),
                Sent::Nausf(message) => self.ausf.push(message.clone()),
                Sent::Nudm(message) => self.udm.push(message.clone()),
            },
            EventKind::Reported(report) => self.reported.push(report.clone()),
            _ => {}
        }
    }
}

impl Log {
    /// The NAS message that came first, without anything else that was sent.
    fn nas(&self) -> &[u8] {
        match self.n2.first() {
            Some(ngap::Message::DownlinkNasTransport(message)) => &message.nas.0,
            other => panic!("no NAS message but {other:?}"),
        }
    }

    fn plain(&self) -> nas::Message {
        nas::Message::decode(self.nas()).unwrap()
    }

    /// Why the gNB was told to let the phone go.
    fn release_cause(&self) -> Cause {
        match self.n2.last() {
            Some(ngap::Message::UeContextReleaseCommand(command)) => command.cause.unwrap(),
            other => panic!("not released but {other:?}"),
        }
    }

    fn failure(&self) -> Failure {
        let mut reasons = self.reported.iter().filter_map(|event| match event {
            Event::NotRegistered { reason, .. } => Some(*reason),
            _ => None,
        });
        let reason = reasons.next().expect("a failure");
        assert_eq!(reasons.next(), None);
        reason
    }

    fn assert_silent(&self) {
        assert_eq!(self.n2, []);
        assert_eq!(self.ausf, []);
        assert_eq!(self.udm, []);
    }
}

/// The AMF, and what the others know about the one phone that connects.
struct Network {
    sim: Sim<Amf>,
    id: AmfUeNgapId,
}

impl Network {
    fn new() -> Self {
        Self::with(NasAlgorithm::Aes)
    }

    fn with(ciphering: NasAlgorithm) -> Self {
        let mut sim = Sim::new(1);
        let amf = Amf::new(Config {
            name: "amf-1".try_into().unwrap(),
            guami: "999-70-010041".parse().unwrap(),
            slices: slices(&["1", "2", "3", "4"]),
            ciphering,
            ausf: AUSF,
            udm: UDM,
        });
        sim.insert(AMF, amf.unwrap(), Time::ZERO).unwrap();
        let mut network = Self {
            sim,
            id: 0.try_into().unwrap(),
        };
        network.n2_from(GNB, setup(1, "999-70"));
        network.n2_from(OTHER_GNB, setup(2, "999-70"));
        network
    }

    fn amf(&self) -> &Amf {
        self.sim.node(AMF).unwrap()
    }

    fn send(&mut self, from: NodeId, message: Sent) -> Log {
        let mut log = Log::default();
        self.sim.send(from, AMF, message, &mut log);
        self.sim.run_until(Time::ZERO, &mut log);
        log
    }

    fn n2_from(&mut self, gnb: NodeId, message: impl Into<ngap::Message>) -> Log {
        self.send(gnb, Sent::N2(message.into().encode().unwrap()))
    }

    fn n2(&mut self, message: impl Into<ngap::Message>) -> Log {
        self.n2_from(GNB, message)
    }

    fn connect_in(&mut self, area: u32, nas: Vec<u8>) -> Log {
        let log = self.n2(first_message(area, nas));
        let Some(Event::PhoneConnected { phone, gnb: GNB }) = log.reported.first() else {
            panic!("not connected: {:?}", log.reported);
        };
        self.id = *phone;
        log
    }

    fn connect(&mut self, message: impl Into<nas::Message>) -> Log {
        self.connect_in(1, encoded(message))
    }

    fn uplink(&mut self, nas: Vec<u8>) -> Log {
        self.n2(UplinkNasTransport {
            amf_ue_id: self.id,
            ran_ue_id: RAN_ID,
            nas: NasPdu(nas),
            location: Some(location(1)),
        })
    }

    fn say(&mut self, message: impl Into<nas::Message>) -> Log {
        self.uplink(encoded(message))
    }

    fn give_challenge(&mut self, asked: &Log) -> Log {
        let [nausf::Message::Authenticate(question)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        let result = Ok(Authentication {
            context: CONTEXT,
            challenge: CHALLENGE,
            hxres_star: HresStar::derive(&CHALLENGE.rand, &ResStar::from_bytes(RES_STAR)),
        });
        let answer = nausf::Message::AuthenticateResponse(question.respond(result));
        self.send(AUSF, Sent::Nausf(answer))
    }

    fn confirm(&mut self, asked: &Log, result: Result<Confirmation, nausf::Error>) -> Log {
        let [nausf::Message::Confirm(question)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        let answer = nausf::Message::ConfirmResponse(question.respond(result));
        self.send(AUSF, Sent::Nausf(answer))
    }

    fn respond(&mut self) -> Log {
        self.say(AuthenticationResponse { res_star: RES_STAR })
    }

    /// From a challenge to a Security Mode Command.
    fn authenticate(&mut self, asked: &Log) -> Log {
        self.give_challenge(asked);
        let asked = self.respond();
        self.confirm(&asked, Ok(genuine()))
    }

    fn answer_registration(&mut self, asked: &Log, result: Result<(), nudm::Error>) -> Log {
        let [nudm::Message::RegisterAmf(question)] = &asked.udm[..] else {
            panic!("unexpected {:?}", asked.udm);
        };
        assert_eq!(question.operation.supi, supi());
        assert_eq!(question.operation.guami, "999-70-010041".parse().unwrap());
        let answer = nudm::Message::RegisterAmfResponse(question.respond(result));
        self.send(UDM, Sent::Nudm(answer))
    }

    /// The phone may use slice 1 without asking, and 2 to 4 if it asks.
    fn answer_access_data(&mut self, asked: &Log) -> Log {
        let subscribed = SubscribedSlices::new(slices(&["1"]), slices(&["2", "3", "4"]));
        let slices = subscribed.unwrap();
        self.answer_access_data_with(asked, Ok(AccessData { slices }))
    }

    fn answer_access_data_with(
        &mut self,
        asked: &Log,
        result: Result<AccessData, nudm::Error>,
    ) -> Log {
        let [nudm::Message::GetAccessData(question)] = &asked.udm[..] else {
            panic!("unexpected {:?}", asked.udm);
        };
        assert_eq!(question.operation.supi, supi());
        let answer = nudm::Message::GetAccessDataResponse(question.respond(result));
        self.send(UDM, Sent::Nudm(answer))
    }

    /// From a Security Mode Complete to a Registration Accept.
    fn finish(&mut self, phone: &mut SecurityContext, complete: SecurityModeComplete) -> Log {
        let asked = self.uplink(phone.protect(&complete.into()).unwrap());
        let asked = self.answer_registration(&asked, Ok(()));
        self.answer_access_data(&asked)
    }

    /// Until the phone has the Security Mode Command, with its side of the keys.
    fn secured() -> (Self, SecurityContext) {
        let mut network = Self::new();
        let asked = network.connect(request());
        let log = network.authenticate(&asked);
        let mut phone = phone(NasAlgorithm::Aes);
        phone.open(log.nas()).unwrap();
        (network, phone)
    }

    /// With everything done, including what the phone says last.
    fn registered() -> (Self, SecurityContext) {
        let (mut network, mut phone) = Self::secured();
        let log = network.finish(&mut phone, SecurityModeComplete::default());
        open_accept(&mut phone, &log);
        let log = network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
        assert!(matches!(log.reported[..], [Event::Registered { .. }]));
        (network, phone)
    }

    /// The gNB lets the phone go, and no phone is connected any more.
    fn assert_released(&mut self) {
        assert_eq!(self.amf().connected_phones(), 1);
        self.leave();
        assert_eq!(self.amf().connected_phones(), 0);
        assert_eq!(self.amf().registration(supi()), None);
    }

    /// The gNB says that the connection of the phone has ended.
    fn leave(&mut self) {
        let log = self.n2(UeContextReleaseComplete {
            amf_ue_id: self.id,
            ran_ue_id: RAN_ID,
            location: None,
            diagnostics: None,
        });
        assert_eq!(log.reported, [Event::PhoneReleased(self.id)]);
    }
}

fn genuine() -> Confirmation {
    Confirmation::Success {
        k_seaf: KSeaf::from_bytes(K_SEAF),
        supi: Some(supi()),
    }
}

fn k_amf() -> KAmf {
    KAmf::derive(&KSeaf::from_bytes(K_SEAF), "999700000000001", &[0, 0]).unwrap()
}

fn phone(ciphering: NasAlgorithm) -> SecurityContext {
    SecurityContext::new(Side::Phone, &k_amf(), ciphering)
}

fn open_accept(phone: &mut SecurityContext, log: &Log) -> nas::RegistrationAccept {
    let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    match phone.open(&setup.nas.as_ref().unwrap().0) {
        Ok(nas::Message::RegistrationAccept(accept)) => accept,
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn registers_a_phone() {
    for ciphering in [NasAlgorithm::Aes, NasAlgorithm::Null] {
        let mut network = Network::with(ciphering);

        let log = network.connect(request());
        assert_eq!(log.n2, []);
        let [nausf::Message::Authenticate(question)] = &log.ausf[..] else {
            panic!("unexpected {:?}", log.ausf);
        };
        let MobileIdentity::Suci(suci) = suci() else {
            panic!()
        };
        assert_eq!(question.operation.identity, SupiOrSuci::Suci(suci));
        assert_eq!(
            question.operation.serving_network.to_string(),
            "5G:mnc070.mcc999.3gppnetwork.org"
        );

        let log = network.give_challenge(&log);
        let nas::Message::AuthenticationRequest(challenge) = log.plain() else {
            panic!("no challenge");
        };
        assert_eq!(challenge.rand, CHALLENGE.rand);
        assert_eq!(challenge.autn, CHALLENGE.autn);
        assert_eq!(challenge.abba, [0, 0]);

        let log = network.respond();
        let [nausf::Message::Confirm(question)] = &log.ausf[..] else {
            panic!("unexpected {:?}", log.ausf);
        };
        assert_eq!(question.operation.context, CONTEXT);
        let answer = Answer::ResStar(ResStar::from_bytes(RES_STAR));
        assert_eq!(question.operation.answer, answer);

        let log = network.confirm(&log, Ok(genuine()));
        let mut phone = phone(ciphering);
        let command = SecurityModeCommand {
            ciphering: ciphering.into(),
            integrity: Algorithm::Aes,
            key_set: challenge.key_set,
            replayed_capability: capability(),
            resend_request: false,
        };
        assert_eq!(phone.open(log.nas()), Ok(command.into()));

        let log = network.finish(&mut phone, whole_request(slices(&["2", "3"])));
        let accept = open_accept(&mut phone, &log);
        let allowed = slices(&["2", "3"]);
        assert_eq!(accept.allowed_slices.as_ref(), Some(&allowed));
        assert_eq!(
            accept.tracking_areas,
            Some(vec!["999-70-000001".parse().unwrap()])
        );
        let guti = accept.guti.unwrap();
        assert_eq!(guti.guami, "999-70-010041".parse().unwrap());
        let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        assert_eq!(setup.guami, guti.guami);
        assert_eq!(setup.allowed_slices, allowed);
        assert_eq!(setup.security_capabilities, (&capability()).into());
        // The Security Mode Complete had the count 0.
        assert_eq!(setup.key.as_bytes(), KGnb::derive(&k_amf(), 0).as_bytes());
        // Registered only once the phone says so.
        assert_eq!(network.amf().registration(supi()), None);

        let (amf_ue_id, ran_ue_id) = (network.id, RAN_ID);
        let log = network.n2(InitialContextSetupResponse {
            amf_ue_id,
            ran_ue_id,
            diagnostics: None,
        });
        log.assert_silent();
        let log = network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
        log.assert_silent();
        let phone = network.id;
        assert_eq!(log.reported, [Event::Registered { phone, guti }]);
        let registration = Registration {
            guti,
            allowed_slices: allowed,
        };
        assert_eq!(network.amf().registration(supi()), Some(&registration));
    }
}

#[test]
fn asks_a_phone_with_a_temporary_identity_who_it_is() {
    let mut network = Network::new();
    let log = network.connect(RegistrationRequest {
        identity: guti(),
        ..request()
    });
    let identity = IdentityType::Suci;
    assert_eq!(log.plain(), IdentityRequest { identity }.into());
    assert_eq!(log.ausf, []);

    let identity = Some(suci());
    let asked = network.say(IdentityResponse { identity });
    let log = network.authenticate(&asked);
    assert!(phone(NasAlgorithm::Aes).open(log.nas()).is_ok());
}

#[test]
fn refuses_a_phone_that_does_not_say_who_it_is() {
    for identity in [None, Some(guti())] {
        let mut network = Network::new();
        network.connect(RegistrationRequest {
            identity: guti(),
            ..request()
        });
        let log = network.say(IdentityResponse { identity });
        let cause = GmmCause::UeIdentityCannotBeDerived;
        assert_eq!(log.plain(), RegistrationReject { cause }.into());
        network.assert_released();
    }
}

/// A request that was protected with keys that the AMF does not have.
#[test]
fn a_request_that_cannot_be_checked_has_to_be_sent_again() {
    let unverified = |request: RegistrationRequest| {
        nas::protect(SecurityHeader::Integrity, 7, &encoded(request), |_| [9; 4])
    };
    let old = RegistrationRequest {
        key_set: KeySet::native(6),
        ..request()
    };
    let begin = || {
        let mut network = Network::new();
        let asked = network.connect_in(1, unverified(old.clone()));
        let log = network.authenticate(&asked);
        let mut phone = phone(NasAlgorithm::Aes);
        let Ok(nas::Message::SecurityModeCommand(command)) = phone.open(log.nas()) else {
            panic!("no command");
        };
        assert!(command.resend_request);
        // Not the number of the old keys.
        assert_eq!(command.key_set, KeySet::native(0).unwrap());
        (network, phone)
    };

    let (mut network, mut phone) = begin();
    let log = network.finish(&mut phone, whole_request(slices(&["3"])));
    let accept = open_accept(&mut phone, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["3"])));

    let (mut network, mut phone) = begin();
    let complete = SecurityModeComplete::default().into();
    let log = network.uplink(phone.protect(&complete).unwrap());
    let cause = GmmCause::InvalidMandatoryInformation;
    assert_eq!(
        phone.open(log.nas()),
        Ok(RegistrationReject { cause }.into())
    );
    network.assert_released();
}

#[test]
fn a_wrong_answer_gets_an_authentication_reject() {
    let failure = |cause, auts| AuthenticationFailure { cause, auts }.into();
    let wrong = AuthenticationResponse { res_star: [0; 16] };
    for answer in [
        nas::Message::from(wrong),
        failure(GmmCause::MacFailure, None),
        failure(GmmCause::SynchronizationFailure, Some([0; 14])),
    ] {
        let mut network = Network::new();
        let asked = network.connect(request());
        network.give_challenge(&asked);

        let log = network.say(answer);

        assert_eq!(log.plain(), AuthenticationReject.into());
        assert_eq!(log.failure(), Failure::Authentication);
        let cause = Cause::Nas(CauseNas::AuthenticationFailure);
        assert_eq!(log.release_cause(), cause);
        // The home network learns about it, and its verdict changes nothing.
        let [nausf::Message::Confirm(question)] = &log.ausf[..] else {
            panic!("unexpected {:?}", log.ausf);
        };
        assert_eq!(question.operation.answer, Answer::None);
        let late = network.confirm(&log, Ok(genuine()));
        late.assert_silent();
        assert_eq!(late.reported, []);
        network.assert_released();
    }
}

#[test]
fn the_home_network_has_the_last_word() {
    let mut network = Network::new();
    let asked = network.connect(request());
    network.give_challenge(&asked);
    let asked = network.respond();
    let log = network.confirm(&asked, Ok(Confirmation::Failure));
    assert_eq!(log.plain(), AuthenticationReject.into());
    assert_eq!(log.failure(), Failure::Authentication);
    network.assert_released();
}

#[test]
fn a_phone_that_cannot_be_authenticated_is_rejected_with_the_cause() {
    for (error, cause) in [
        (nausf::Error::UserNotFound, GmmCause::IllegalUe),
        (
            nausf::Error::UnsupportedProtectionScheme,
            GmmCause::IllegalUe,
        ),
        (
            nausf::Error::ServingNetworkNotAuthorized,
            GmmCause::ServingNetworkNotAuthorized,
        ),
        (
            nausf::Error::UpstreamServerError,
            GmmCause::ProtocolErrorUnspecified,
        ),
    ] {
        let mut network = Network::new();
        let asked = network.connect(request());
        let [nausf::Message::Authenticate(question)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        let answer = nausf::Message::AuthenticateResponse(question.respond(Err(error)));
        let log = network.send(AUSF, Sent::Nausf(answer));
        assert_eq!(log.plain(), RegistrationReject { cause }.into());
        assert_eq!(log.failure(), Failure::Rejected(cause));
        assert_eq!(log.release_cause(), Cause::Nas(CauseNas::NormalRelease));
        network.assert_released();
    }

    let mut network = Network::new();
    let asked = network.connect(request());
    network.give_challenge(&asked);
    let asked = network.respond();
    let log = network.confirm(&asked, Err(nausf::Error::ContextNotFound));
    let cause = GmmCause::ProtocolErrorUnspecified;
    assert_eq!(log.plain(), RegistrationReject { cause }.into());
}

#[test]
fn refuses_requests_that_it_cannot_serve() {
    let mismatch = GmmCause::UeSecurityCapabilitiesMismatch;
    let capable = |encryption, integrity| {
        let capability = UeSecurityCapability::nr(encryption, integrity);
        RegistrationRequest {
            security_capability: Some(capability),
            ..request()
        }
    };
    let kind = |kind| RegistrationRequest { kind, ..request() };
    let without_capability = RegistrationRequest {
        security_capability: None,
        ..request()
    };
    for (request, cause) in [
        (without_capability, mismatch),
        // Without 128-NEA2, and without 128-NIA2.
        (capable(0xD0, 0xFF), mismatch),
        (capable(0xFF, 0xD0), mismatch),
        (
            kind(RegistrationKind::PeriodicUpdate),
            GmmCause::UeIdentityCannotBeDerived,
        ),
        (
            kind(RegistrationKind::MobilityUpdate),
            GmmCause::UeIdentityCannotBeDerived,
        ),
        (
            kind(RegistrationKind::Emergency),
            GmmCause::ProtocolErrorUnspecified,
        ),
    ] {
        let mut network = Network::new();
        let log = network.connect(request);
        assert_eq!(log.plain(), RegistrationReject { cause }.into());
        assert_eq!(log.ausf, []);
        network.assert_released();
    }
}

#[test]
fn refuses_a_first_message_that_is_no_valid_request() {
    let rejected = |cause| Some(nas::Message::from(RegistrationReject { cause }));
    let status = |cause| Some(nas::Message::from(GmmStatus { cause }));
    let mut broken = encoded(request());
    broken.truncate(6);
    for (octets, answer) in [
        (broken, rejected(GmmCause::InvalidMandatoryInformation)),
        (
            UNKNOWN_TYPE.to_vec(),
            status(GmmCause::MessageTypeNotImplemented),
        ),
        (
            encoded(RegistrationComplete),
            status(GmmCause::MessageTypeNotCompatible),
        ),
        (vec![], None),
        (vec![0xFF; 40], None),
    ] {
        let mut network = Network::new();
        let log = network.connect_in(1, octets);
        match answer {
            Some(answer) => assert_eq!(log.plain(), answer),
            None => assert_eq!(log.n2.len(), 1),
        }
        log.release_cause();
        network.assert_released();
    }
}

#[test]
fn a_phone_can_refuse_the_security_mode() {
    let (mut network, _) = Network::secured();
    let cause = GmmCause::UeSecurityCapabilitiesMismatch;
    let log = network.say(SecurityModeReject { cause });
    assert_eq!(log.failure(), Failure::SecurityModeRefused(cause));
    assert_eq!(log.release_cause(), Cause::Nas(CauseNas::Unspecified));
    network.assert_released();
}

#[test]
fn needs_protection_once_the_phone_is_authenticated() {
    let (mut network, mut phone) = Network::secured();
    let complete = SecurityModeComplete::default();
    let mut forged =
        SecurityContext::new(Side::Phone, &KAmf::from_bytes([0; 32]), NasAlgorithm::Aes);
    for octets in [
        encoded(complete.clone()),
        forged.protect(&complete.clone().into()).unwrap(),
    ] {
        let log = network.uplink(octets);
        log.assert_silent();
        assert!(matches!(log.reported[..], [Event::UnreadableNas { .. }]));
    }
    // It goes on waiting for the real one.
    let log = network.finish(&mut phone, complete);
    open_accept(&mut phone, &log);
    let log = network.say(RegistrationComplete);
    log.assert_silent();
    assert_eq!(network.amf().registration(supi()), None);
}

#[test]
fn a_whole_request_that_is_not_valid_is_refused() {
    let invalid = GmmCause::InvalidMandatoryInformation;
    let update = RegistrationRequest {
        kind: RegistrationKind::PeriodicUpdate,
        ..request()
    };
    for (octets, cause) in [
        (vec![0xFF; 5], invalid),
        (encoded(RegistrationComplete), invalid),
        (encoded(update), GmmCause::UeIdentityCannotBeDerived),
    ] {
        let (mut network, mut phone) = Network::secured();
        let container = Some(NasContainer(octets));
        let complete = SecurityModeComplete { container }.into();
        let log = network.uplink(phone.protect(&complete).unwrap());
        assert_eq!(
            phone.open(log.nas()),
            Ok(RegistrationReject { cause }.into())
        );
        assert_eq!(log.udm, []);
        network.assert_released();
    }
}

#[test]
fn a_phone_that_the_udm_does_not_serve_is_rejected() {
    let error = nudm::Error::UserNotFound;
    for at_once in [true, false] {
        let (mut network, mut phone) = Network::secured();
        let complete = SecurityModeComplete::default().into();
        let asked = network.uplink(phone.protect(&complete).unwrap());
        let log = if at_once {
            network.answer_registration(&asked, Err(error))
        } else {
            let asked = network.answer_registration(&asked, Ok(()));
            network.answer_access_data_with(&asked, Err(error))
        };
        let cause = GmmCause::IllegalUe;
        assert_eq!(
            phone.open(log.nas()),
            Ok(RegistrationReject { cause }.into())
        );
        network.assert_released();
    }
}

#[test]
fn a_phone_only_gets_slices_that_the_area_has() {
    // In area 2 the gNB supports only slice 2, which is not a default slice.
    for (area, asked_for, expected) in [
        (1, &["4", "3"][..], Ok(&["3"][..])),
        (1, &["4"], Ok(&["1"])),
        (1, &["9"], Ok(&["1"])),
        (2, &["2"], Ok(&["2"])),
        (2, &["3"], Err(GmmCause::NoNetworkSlicesAvailable)),
        (2, &[], Err(GmmCause::NoSuitableCells)),
        (3, &["1"], Err(GmmCause::NoNetworkSlicesAvailable)),
    ] {
        let mut network = Network::new();
        let asked = network.connect_in(area, encoded(request()));
        let log = network.authenticate(&asked);
        let mut phone = phone(NasAlgorithm::Aes);
        phone.open(log.nas()).unwrap();
        let complete = if asked_for.is_empty() {
            SecurityModeComplete::default()
        } else {
            whole_request(slices(asked_for))
        };
        let log = network.finish(&mut phone, complete);
        match expected {
            Ok(allowed) => {
                let accept = open_accept(&mut phone, &log);
                assert_eq!(accept.allowed_slices, Some(slices(allowed)));
            }
            Err(cause) => {
                let reject = RegistrationReject { cause }.into();
                assert_eq!(phone.open(log.nas()), Ok(reject));
                network.assert_released();
            }
        }
    }
}

#[test]
fn a_phone_that_the_gnb_cannot_serve_is_released() {
    let (mut network, mut phone) = Network::secured();
    network.finish(&mut phone, SecurityModeComplete::default());
    let cause = Some(Cause::RadioNetwork(CauseRadioNetwork::Unspecified));
    let log = network.n2(InitialContextSetupFailure {
        amf_ue_id: network.id,
        ran_ue_id: RAN_ID,
        cause,
        diagnostics: None,
    });
    assert_eq!(log.failure(), Failure::ContextNotSetUp(cause));
    log.release_cause();
    network.assert_released();
}

#[test]
fn a_phone_that_registers_from_the_start_replaces_its_older_connection() {
    let (mut network, _) = Network::registered();
    let old = network.id;
    let first = network.amf().registration(supi()).unwrap().guti;

    let asked = network.connect(request());
    assert_ne!(network.id, old);
    network.give_challenge(&asked);
    // Whoever only claims to be the phone does no harm to it.
    assert!(network.amf().registration(supi()).is_some());
    let asked = network.respond();
    let log = network.confirm(&asked, Ok(genuine()));

    let commands = log.n2.iter().filter_map(|message| match message {
        ngap::Message::UeContextReleaseCommand(command) => Some(command.ue_ids),
        _ => None,
    });
    let ids = UeNgapIds::Pair {
        amf: old,
        ran: RAN_ID,
    };
    assert_eq!(commands.collect::<Vec<_>>(), [ids]);
    // The gNB does not know the old number any more.
    let log = network.n2(ErrorIndication {
        amf_ue_id: Some(old),
        ran_ue_id: Some(RAN_ID),
        cause: Some(Cause::RadioNetwork(
            CauseRadioNetwork::InconsistentRemoteUeNgapId,
        )),
        diagnostics: None,
        s_tmsi: None,
    });
    assert_eq!(log.reported, [Event::PhoneReleased(old)]);

    let mut phone = phone(NasAlgorithm::Aes);
    let log = network.finish(&mut phone, SecurityModeComplete::default());
    let [ngap::Message::InitialContextSetupRequest(_)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
    assert_ne!(network.amf().registration(supi()).unwrap().guti, first);
    assert_eq!(network.amf().connected_phones(), 1);
}

#[test]
fn a_gnb_can_only_speak_for_its_own_phones() {
    let (mut network, _) = Network::registered();
    let message = |ran_ue_id| UplinkNasTransport {
        amf_ue_id: 0.try_into().unwrap(),
        ran_ue_id,
        nas: NasPdu(encoded(RegistrationComplete)),
        location: Some(location(1)),
    };
    let reported = |cause| Cause::RadioNetwork(cause);

    let log = network.n2_from(OTHER_GNB, message(RAN_ID));
    let cause = reported(CauseRadioNetwork::UnknownLocalUeNgapId);
    assert_eq!(log.reported, [Event::WrongPhone(cause)]);
    let [ngap::Message::ErrorIndication(error)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    assert_eq!((error.cause, error.ran_ue_id), (Some(cause), Some(RAN_ID)));
    // Nor can it make the AMF forget the phone.
    let log = network.n2_from(OTHER_GNB, error.clone());
    assert_eq!(log.reported, [Event::Ignored]);
    assert!(network.amf().registration(supi()).is_some());

    // The gNB of the phone itself mixes its numbers up.
    let log = network.n2(message(RanUeNgapId(6)));
    let cause = reported(CauseRadioNetwork::InconsistentRemoteUeNgapId);
    let released = Event::PhoneReleased(network.id);
    assert_eq!(log.reported, [Event::WrongPhone(cause), released]);
    assert_eq!(network.amf().connected_phones(), 0);
}

#[test]
fn a_gnb_that_sets_up_again_has_no_phones_left() {
    let accepted = setup(1, "999-70").into();
    let refused = setup(1, "001-01").into();
    let undecodable = {
        let mut octets = ngap::Message::encode(&accepted).unwrap();
        // The tracking areas become an unknown element 999 that must be understood.
        let areas = [0x00, 102, 0x00];
        let at = octets.windows(3).position(|part| part == areas).unwrap();
        octets[at..at + 3].copy_from_slice(&[0x03, 0xE7, 0x00]);
        octets
    };
    let encoded = |message: &ngap::Message| message.encode().unwrap();
    for octets in [encoded(&accepted), encoded(&refused), undecodable] {
        let (mut network, _) = Network::registered();
        let registered = network.id;
        let asked = network.connect(request());
        let waiting = network.id;

        // Another gNB only loses its own phones.
        let log = network.n2_from(OTHER_GNB, setup(2, "999-70"));
        assert!(matches!(log.reported[..], [Event::GnbAccepted(_)]));
        assert_eq!(network.amf().connected_phones(), 2);

        let log = network.send(GNB, Sent::N2(octets));

        let released = [registered, waiting].map(Event::PhoneReleased);
        assert_eq!(log.reported[..2], released);
        // Only the answer to the setup, as the gNB has no phone to release.
        assert_eq!(log.n2.len(), 1);
        assert_eq!(network.amf().connected_phones(), 0);
        assert_eq!(network.amf().registration(supi()), None);
        // An answer for a phone that is gone changes nothing.
        network.give_challenge(&asked).assert_silent();
    }
}

#[test]
fn a_phone_cannot_connect_through_a_gnb_that_was_not_accepted() {
    let mut network = Network::new();
    let log = network.n2_from(NodeId::new(2, 2), first_message(1, encoded(request())));
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
}

#[test]
fn only_believes_the_ausf_and_the_udm_and_only_once() {
    let mut network = Network::new();
    let asked = network.connect(request());
    let [nausf::Message::Authenticate(question)] = &asked.ausf[..] else {
        panic!("unexpected {:?}", asked.ausf);
    };
    let refusal =
        nausf::Message::AuthenticateResponse(question.respond(Err(nausf::Error::UserNotFound)));
    // From someone else, and about another question.
    let other = nausf::Message::AuthenticateResponse(Response {
        id: RequestId(77),
        result: Err(nausf::Error::UserNotFound),
    });
    for (from, message) in [(UDM, refusal), (AUSF, other)] {
        let log = network.send(from, Sent::Nausf(message));
        log.assert_silent();
        assert_eq!(log.reported, [Event::Ignored]);
    }
    let log = network.give_challenge(&asked);
    assert!(matches!(
        log.plain(),
        nas::Message::AuthenticationRequest(_)
    ));
    let log = network.give_challenge(&asked);
    log.assert_silent();
    assert_eq!(log.reported, [Event::Ignored]);
}

#[test]
fn drops_what_it_does_not_wait_for() {
    let mut network = Network::new();
    let asked = network.connect(request());
    // While the AUSF is asked.
    let log = network.respond();
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    // While the phone is asked for something else.
    network.give_challenge(&asked);
    let log = network.say(RegistrationComplete);
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    let log = network.respond();
    assert!(matches!(log.ausf[..], [nausf::Message::Confirm(_)]));
}

#[test]
fn drops_what_a_registered_phone_says() {
    let (mut network, mut phone) = Network::registered();
    let log = network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
    log.assert_silent();
    assert_eq!(log.reported, [Event::UnexpectedNas(network.id)]);
    assert!(network.amf().registration(supi()).is_some());
}

/// What a phone says that was registered. It uses the keys of [`Network::registered`].
fn returning(network: &Network) -> RegistrationRequest {
    let guti = network.amf().registration(supi()).unwrap().guti;
    RegistrationRequest {
        key_set: KeySet::native(0),
        identity: MobileIdentity::Guti(guti),
        requested_slices: Some(slices(&["3"])),
        ..request()
    }
}

/// Whether the AMF goes on without asking the phone who it is.
fn is_recognized(log: &Log) -> bool {
    let recognized = |event: &Event| matches!(event, Event::Recognized(_));
    let recognized = log.reported.iter().any(recognized);
    let asked = matches!(log.udm[..], [nudm::Message::RegisterAmf(_)]);
    assert_eq!(recognized, asked);
    if !recognized {
        let identity = IdentityType::Suci;
        assert_eq!(log.plain(), IdentityRequest { identity }.into());
        assert!(!matches!(
            log.n2.last(),
            Some(ngap::Message::UeContextReleaseCommand(_))
        ));
    }
    recognized
}

/// TS 24.501 §4.4.2.5 and §4.4.6.
#[test]
fn a_phone_that_comes_back_needs_no_authentication() {
    for left in [true, false] {
        let (mut network, mut phone) = Network::registered();
        let old = network.id;
        let request = returning(&network);
        if left {
            network.leave();
            assert_eq!(network.amf().registration(supi()), None);
        }

        let asked = network.connect_in(1, phone.protect_initial(&request).unwrap());

        assert!(is_recognized(&asked));
        assert_eq!(asked.ausf, []);
        // The AMF did not know that the phone had left, so it ends that connection.
        match &asked.n2[..] {
            [] => assert!(left),
            [ngap::Message::UeContextReleaseCommand(command)] => {
                assert!(!left);
                let ran = RAN_ID;
                assert_eq!(command.ue_ids, UeNgapIds::Pair { amf: old, ran });
                let new = std::mem::replace(&mut network.id, old);
                network.leave();
                network.id = new;
            }
            other => panic!("unexpected {other:?}"),
        }
        let asked = network.answer_registration(&asked, Ok(()));
        let log = network.answer_access_data(&asked);
        let accept = open_accept(&mut phone, &log);
        // Only the container says which slices the phone wants.
        assert_eq!(accept.allowed_slices, Some(slices(&["3"])));
        let guti = accept.guti.unwrap();
        assert_ne!(MobileIdentity::Guti(guti), request.identity);
        let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
            panic!("unexpected {:?}", log.n2);
        };
        // The request had the count 2, after two messages on the first connection.
        assert_eq!(setup.key.as_bytes(), KGnb::derive(&k_amf(), 2).as_bytes());
        network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
        assert_eq!(network.amf().registration(supi()).unwrap().guti, guti);
        assert_eq!(network.amf().connected_phones(), 1);

        // The old temporary identity belongs to nobody any more.
        let log = network.connect_in(1, phone.protect_initial(&request).unwrap());
        assert!(!is_recognized(&log));
    }
}

#[test]
fn a_phone_that_does_not_prove_who_it_is_does_no_harm() {
    let (mut network, mut phone) = Network::registered();
    let genuine = returning(&network);
    network.leave();
    let MobileIdentity::Guti(guti) = genuine.identity else {
        panic!("no temporary identity");
    };
    let mut elsewhere = guti;
    elsewhere.guami = "999-70-010042".parse().unwrap();
    let mut nobody = guti;
    nobody.tmsi.0 ^= 1;
    let with = |identity| RegistrationRequest {
        identity: MobileIdentity::Guti(identity),
        ..genuine.clone()
    };
    let other_keys = RegistrationRequest {
        key_set: KeySet::native(1),
        ..genuine.clone()
    };
    let no_keys = RegistrationRequest {
        key_set: None,
        ..genuine.clone()
    };
    let mut stranger =
        SecurityContext::new(Side::Phone, &KAmf::from_bytes([0; 32]), NasAlgorithm::Aes);
    let forged = stranger.protect_initial(&genuine).unwrap();
    // Only these get as far as a check that fails.
    for (octets, checked) in [
        (forged, true),
        (encoded(genuine.clone()), true),
        (phone.protect_initial(&with(elsewhere)).unwrap(), false),
        (phone.protect_initial(&with(nobody)).unwrap(), false),
        (phone.protect_initial(&other_keys).unwrap(), false),
        (phone.protect_initial(&no_keys).unwrap(), false),
    ] {
        let log = network.connect_in(1, octets);
        assert!(!is_recognized(&log));
        let failed = matches!(log.reported.last(), Some(Event::UnreadableNas { .. }));
        assert_eq!(failed, checked);
    }

    let octets = phone.protect_initial(&genuine).unwrap();
    assert!(is_recognized(&network.connect_in(1, octets.clone())));
    // Nobody can use a copy.
    assert!(!is_recognized(&network.connect_in(1, octets)));
}

/// The AMF reads the request, authenticates the phone and asks for the whole request.
#[test]
fn a_phone_whose_request_was_changed_can_still_register() {
    let (mut network, mut phone) = Network::registered();
    let request = returning(&network);
    network.leave();
    let mut octets = phone.protect_initial(&request).unwrap();
    *octets.last_mut().unwrap() ^= 1;
    assert!(!is_recognized(&network.connect_in(1, octets)));
    let identity = Some(suci());
    let asked = network.say(IdentityResponse { identity });
    let log = network.authenticate(&asked);

    let mut new = self::phone(NasAlgorithm::Aes);
    let Ok(nas::Message::SecurityModeCommand(command)) = new.open(log.nas()) else {
        panic!("no command");
    };
    assert!(command.resend_request);
    assert_eq!(command.key_set, KeySet::native(1).unwrap());
    let container = Some(NasContainer(encoded(request)));
    let log = network.finish(&mut new, SecurityModeComplete { container });
    let accept = open_accept(&mut new, &log);
    assert_eq!(accept.allowed_slices, Some(slices(&["3"])));
}

#[test]
fn a_phone_can_come_back_after_its_registration_was_cut_off() {
    let (mut network, mut phone) = Network::registered();
    let request = returning(&network);
    network.leave();
    // While the UDM is asked.
    for _ in 0..2 {
        let log = network.connect_in(1, phone.protect_initial(&request).unwrap());
        assert!(is_recognized(&log));
        network.n2(setup(1, "999-70"));
        assert_eq!(network.amf().connected_phones(), 0);
    }
}

#[test]
fn a_new_authentication_replaces_the_keys_of_a_phone_that_left() {
    let (mut network, mut phone) = Network::registered();
    let old = returning(&network);
    network.leave();
    let asked = network.connect(request());
    network.give_challenge(&asked);
    let asked = network.respond();
    network.confirm(&asked, Ok(genuine()));
    let log = network.connect_in(1, phone.protect_initial(&old).unwrap());
    assert!(!is_recognized(&log));
}

#[test]
fn a_known_phone_is_rejected_under_protection() {
    let update = RegistrationKind::MobilityUpdate;
    let (mut network, mut phone) = Network::registered();
    let request = returning(&network);
    network.leave();
    let faulty = RegistrationRequest {
        kind: update,
        ..request.clone()
    };
    let log = network.connect_in(1, phone.protect_initial(&faulty).unwrap());
    let cause = GmmCause::UeIdentityCannotBeDerived;
    let reject = RegistrationReject { cause }.into();
    assert_eq!(phone.open(log.nas()), Ok(reject));
    network.assert_released();
    // It has to start from the beginning.
    let log = network.connect_in(1, phone.protect_initial(&request).unwrap());
    assert!(!is_recognized(&log));
}

/// At every point of a registration.
#[test]
fn a_saved_amf_goes_on_like_the_original() {
    let mut network = Network::new();
    let mut phone = phone(NasAlgorithm::Aes);
    let save = |network: &mut Network| {
        let saved = serde_json::to_string(&network.sim).unwrap();
        let restored: Sim<Amf> = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.node(AMF).unwrap(), network.amf());
        network.sim = restored;
    };
    let log = network.connect(RegistrationRequest {
        identity: guti(),
        ..request()
    });
    assert_eq!(log.ausf, []);
    save(&mut network);
    let identity = Some(suci());
    let asked = network.say(IdentityResponse { identity });
    save(&mut network);
    network.give_challenge(&asked);
    save(&mut network);
    let asked = network.respond();
    save(&mut network);
    let log = network.confirm(&asked, Ok(genuine()));
    phone.open(log.nas()).unwrap();
    save(&mut network);
    let complete = SecurityModeComplete::default().into();
    let asked = network.uplink(phone.protect(&complete).unwrap());
    save(&mut network);
    let asked = network.answer_registration(&asked, Ok(()));
    save(&mut network);
    let log = network.answer_access_data(&asked);
    open_accept(&mut phone, &log);
    save(&mut network);
    network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
    save(&mut network);
    assert!(network.amf().registration(supi()).is_some());

    let request = returning(&network);
    network.leave();
    save(&mut network);
    let log = network.connect_in(1, phone.protect_initial(&request).unwrap());
    assert!(is_recognized(&log));
}

#[test]
fn every_message_can_leave_its_keys_out() {
    let confirmed = |k_seaf| {
        let result = Ok(Confirmation::Success { k_seaf, supi: None });
        let id = RequestId(0);
        Sent::Nausf(nausf::Message::ConfirmResponse(Response { id, result }))
    };
    let data = |xres_star, k_ausf| {
        let vector = HomeVector {
            challenge: CHALLENGE,
            xres_star,
            k_ausf,
        };
        let result = Ok(AuthData { vector, supi: None });
        let id = RequestId(0);
        Sent::Nudm(nudm::Message::GenerateAuthDataResponse(Response {
            id,
            result,
        }))
    };
    let setup = |key| {
        let request = InitialContextSetupRequest {
            amf_ue_id: 1.try_into().unwrap(),
            ran_ue_id: RAN_ID,
            guami: "999-70-010041".parse().unwrap(),
            allowed_slices: slices(&["1"]),
            security_capabilities: UeSecurityCapabilities {
                nr_encryption: 0,
                nr_integrity: 0,
                eutra_encryption: 0,
                eutra_integrity: 0,
            },
            key: ngap::KGnb::from_bytes(key),
            nas: None,
        };
        Sent::N2(ngap::Message::from(request).encode().unwrap())
    };
    assert_eq!(setup([6; 32]).without_keys(), setup([0; 32]));
    assert_eq!(
        confirmed(KSeaf::from_bytes([3; 32])).without_keys(),
        confirmed(KSeaf::left_out())
    );
    assert_eq!(
        data(ResStar::from_bytes([4; 16]), KAusf::from_bytes([5; 32])).without_keys(),
        data(ResStar::left_out(), KAusf::left_out())
    );
}
