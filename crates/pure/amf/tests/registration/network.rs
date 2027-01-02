//! The AMF, and a way to play the phone, the gNB, the AUSF and the UDM.

use std::time::Duration;

use rusty_core_amf::{
    Amf, BACK_OFF, Config, Event, Failure, Limits, Message as Sent, PERIODIC_UPDATE, Rest,
    SmfChoice,
};
use rusty_core_codec::{
    nas::{
        self, AuthenticationResponse, IdentityRequest, IdentityType, KeySet, MobileIdentity,
        NasContainer, RegistrationComplete, RegistrationKind, RegistrationRequest, SecurityContext,
        SecurityModeComplete, Side, UeSecurityCapability,
    },
    ngap::{
        self, AmfUeNgapId, Cause, CellIdentity, GlobalGnbId, InitialUeMessage, NasPdu,
        NgSetupRequest, PagingDrx, PlmnSupport, RanUeNgapId, RrcEstablishmentCause, SupportedTa,
        UeContextReleaseComplete, UplinkNasTransport, UserLocation,
    },
    sbi::{
        self, Challenge, Request, RequestId, Response,
        namf::{self, N1N2MessageTransfer},
        nausf::{self, AuthCtxId, Authentication, Confirmation, Method},
        neir, nnsacf, nnssf, npcf,
        nsmf::{self, SmContextRef},
        nudm::{self, AccessData, SubscribedSlices},
    },
    session::{Ambr, BitRate, SliceRate, SliceRates},
};
use rusty_core_crypto::{
    NasAlgorithm,
    key::{HresStar, KAmf, KSeaf, ResStar},
};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{GnbId, PduSessionId, Snssai, Supi, Tac, Tai, collections::BTreeMap};

pub(crate) const AMF: NodeId = NodeId::new(1, 0);
pub(crate) const GNB: NodeId = NodeId::new(2, 0);
pub(crate) const OTHER_GNB: NodeId = NodeId::new(2, 1);
pub(crate) const AUSF: NodeId = NodeId::new(3, 0);
pub(crate) const UDM: NodeId = NodeId::new(4, 0);
pub(crate) const EIR: NodeId = NodeId::new(9, 0);
/// Serves slice 1.
pub(crate) const SMF: NodeId = NodeId::new(5, 0);
/// Serves slice 3. Nobody serves slice 2.
pub(crate) const OTHER_SMF: NodeId = NodeId::new(5, 1);
pub(crate) const NSACF: NodeId = NodeId::new(11, 0);
pub(crate) const NSSF: NodeId = NodeId::new(6, 0);
pub(crate) const PCF: NodeId = NodeId::new(7, 0);

/// Stands in a [`N1N2MessageTransfer`] for the context that the SMF named last for the session.
pub(crate) const CURRENT: SmContextRef = SmContextRef(u64::MAX);
/// Stands for the number of any [`N1N2MessageTransfer`] in the answer to it.
pub(crate) const TRANSFER: RequestId = RequestId(7);

/// The number that the gNB gives the first phone.
pub(crate) const RAN_ID: RanUeNgapId = RanUeNgapId(5);
pub(crate) const CHALLENGE: Challenge = Challenge {
    rand: [1; 16],
    autn: [2; 16],
};
pub(crate) const RES_STAR: [u8; 16] = [3; 16];
pub(crate) const K_SEAF: [u8; 32] = [4; 32];
/// What an authentication gives after [`genuine_again`].
pub(crate) const NEW_K_SEAF: [u8; 32] = [5; 32];
pub(crate) const CONTEXT: AuthCtxId = AuthCtxId(9);
pub(crate) const UNKNOWN_TYPE: [u8; 4] = [0x7E, 0, 0xFF, 0];

pub(crate) fn supi() -> Supi {
    "imsi-999700000000001".parse().unwrap()
}

pub(crate) fn suci() -> MobileIdentity {
    MobileIdentity::Suci("suci-0-999-70-0-0-0-0000000001".parse().unwrap())
}

pub(crate) fn guti() -> MobileIdentity {
    MobileIdentity::Guti("5g-guti-9997001004100000001".parse().unwrap())
}

pub(crate) fn slices(texts: &[&str]) -> Vec<Snssai> {
    texts.iter().map(|text| text.parse().unwrap()).collect()
}

pub(crate) fn capability() -> UeSecurityCapability {
    UeSecurityCapability::nr(0xA0, 0x20)
}

/// What a phone without keys sends first: no slices, as those need protection.
pub(crate) fn request() -> RegistrationRequest {
    RegistrationRequest {
        kind: RegistrationKind::Initial,
        follow_on: false,
        key_set: None,
        identity: suci(),
        security_capability: Some(capability()),
        requested_slices: None,
        reads_extended_refusals: false,
        sessions: None,
        container: None,
    }
}

pub(crate) fn whole_request(slices: Vec<Snssai>) -> SecurityModeComplete {
    let request = RegistrationRequest {
        requested_slices: Some(slices),
        ..request()
    };
    SecurityModeComplete {
        container: Some(NasContainer(encoded(request))),
    }
}

pub(crate) fn encoded(message: impl Into<nas::Message>) -> Vec<u8> {
    message.into().encode().unwrap()
}

/// From a gNB that supports slices 1 to 3 in area 1, and only 2 in area 2.
pub(crate) fn setup(number: u32, plmn: &str) -> NgSetupRequest {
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

pub(crate) fn location(area: u32) -> UserLocation {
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

pub(crate) fn first_message(area: u32, nas: Vec<u8>) -> InitialUeMessage {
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
pub(crate) struct Log {
    /// To a gNB.
    pub n2: Vec<ngap::Message>,
    pub ausf: Vec<nausf::Message>,
    pub udm: Vec<nudm::Message>,
    /// To the SMF of slice 1.
    pub smf: Vec<Sent>,
    pub other_smf: Vec<Sent>,
    /// The numbers of the messages of SMFs that have their answer.
    pub transfers: Vec<RequestId>,
    pub nssf: Vec<nnssf::Message>,
    pub eir: Vec<neir::Message>,
    pub nsacf: Vec<nnsacf::Message>,
    pub pcf: Vec<npcf::Message>,
    pub reported: Vec<Event>,
    /// The reports that are only there to be counted.
    pub counted: Vec<Event>,
}

impl Observer<Amf> for Log {
    fn event(&mut self, event: &RunEvent<'_, Sent, rusty_core_amf::Timer, Event>) {
        match event.kind {
            EventKind::Sent { to, message } if event.node == AMF => match message.with_keys() {
                Sent::N2(octets) => self.n2.push(ngap::Message::decode(octets).unwrap().message),
                Sent::Nausf(message) => self.ausf.push(message.clone()),
                Sent::Nudm(message) => self.udm.push(message.clone()),
                Sent::Nnssf(message) => self.nssf.push(message.clone()),
                Sent::Neir(message) => self.eir.push(message.clone()),
                Sent::Nnsacf(message) => self.nsacf.push(message.clone()),
                Sent::Npcf(message) => self.pcf.push(message.clone()),
                message @ (Sent::Command(_) | Sent::N2Lost | Sent::Overloaded(_)) => {
                    panic!("the AMF sent {message:?}")
                }
                message @ (Sent::Namf(_) | Sent::Nsmf(_)) => {
                    let log = match to {
                        SMF => &mut self.smf,
                        OTHER_SMF => &mut self.other_smf,
                        _ => panic!("{to:?} is no SMF"),
                    };
                    let mut message = message.clone();
                    if let Sent::Namf(namf::Message::N1N2MessageTransferResponse(response)) =
                        &mut message
                    {
                        self.transfers.push(response.id);
                        response.id = TRANSFER;
                    }
                    log.push(message);
                }
            },
            EventKind::Reported(report) => match report {
                Event::RegistrationRequested { .. }
                | Event::RegistrationAccepted(_)
                | Event::RegisteredPhones(_) => self.counted.push(report.clone()),
                _ => self.reported.push(report.clone()),
            },
            _ => {}
        }
    }
}

impl Log {
    /// The NAS message that came first, without anything else that was sent.
    pub(crate) fn nas(&self) -> &[u8] {
        match self.n2.first() {
            Some(ngap::Message::DownlinkNasTransport(message)) => &message.nas.0,
            other => panic!("no NAS message but {other:?}"),
        }
    }

    pub(crate) fn plain(&self) -> nas::Message {
        nas::Message::decode(self.nas()).unwrap()
    }

    /// Why the gNB was told to let the phone go.
    pub(crate) fn release_cause(&self) -> Cause {
        match self.n2.last() {
            Some(ngap::Message::UeContextReleaseCommand(command)) => command.cause.unwrap(),
            other => panic!("not released but {other:?}"),
        }
    }

    pub(crate) fn failure(&self) -> Failure {
        let mut reasons = self.reported.iter().filter_map(|event| match event {
            Event::NotRegistered { reason, .. } => Some(*reason),
            _ => None,
        });
        let reason = reasons.next().expect("a failure");
        assert_eq!(reasons.next(), None);
        reason
    }

    pub(crate) fn assert_silent(&self) {
        assert_eq!(self.n2, []);
        assert_eq!(self.ausf, []);
        assert_eq!(self.udm, []);
        assert_eq!(self.smf, []);
        assert_eq!(self.other_smf, []);
        assert_eq!(self.nssf, []);
        assert_eq!(self.eir, []);
        assert_eq!(self.nsacf, []);
        assert_eq!(self.pcf, []);
    }
}

/// The AMF, and what the others know about the one phone that connects.
pub(crate) struct Network {
    pub sim: Sim<Amf>,
    pub id: AmfUeNgapId,
    /// How often a phone connected.
    pub connections: u64,
    /// Why phones connect.
    pub cause: RrcEstablishmentCause,
    /// The number of the last subscription to the slices.
    pub subscription: Option<sbi::RequestId>,
    pub smfs: Smfs,
}

/// What the SMFs know.
#[derive(Clone, Default)]
pub(crate) struct Smfs {
    /// The sessions that they were asked to open.
    asked: BTreeMap<RequestId, PduSessionId>,
    contexts: BTreeMap<PduSessionId, SmContextRef>,
    /// How many messages they sent on their own.
    transfers: u64,
    /// What they have to answer, and since when.
    open: BTreeMap<RequestId, (NodeId, nsmf::Message, Time)>,
    /// Whether they say only what a test has them say.
    pub are_silent: bool,
}

/// Before the AMF asks again.
const SMF_ANSWERS_AFTER: Duration = Duration::from_millis(1900);

/// What an SMF says that does what it is told. It answers a request for a new session only if a
/// test has it do so.
fn plain_answer(question: &nsmf::Message) -> Option<nsmf::Message> {
    Some(match question {
        nsmf::Message::UpdateSmContext(request) => {
            let result = Ok(nsmf::Updated::default());
            nsmf::Message::UpdateSmContextResponse(request.respond(result))
        }
        nsmf::Message::ReleaseSmContext(request) => {
            nsmf::Message::ReleaseSmContextResponse(request.respond(Ok(())))
        }
        _ => return None,
    })
}

/// The number that the gNB gives a phone. Both sides count up, so the numbers of the AMF
/// lead to those of the gNB.
fn ran_id(id: AmfUeNgapId) -> RanUeNgapId {
    let count = u32::try_from(id.get()).unwrap();
    RanUeNgapId(RAN_ID.0 + count - 1)
}

/// It chooses SMFs for the slices 1 and 3, and no others.
pub(crate) fn config() -> Config {
    Config {
        rest: Rest::No,
        name: "amf-1".try_into().unwrap(),
        guami: "999-70-010041".parse().unwrap(),
        slices: slices(&["1", "2", "3", "4"]),
        gnbs: None,
        limits: None,
        back_off: Some(BACK_OFF),
        // Most tests look at what one phone and its gNB hear.
        ask_gnbs: None,
        ciphering: NasAlgorithm::Aes,
        periodic_update: PERIODIC_UPDATE,
        ausf: AUSF,
        udm: UDM,
        nssf: None,
        eir: None,
        nsacf: None,
        pcf: None,
        smfs: [("1", SMF, "internet"), ("3", OTHER_SMF, "company")]
            .map(|(slice, smf, dnn)| {
                let default_dnn = dnn.parse().unwrap();
                let choice = SmfChoice {
                    smf,
                    default_dnn,
                    needs_gnb: smf == SMF,
                };
                (slice.parse().unwrap(), choice)
            })
            .into(),
    }
}

impl Network {
    pub(crate) fn new() -> Self {
        Self::with(NasAlgorithm::Aes)
    }

    pub(crate) fn with(ciphering: NasAlgorithm) -> Self {
        Self::with_limits(ciphering, None)
    }

    pub(crate) fn with_limits(ciphering: NasAlgorithm, limits: Option<Limits>) -> Self {
        Self::with_nssf(ciphering, limits, None)
    }

    pub(crate) fn with_nssf(
        ciphering: NasAlgorithm,
        limits: Option<Limits>,
        nssf: Option<NodeId>,
    ) -> Self {
        Self::with_config(Config {
            ciphering,
            limits,
            nssf,
            ..config()
        })
    }

    /// With an equipment identity register.
    pub(crate) fn with_eir() -> Self {
        Self::with_config(Config {
            eir: Some(EIR),
            ..config()
        })
    }

    pub(crate) fn with_pcf() -> Self {
        Self::with_config(Config {
            pcf: Some(PCF),
            ..config()
        })
    }

    pub(crate) fn with_config(config: Config) -> Self {
        Self::started_at(Time::ZERO, Amf::new(config).unwrap())
    }

    /// The AMF starts then, and the gNBs know it at once.
    pub(crate) fn started_at(start: Time, amf: Amf) -> Self {
        let mut sim = Sim::new(1);
        sim.insert(AMF, amf, start).unwrap();
        sim.run_until(start, &mut Log::default());
        let mut network = Self {
            sim,
            id: 1.try_into().unwrap(),
            connections: 0,
            cause: RrcEstablishmentCause::MoSignalling,
            subscription: None,
            smfs: Smfs::default(),
        };
        network.n2_from(GNB, setup(1, "999-70"));
        network.n2_from(OTHER_GNB, setup(2, "999-70"));
        network
    }

    /// The number that the gNB gave the phone.
    pub(crate) fn ran_id(&self) -> RanUeNgapId {
        ran_id(self.id)
    }

    pub(crate) fn amf(&self) -> &Amf {
        self.sim.node(AMF).unwrap()
    }

    pub(crate) fn send(&mut self, from: NodeId, message: Sent) -> Log {
        if let Sent::Nsmf(nsmf::Message::CreateSmContextResponse(Response { id, result, .. })) =
            &message
            && let Some((session, created)) = self.smfs.asked.get(id).zip(result.as_ref().ok())
        {
            self.smfs.contexts.insert(*session, created.context);
        }
        if let Sent::Nsmf(
            nsmf::Message::UpdateSmContextResponse(Response { id, .. })
            | nsmf::Message::ReleaseSmContextResponse(Response { id, .. }),
        ) = &message
        {
            self.smfs.open.remove(id);
        }
        let mut log = Log::default();
        self.sim.send(from, AMF, message, &mut log);
        self.sim.run_until(self.sim.now(), &mut log);
        self.note_questions(&log);
        log
    }

    /// Remembers what the SMFs were asked.
    fn note_questions(&mut self, log: &Log) {
        let now = self.sim.now();
        for (smf, asked) in [(SMF, &log.smf), (OTHER_SMF, &log.other_smf)] {
            for message in asked {
                let Sent::Nsmf(message) = message else {
                    continue;
                };
                let id = match message {
                    nsmf::Message::CreateSmContext(request) => {
                        let session = request.operation.session;
                        self.smfs.asked.insert(request.id, session);
                        continue;
                    }
                    nsmf::Message::UpdateSmContext(request) => request.id,
                    nsmf::Message::ReleaseSmContext(request) => request.id,
                    _ => continue,
                };
                let question = (smf, message.clone(), now);
                self.smfs.open.entry(id).or_insert(question);
            }
        }
    }

    /// An SMF has something on its own.
    pub(crate) fn transfer(&mut self, smf: NodeId, mut operation: N1N2MessageTransfer) -> Log {
        if operation.context == CURRENT
            && let Some(known) = self.smfs.contexts.get(&operation.session)
        {
            operation.context = *known;
        }
        self.smfs.transfers += 1;
        let id = RequestId(self.smfs.transfers);
        let message = namf::Message::N1N2MessageTransfer(Request { id, operation });
        self.send(smf, Sent::Namf(message))
    }

    pub(crate) fn wait(&mut self, time: Duration) -> Log {
        let end = self.sim.now().after(time);
        let mut log = Log::default();
        if !self.smfs.are_silent {
            while let Some((&id, (smf, question, since))) = self.smfs.open.first_key_value() {
                let time = since.after(SMF_ANSWERS_AFTER).max(self.sim.now());
                if time > end {
                    break;
                }
                let (smf, answer) = (*smf, plain_answer(question));
                self.smfs.open.remove(&id);
                self.sim.run_until(time, &mut log);
                if let Some(answer) = answer {
                    self.sim.send(smf, AMF, Sent::Nsmf(answer), &mut log);
                    self.sim.run_until(time, &mut log);
                }
                self.note_questions(&log);
            }
        }
        self.sim.run_until(end, &mut log);
        self.note_questions(&log);
        log
    }

    pub(crate) fn n2_from(&mut self, gnb: NodeId, message: impl Into<ngap::Message>) -> Log {
        self.send(gnb, Sent::N2(message.into().encode().unwrap()))
    }

    pub(crate) fn n2(&mut self, message: impl Into<ngap::Message>) -> Log {
        self.n2_from(GNB, message)
    }

    pub(crate) fn connect_in(&mut self, area: u32, nas: Vec<u8>) -> Log {
        self.connections += 1;
        let expected = self.connections.try_into().unwrap();
        let log = self.n2(InitialUeMessage {
            ran_ue_id: ran_id(expected),
            establishment_cause: Some(self.cause),
            ..first_message(area, nas)
        });
        let Some(Event::PhoneConnected { phone, gnb: GNB }) = log.reported.first() else {
            panic!("not connected: {:?}", log.reported);
        };
        assert_eq!(*phone, expected);
        self.id = expected;
        log
    }

    pub(crate) fn connect(&mut self, message: impl Into<nas::Message>) -> Log {
        self.connect_in(1, encoded(message))
    }

    pub(crate) fn uplink(&mut self, nas: Vec<u8>) -> Log {
        self.n2(UplinkNasTransport {
            amf_ue_id: self.id,
            ran_ue_id: self.ran_id(),
            nas: NasPdu(nas),
            location: Some(location(1)),
        })
    }

    pub(crate) fn say(&mut self, message: impl Into<nas::Message>) -> Log {
        self.uplink(encoded(message))
    }

    pub(crate) fn give_challenge(&mut self, asked: &Log) -> Log {
        let [nausf::Message::Authenticate(question)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        let result = Ok(Authentication {
            context: CONTEXT,
            method: Method::FiveGAka {
                challenge: CHALLENGE,
                hxres_star: HresStar::derive(&CHALLENGE.rand, &ResStar::from_bytes(RES_STAR)),
            },
        });
        let answer = nausf::Message::AuthenticateResponse(question.respond(result));
        self.send(AUSF, Sent::Nausf(answer))
    }

    pub(crate) fn confirm(
        &mut self,
        asked: &Log,
        result: Result<Confirmation, nausf::Error>,
    ) -> Log {
        let [nausf::Message::Confirm(question)] = &asked.ausf[..] else {
            panic!("unexpected {:?}", asked.ausf);
        };
        let answer = nausf::Message::ConfirmResponse(question.respond(result));
        self.send(AUSF, Sent::Nausf(answer))
    }

    pub(crate) fn respond(&mut self) -> Log {
        self.say(AuthenticationResponse::ResStar(RES_STAR))
    }

    /// From a challenge to a Security Mode Command.
    pub(crate) fn authenticate(&mut self, asked: &Log) -> Log {
        self.give_challenge(asked);
        let asked = self.respond();
        self.confirm(&asked, Ok(genuine()))
    }

    pub(crate) fn answer_registration(
        &mut self,
        asked: &Log,
        result: Result<(), nudm::Error>,
    ) -> Log {
        let [nudm::Message::RegisterAmf(question)] = &asked.udm[..] else {
            panic!("unexpected {:?}", asked.udm);
        };
        assert_eq!(question.operation.supi, supi());
        assert_eq!(question.operation.guami, "999-70-010041".parse().unwrap());
        let answer = nudm::Message::RegisterAmfResponse(question.respond(result));
        self.send(UDM, Sent::Nudm(answer))
    }

    /// The phone may use slice 1 without asking, and 2 to 4 if it asks.
    pub(crate) fn answer_access_data(&mut self, asked: &Log) -> Log {
        self.answer_with_limit(asked, None)
    }

    /// All its sessions together may use so much.
    pub(crate) fn answer_with_limit(&mut self, asked: &Log, ue_ambr: Option<Ambr>) -> Log {
        let subscribed = SubscribedSlices::new(slices(&["1"]), slices(&["2", "3", "4"]));
        let slices = subscribed.unwrap();
        self.answer_access_data_with(
            asked,
            Ok(AccessData {
                slices,
                ue_ambr,
                slice_rates: slice_rates(),
            }),
        )
    }

    pub(crate) fn answer_access_data_with(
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
    pub(crate) fn finish(
        &mut self,
        phone: &mut SecurityContext,
        complete: SecurityModeComplete,
    ) -> Log {
        let asked = self.uplink(phone.protect(&complete.into()).unwrap());
        let asked = self.answer_registration(&asked, Ok(()));
        self.answer_access_data(&asked)
    }

    /// Until the phone has the Security Mode Command, with its side of the keys.
    pub(crate) fn secured() -> (Self, SecurityContext) {
        Self::new().secure()
    }

    pub(crate) fn secure(self) -> (Self, SecurityContext) {
        let mut network = self;
        let asked = network.connect(request());
        let log = network.authenticate(&asked);
        let mut phone = phone(NasAlgorithm::Aes);
        phone.open(log.nas()).unwrap();
        (network, phone)
    }

    /// With everything done, including what the phone says last.
    pub(crate) fn registered() -> (Self, SecurityContext) {
        Self::new().register()
    }

    pub(crate) fn register(self) -> (Self, SecurityContext) {
        let (mut network, mut phone) = self.secure();
        let log = network.finish(&mut phone, SecurityModeComplete::default());
        open_accept(&mut phone, &log);
        let log = network.uplink(phone.protect(&RegistrationComplete.into()).unwrap());
        assert!(matches!(log.reported[..], [Event::Registered { .. }]));
        (network, phone)
    }

    /// The gNB lets the phone go, and no phone is connected any more.
    pub(crate) fn assert_released(&mut self) {
        assert_eq!(self.amf().connected_phones(), 1);
        self.leave();
        assert_eq!(self.amf().connected_phones(), 0);
        assert_eq!(self.amf().registration(supi()), None);
    }

    /// The gNB says that the connection of the phone has ended.
    pub(crate) fn leave(&mut self) {
        let log = self.disconnect();
        assert_eq!(log.reported, [Event::PhoneReleased(self.id)]);
    }

    pub(crate) fn disconnect(&mut self) -> Log {
        self.n2(UeContextReleaseComplete {
            amf_ue_id: self.id,
            ran_ue_id: self.ran_id(),
            location: None,
            sessions: None,
            diagnostics: None,
        })
    }
}

pub(crate) fn genuine() -> Confirmation {
    success(K_SEAF)
}

/// Like [`genuine`], but with another key, as each authentication gives in a real network.
pub(crate) fn genuine_again() -> Confirmation {
    success(NEW_K_SEAF)
}

fn success(k_seaf: [u8; 32]) -> Confirmation {
    Confirmation::Success {
        k_seaf: KSeaf::from_bytes(k_seaf),
        supi: Some(supi()),
    }
}

pub(crate) fn k_amf() -> KAmf {
    derived(K_SEAF)
}

/// The key after [`genuine_again`].
pub(crate) fn new_k_amf() -> KAmf {
    derived(NEW_K_SEAF)
}

fn derived(k_seaf: [u8; 32]) -> KAmf {
    KAmf::derive(&KSeaf::from_bytes(k_seaf), "999700000000001", &[0, 0]).unwrap()
}

pub(crate) fn phone(ciphering: NasAlgorithm) -> SecurityContext {
    phone_with(&k_amf(), ciphering)
}

pub(crate) fn phone_with(k_amf: &KAmf, ciphering: NasAlgorithm) -> SecurityContext {
    SecurityContext::new(Side::Phone, k_amf, ciphering)
}

pub(crate) fn open_accept(phone: &mut SecurityContext, log: &Log) -> nas::RegistrationAccept {
    let [ngap::Message::InitialContextSetupRequest(setup)] = &log.n2[..] else {
        panic!("unexpected {:?}", log.n2);
    };
    match phone.open(&setup.nas.as_ref().unwrap().0) {
        Ok(nas::Message::RegistrationAccept(accept)) => accept,
        other => panic!("unexpected {other:?}"),
    }
}

/// What a phone says that was registered. It uses the keys of [`Network::registered`].
pub(crate) fn returning(network: &Network) -> RegistrationRequest {
    let guti = network.amf().registration(supi()).unwrap().guti;
    RegistrationRequest {
        key_set: KeySet::native(0),
        identity: MobileIdentity::Guti(guti),
        requested_slices: Some(slices(&["3"])),
        ..request()
    }
}

/// Whether the AMF goes on without asking the phone who it is.
pub(crate) fn is_recognized(log: &Log) -> bool {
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

/// What the subscription says about the first slice.
pub(crate) fn slice_rates() -> Option<SliceRates> {
    SliceRates::new([SliceRate {
        slice: "1".parse().unwrap(),
        most: Ambr {
            downlink: BitRate::new(5_000_000).unwrap(),
            uplink: BitRate::new(1_000_000).unwrap(),
        },
    }])
}
