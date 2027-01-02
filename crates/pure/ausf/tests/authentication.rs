//! A scripted AMF and a phone authenticate with the AUSF and the UDM.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{fmt::Write, num::NonZeroU8, time::Duration};

use rusty_core_ausf::{Ausf, Config, Event, Message, Timer};
use rusty_core_codec::{
    eap::{self, Packet},
    sbi::{
        Challenge, Request, RequestId, Response, Resynchronization, SupiOrSuci,
        nausf::{
            self, Answer, AuthCtxId, Authenticate, Authentication, Confirm, Confirmation,
            ContinueEap, EapStep, Error, Method,
        },
        nudm,
    },
};
use rusty_core_crypto::{
    EapKeys, Milenage, Profile,
    key::{CkPrime, HomeNetworkPrivateKey, HresStar, K, KAusf, KAut, KSeaf, Opc, Res, ResStar},
};
use rusty_core_node::{Ctx, EventKind, Input, Node, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{
    Plmn, ServingNetworkName, SmallMap, Supi,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_udm::{HomeNetworkKey, SequenceNumber, SubscribedSlices, Subscriber, Udm};
use serde::{Deserialize, Serialize};

const AUSF: NodeId = NodeId::new(1, 0);
const UDM: NodeId = NodeId::new(2, 0);
const AMF: NodeId = NodeId::new(3, 0);

const SUCI: &str = "suci-0-999-70-0-0-0-0000000001";
const SUPI: &str = "imsi-999700000000001";

/// The two functions of the home network.
#[derive(Clone, Serialize, Deserialize)]
enum Home {
    Ausf(Ausf),
    Udm(Udm),
}

#[derive(Clone, Debug, PartialEq)]
enum HomeEvent {
    Ausf(Event),
    Udm(rusty_core_udm::Event),
}

impl From<Event> for HomeEvent {
    fn from(event: Event) -> Self {
        Self::Ausf(event)
    }
}

impl From<rusty_core_udm::Event> for HomeEvent {
    fn from(event: rusty_core_udm::Event) -> Self {
        Self::Udm(event)
    }
}

/// The timers of both. The UDM has none.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct HomeTimer(Timer);

impl From<Timer> for HomeTimer {
    fn from(timer: Timer) -> Self {
        Self(timer)
    }
}

impl From<rusty_core_udm::Timer> for HomeTimer {
    fn from(timer: rusty_core_udm::Timer) -> Self {
        match timer {}
    }
}

impl Node for Home {
    type Message = Message;
    type Timer = HomeTimer;
    type Event = HomeEvent;

    fn handle(&mut self, input: Input<Message, HomeTimer>, ctx: &mut Ctx<'_, Self>) {
        match (self, input) {
            (_, Input::Start) => {}
            (Self::Ausf(ausf), Input::Message { from, message }) => {
                ctx.delegate(|ctx| ausf.handle(Input::Message { from, message }, ctx));
            }
            (Self::Ausf(ausf), Input::Timer(HomeTimer(timer))) => {
                ctx.delegate(|ctx| ausf.handle(Input::Timer(timer), ctx));
            }
            (Self::Udm(udm), Input::Message { from, message }) => {
                let Message::Nudm(message) = message else {
                    panic!("the UDM got {message:?}");
                };
                ctx.delegate(|ctx| udm.handle(Input::Message { from, message }, ctx));
            }
            (Self::Udm(_), Input::Timer(timer)) => panic!("the UDM got {timer:?}"),
        }
    }
}

/// What the AMF received, and what the AUSF reported.
#[derive(Default)]
struct Log {
    received: Vec<nausf::Message>,
    reported: Vec<Event>,
    /// Everything that happened, as somebody would show and store it.
    written: String,
}

impl Observer<Home> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, HomeTimer, HomeEvent>) {
        writeln!(self.written, "{event:?}").unwrap();
        if let EventKind::Sent { message, .. }
        | EventKind::Input(Input::Message { message, .. })
        | EventKind::Lost(Input::Message { message, .. }) = event.kind
        {
            self.written += &serde_json::to_string(&message.without_keys()).unwrap();
        }
        match event.kind {
            EventKind::Sent { to: AMF, message } => {
                if let Message::Nausf(message) = message.with_keys() {
                    self.received.push(message.clone());
                }
            }
            EventKind::Reported(HomeEvent::Ausf(report)) => self.reported.push(report.clone()),
            _ => {}
        }
    }
}

/// The SIM and the phone around it, on their side of TS 33.501 §6.1.3.2.
struct Phone {
    milenage: Milenage,
    last_sqn: u64,
}

/// What a phone has after a challenge.
struct Answered {
    k_ausf: KAusf,
    res_star: ResStar,
    k_seaf: KSeaf,
}

/// The same with EAP-AKA'.
struct EapAnswered {
    response: Packet,
    k_ausf: KAusf,
    k_aut: KAut,
    k_seaf: KSeaf,
    res: Res,
}

fn five_g_aka(authentication: &Authentication) -> (Challenge, HresStar) {
    match &authentication.method {
        Method::FiveGAka {
            challenge,
            hxres_star,
        } => (*challenge, hxres_star.clone()),
        Method::Eap(packet) => panic!("EAP: {packet:?}"),
    }
}

/// The first request of an authentication with EAP.
fn eap_request(authentication: &Authentication) -> &Packet {
    match &authentication.method {
        Method::Eap(packet) => packet,
        Method::FiveGAka { .. } => panic!("5G-AKA"),
    }
}

impl Phone {
    fn new(k: u8) -> Self {
        Self {
            milenage: Milenage::new(&K::from_bytes([k; 16]), &Opc::from_bytes([2; 16])),
            last_sqn: 0,
        }
    }

    /// `None` if the phone does not believe that its home network asks.
    fn answer(&mut self, authentication: &Authentication, network: &str) -> Option<Answered> {
        let Challenge { rand, autn } = five_g_aka(authentication).0;
        let hidden_sqn = self.accept(&rand, autn)?;
        let rand = &rand;
        let (ck, ik) = (self.milenage.f3(rand), self.milenage.f4(rand));
        let res = self.milenage.f2(rand);
        let k_ausf = KAusf::derive(&ck, &ik, network, hidden_sqn).unwrap();
        Some(Answered {
            res_star: ResStar::derive(&ck, &ik, network, rand, &res).unwrap(),
            k_seaf: KSeaf::derive(&k_ausf, network).unwrap(),
            k_ausf,
        })
    }

    /// The same with EAP-AKA'.
    fn answer_eap(&mut self, request: &Packet) -> Option<EapAnswered> {
        let Ok(eap::Message::ChallengeRequest(challenge)) = eap::Message::read(request) else {
            panic!("no challenge in {request:?}");
        };
        assert_eq!(challenge.kdfs, [eap::KDF]);
        assert_eq!(challenge.network, NAME.as_bytes());
        let rand = challenge.rand;
        let hidden_sqn = self.accept(&rand, challenge.autn)?;
        let (ck, ik) = (self.milenage.f3(&rand), self.milenage.f4(&rand));
        let (ck, ik) = CkPrime::derive(&ck, &ik, NAME, hidden_sqn).unwrap();
        let EapKeys { k_aut, k_ausf } = EapKeys::derive(&ck, &ik, &SUPI["imsi-".len()..]);
        assert!(request.is_authentic(&k_aut));
        let res = self.milenage.f2(&rand);
        Some(EapAnswered {
            response: eap::challenge_response(request.identifier(), &res, &k_aut),
            k_seaf: KSeaf::derive(&k_ausf, NAME).unwrap(),
            k_ausf,
            k_aut,
            res,
        })
    }

    /// Checks AUTN, and returns the hidden sequence number.
    fn accept(&mut self, rand: &[u8; 16], autn: [u8; 16]) -> Option<[u8; 6]> {
        let hidden_sqn: [u8; 6] = autn[..6].try_into().unwrap();
        let amf: [u8; 2] = autn[6..8].try_into().unwrap();
        let sqn = self.milenage.f5(rand).mask(hidden_sqn);
        if self.milenage.f1(rand, sqn, amf).as_bytes() != &autn[8..] {
            return None;
        }
        assert_eq!(amf[0] & 0x80, 0x80, "the separation bit is missing");
        let sqn = sqn
            .iter()
            .fold(0, |sqn, octet| sqn << 8 | u64::from(*octet));
        assert!(sqn > self.last_sqn, "the challenge is not new");
        self.last_sqn = sqn;
        Some(hidden_sqn)
    }

    /// AUTS, which says that the last challenge had to have a higher number than this one.
    fn synchronize(&mut self, rand: &[u8; 16], sqn: u64) -> [u8; 14] {
        self.last_sqn = sqn;
        let sqn = *sqn.to_be_bytes().last_chunk().unwrap();
        let hidden = self.milenage.f5_star(rand).mask(sqn);
        let mac = self.milenage.f1_star(rand, sqn, [0, 0]);
        let auts = [&hidden[..], mac.as_bytes()].concat();
        auts.try_into().unwrap()
    }
}

const NAME: &str = "5G:mnc070.mcc999.3gppnetwork.org";

fn supi() -> Supi {
    SUPI.parse().unwrap()
}

fn network(plmn: &str) -> ServingNetworkName {
    plmn.parse::<Plmn>().unwrap().into()
}

fn ausf() -> Ausf {
    Ausf::new(Config {
        udm: UDM,
        serving_networks: BTreeSet::from([network("999-70"), network("001-01")]),
    })
}

struct Core {
    sim: Sim<Home>,
    last_request: u64,
    /// See [`Log::written`].
    written: String,
}

impl Core {
    fn new() -> Self {
        Self::with(rusty_core_udm::Method::FiveGAka)
    }

    fn with_eap() -> Self {
        Self::with(rusty_core_udm::Method::EapAkaPrime)
    }

    fn with(method: rusty_core_udm::Method) -> Self {
        let mut core = Self::without_udm();
        let subscriber = Subscriber {
            authentication: rusty_core_udm::Authentication {
                method,
                k: K::from_bytes([1; 16]),
                opc: Opc::from_bytes([2; 16]),
                sqn: SequenceNumber::default(),
            },
            slices: SubscribedSlices::new(["1".parse().unwrap()], []).unwrap(),
            ue_ambr: None,
            data_networks: SmallMap::new(),
            slice_rates: None,
        };
        let key = HomeNetworkKey {
            profile: Profile::A,
            private_key: HomeNetworkPrivateKey::from_bytes([5; 32]),
        };
        let udm = Udm::new(
            BTreeMap::from([(supi(), subscriber)]),
            BTreeMap::from([(NonZeroU8::MIN, key)]),
        );
        core.sim.insert(UDM, Home::Udm(udm), Time::ZERO).unwrap();
        core
    }

    fn without_udm() -> Self {
        let mut sim = Sim::new(1);
        sim.insert(AUSF, Home::Ausf(ausf()), Time::ZERO).unwrap();
        Self {
            sim,
            last_request: 100,
            written: String::new(),
        }
    }

    fn ausf(&self) -> &Ausf {
        match self.sim.node(AUSF) {
            Some(Home::Ausf(ausf)) => ausf,
            _ => panic!("no AUSF"),
        }
    }

    fn udm(&self) -> &Udm {
        match self.sim.node(UDM) {
            Some(Home::Udm(udm)) => udm,
            _ => panic!("no UDM"),
        }
    }

    fn send(&mut self, from: NodeId, message: impl Into<Message>) -> Log {
        self.send_all(from, [message])
    }

    /// Sends messages that arrive at the same moment.
    fn send_all<const N: usize>(&mut self, from: NodeId, messages: [impl Into<Message>; N]) -> Log {
        let mut log = Log::default();
        for message in messages {
            self.sim.send(from, AUSF, message.into(), &mut log);
        }
        self.sim.run_until(self.sim.now(), &mut log);
        self.written += &log.written;
        log
    }

    fn wait(&mut self, time: Duration) -> Log {
        let mut log = Log::default();
        self.sim.run_until(self.sim.now().after(time), &mut log);
        log
    }

    fn request<O>(&mut self, operation: O) -> Request<O> {
        self.last_request += 1;
        Request {
            id: RequestId(self.last_request),
            operation,
        }
    }

    fn start(&mut self, identity: SupiOrSuci, plmn: &str) -> Result<Authentication, Error> {
        self.start_after(None, identity, plmn)
    }

    fn start_after(
        &mut self,
        resynchronization: Option<Resynchronization>,
        identity: SupiOrSuci,
        plmn: &str,
    ) -> Result<Authentication, Error> {
        let request = self.request(Authenticate {
            identity,
            serving_network: network(plmn),
            resynchronization,
        });
        let expected = request.id;
        let log = self.send(AMF, nausf::Message::Authenticate(request));
        let [nausf::Message::AuthenticateResponse(Response { id, result, .. })] = &log.received[..]
        else {
            panic!("unexpected {:?}", log.received);
        };
        assert_eq!(*id, expected);
        result.clone()
    }

    fn confirm(&mut self, context: AuthCtxId, answer: Answer) -> Result<Confirmation, Error> {
        let request = self.request(Confirm { context, answer });
        let expected = request.id;
        let log = self.send(AMF, nausf::Message::Confirm(request));
        let [nausf::Message::ConfirmResponse(Response { id, result, .. })] = &log.received[..]
        else {
            panic!("unexpected {:?}", log.received);
        };
        assert_eq!(*id, expected);
        result.clone()
    }

    fn go_on(&mut self, context: AuthCtxId, packet: Option<Packet>) -> Result<EapStep, Error> {
        let request = self.request(ContinueEap { context, packet });
        let expected = request.id;
        let log = self.send(AMF, nausf::Message::ContinueEap(request));
        let [nausf::Message::ContinueEapResponse(Response { id, result, .. })] = &log.received[..]
        else {
            panic!("unexpected {:?}", log.received);
        };
        assert_eq!(*id, expected);
        result.clone()
    }

    /// Whether the UDM recorded a success, a failure or nothing.
    fn recorded(&self) -> Option<bool> {
        let event = self.udm().last_authentication(supi(), network("999-70"))?;
        assert_eq!(event.time, self.sim.now().since(Time::ZERO));
        Some(event.success)
    }
}

fn suci() -> SupiOrSuci {
    SupiOrSuci::Suci(SUCI.parse().unwrap())
}

#[test]
fn a_phone_with_the_right_key_is_authenticated() {
    let mut core = Core::new();
    core.wait(Duration::from_secs(3));
    let mut phone = Phone::new(1);
    let started = core.start(suci(), "999-70").unwrap();
    let Answered {
        res_star, k_seaf, ..
    } = phone.answer(&started, NAME).unwrap();
    // The serving network's own check, before it asks the home network.
    let (challenge, hxres_star) = five_g_aka(&started);
    let derived = HresStar::derive(&challenge.rand, &res_star);
    assert_eq!(derived, hxres_star);
    assert_eq!(core.recorded(), None);

    let result = core.confirm(started.context, Answer::ResStar(res_star));
    let supi = Some(supi());
    assert_eq!(result, Ok(Confirmation::Success { k_seaf, supi }));
    assert_eq!(core.recorded(), Some(true));
    assert!(core.ausf().is_idle());
}

/// The octets in the ways that `Debug` and JSON write them.
fn spellings(key: &[u8]) -> [String; 3] {
    let list = |separator, write: fn(&u8) -> String| {
        let octets: Vec<_> = key.iter().map(write).collect();
        octets.join(separator)
    };
    let hex = list("", |octet| format!("{octet:02x}"));
    let decimal = |separator| list(separator, u8::to_string);
    [hex, decimal(", "), decimal(",")]
}

#[test]
fn no_key_gets_into_what_is_shown_or_stored() {
    let mut core = Core::new();
    let started = core.start(suci(), "999-70").unwrap();
    let (challenge, hxres_star) = five_g_aka(&started);
    let answered = Phone::new(1).answer(&started, NAME).unwrap();
    let answer = Answer::ResStar(answered.res_star.clone());
    core.confirm(started.context, answer).unwrap();

    let secrets: [&[u8]; 6] = [
        &[1; 16], // K
        &[2; 16], // OPc
        answered.k_ausf.as_bytes(),
        answered.k_seaf.as_bytes(),
        answered.res_star.as_bytes(),
        hxres_star.as_bytes(),
    ];
    let snapshot = serde_json::to_string(&core.sim).unwrap();
    assert!(snapshot.contains(&spellings(secrets[0])[0]), "{snapshot}");
    for text in secrets.into_iter().flat_map(spellings) {
        assert!(!core.written.contains(&text), "{text}: {}", core.written);
    }
    // The messages are there, with zeros for the keys.
    let without_key = format!(r#""k_seaf":"{:064}""#, 0);
    assert!(core.written.contains(&without_key), "{}", core.written);
    let rand = &spellings(&challenge.rand)[2];
    assert!(core.written.contains(rand), "{}", core.written);
}

#[test]
fn a_phone_known_by_its_supi_is_authenticated_without_repeating_it() {
    let mut core = Core::new();
    let started = core.start(SupiOrSuci::Supi(supi()), "999-70").unwrap();
    let Answered {
        res_star, k_seaf, ..
    } = Phone::new(1).answer(&started, NAME).unwrap();
    let result = core.confirm(started.context, Answer::ResStar(res_star));
    let supi = None;
    assert_eq!(result, Ok(Confirmation::Success { k_seaf, supi }));
}

#[test]
fn a_wrong_answer_is_rejected() {
    let mut core = Core::new();
    let started = core.start(suci(), "999-70").unwrap();
    let Answered { res_star, .. } = Phone::new(1).answer(&started, NAME).unwrap();
    let mut wrong = *res_star.as_bytes();
    wrong[15] ^= 1;
    let wrong = Answer::ResStar(ResStar::from_bytes(wrong));

    assert_eq!(
        core.confirm(started.context, wrong),
        Ok(Confirmation::Failure)
    );
    assert_eq!(core.recorded(), Some(false));
    // Even the right answer comes too late now.
    assert_eq!(
        core.confirm(started.context, Answer::ResStar(res_star)),
        Err(Error::ContextNotFound)
    );
    assert_eq!(core.recorded(), Some(false));
    assert!(core.ausf().is_idle());
}

#[test]
fn a_phone_with_another_key_refuses_and_is_rejected() {
    let mut core = Core::new();
    let started = core.start(suci(), "999-70").unwrap();
    assert!(Phone::new(9).answer(&started, NAME).is_none());
    assert_eq!(
        core.confirm(started.context, Answer::None),
        Ok(Confirmation::Failure)
    );
    assert_eq!(core.recorded(), Some(false));
}

/// The SIM is ahead of the UDM, for example because the UDM was restored from an old
/// copy (TS 33.501 §6.1.3.3.2).
#[test]
fn the_udm_goes_on_where_the_phone_says() {
    let mut core = Core::new();
    let mut phone = Phone::new(1);
    let started = core.start(suci(), "999-70").unwrap();
    let rand = five_g_aka(&started).0.rand;
    let auts = phone.synchronize(&rand, 5_000 << 5);

    let resynchronization = Some(Resynchronization { rand, auts });
    let started = core.start_after(resynchronization, suci(), "999-70");
    let started = started.unwrap();

    // `answer` checks that the number is higher.
    let Answered { res_star, .. } = phone.answer(&started, NAME).unwrap();
    let result = core.confirm(started.context, Answer::ResStar(res_star));
    assert!(matches!(result, Ok(Confirmation::Success { .. })));
}

#[test]
fn an_answer_for_another_network_is_rejected() {
    let mut core = Core::new();
    let started = core.start(suci(), "999-70").unwrap();
    let other = "5G:mnc001.mcc001.3gppnetwork.org";
    let Answered { res_star, .. } = Phone::new(1).answer(&started, other).unwrap();
    let result = core.confirm(started.context, Answer::ResStar(res_star));
    assert_eq!(result, Ok(Confirmation::Failure));
}

#[test]
fn passes_on_why_the_udm_refuses() {
    for (suci, error) in [
        ("suci-0-999-70-0-0-0-0000000002", Error::UserNotFound),
        (
            "suci-0-999-70-0-3-1-00FF",
            Error::UnsupportedProtectionScheme,
        ),
        ("suci-0-999-70-0-1-2-00FF", Error::InvalidPublicKeyId),
        ("suci-0-999-70-0-1-1-00FF", Error::InvalidSchemeOutput),
    ] {
        let mut core = Core::new();
        let identity = SupiOrSuci::Suci(suci.parse().unwrap());
        assert_eq!(core.start(identity, "999-70"), Err(error));
        assert!(core.ausf().is_idle());
    }
}

#[test]
fn refuses_a_network_that_is_not_allowed_without_asking_the_udm() {
    let mut core = Core::without_udm();
    assert_eq!(
        core.start(suci(), "999-71"),
        Err(Error::ServingNetworkNotAuthorized)
    );
    assert!(core.ausf().is_idle());
}

#[test]
fn gives_up_on_a_udm_that_does_not_answer() {
    let mut core = Core::without_udm();
    let request = core.request(Authenticate {
        identity: suci(),
        serving_network: network("999-70"),
        resynchronization: None,
    });
    let id = request.id;
    let log = core.send(AMF, nausf::Message::Authenticate(request));
    assert_eq!(log.received, []);

    let log = core.wait(Duration::from_millis(4999));
    assert_eq!(log.received, []);
    let log = core.wait(Duration::from_millis(1));
    let result = Err(Error::UpstreamServerError);
    let expected = nausf::Message::AuthenticateResponse(Response {
        overload: None,
        id,
        result,
    });
    assert_eq!(log.received, [expected]);
    assert_eq!(log.reported, [Event::Refused(Error::UpstreamServerError)]);
    assert!(core.ausf().is_idle());

    // The AUSF numbers its requests from 0. This answer is of no use any more.
    let result = Err(nudm::Error::UserNotFound);
    let id = RequestId(0);
    let late = nudm::Message::GenerateAuthDataResponse(Response {
        overload: None,
        id,
        result,
    });
    let log = core.send(UDM, late);
    assert_eq!(log.received, []);
    assert_eq!(log.reported, [Event::Ignored]);
}

#[test]
fn asks_a_udm_again_that_did_not_answer() {
    let mut core = Core::without_udm();
    let request = core.request(Authenticate {
        identity: suci(),
        serving_network: network("999-70"),
        resynchronization: None,
    });
    let log = core.send(AMF, nausf::Message::Authenticate(request));
    assert_eq!(log.received, []);
    let udm = Home::Udm(Core::new().udm().clone());
    core.sim.insert(UDM, udm, core.sim.now()).unwrap();

    let log = core.wait(Duration::from_secs(1));

    let [nausf::Message::AuthenticateResponse(response)] = &log.received[..] else {
        panic!("{:?}", log.received);
    };
    let answered = Phone::new(1).answer(response.result.as_ref().unwrap(), NAME);
    assert!(answered.is_some());
    // It does not ask a third time.
    let log = core.wait(Duration::from_secs(10));
    assert_eq!(log.received, []);
    assert_eq!(log.reported, []);
}

/// The AMF asks again if no answer comes, and faults can copy a message. A copy gets the same
/// answer, and does not replace the authentication or look for one that is over.
#[test]
fn a_copy_of_a_request_gets_the_same_answer() {
    for mut core in [Core::new(), Core::with_eap()] {
        let mut phone = Phone::new(1);
        let request = core.request(Authenticate {
            identity: suci(),
            serving_network: network("999-70"),
            resynchronization: None,
        });
        let question = nausf::Message::Authenticate(request);
        // The UDM has not answered yet when the second one arrives.
        let first = core.send_all(AMF, [question.clone(), question.clone()]);
        assert!(first.reported.contains(&Event::Ignored));
        core.wait(Duration::from_secs(2));
        let again = core.send(AMF, question);
        assert_eq!(first.received.len(), 1);
        assert_eq!(again.received, first.received);
        assert_eq!(again.reported, []);

        let nausf::Message::AuthenticateResponse(response) = &first.received[0] else {
            panic!("{:?}", first.received);
        };
        let started = response.result.clone().unwrap();
        let context = started.context;
        let question = if let Method::Eap(packet) = &started.method {
            let packet = Some(phone.answer_eap(packet).unwrap().response);
            nausf::Message::ContinueEap(core.request(ContinueEap { context, packet }))
        } else {
            let answer = Answer::ResStar(phone.answer(&started, NAME).unwrap().res_star);
            nausf::Message::Confirm(core.request(Confirm { context, answer }))
        };
        let first = core.send(AMF, question.clone());
        assert_eq!(first.reported, [Event::Authenticated(context)]);
        let again = core.send(AMF, question);
        assert_eq!(first.received.len(), 1);
        assert_eq!(again.received, first.received);
        assert_eq!(again.reported, []);
        assert!(core.ausf().is_idle());
    }
}

/// An AMF can repeat what it asked for a registration that the phone has given up. The phone
/// answers the challenge of the newer one, which stays valid. What another AMF asks has numbers of
/// its own, so there the last one to arrive counts.
#[test]
fn an_older_request_does_not_replace_a_newer_authentication() {
    let mut core = Core::new();
    let ask = |core: &mut Core| {
        nausf::Message::Authenticate(core.request(Authenticate {
            identity: suci(),
            serving_network: network("999-70"),
            resynchronization: None,
        }))
    };
    let (older, other) = (ask(&mut core), ask(&mut core));
    let newer = core.start(suci(), "999-70").unwrap();

    let late = core.send(AMF, older);

    let [nausf::Message::AuthenticateResponse(response)] = &late.received[..] else {
        panic!("{:?}", late.received);
    };
    assert_eq!(response.result, Err(Error::ContextNotFound));
    assert_eq!(late.reported, [Event::Refused(Error::ContextNotFound)]);

    let elsewhere = core.send(NodeId::new(9, 0), other);

    assert!(
        elsewhere
            .reported
            .contains(&Event::Abandoned(newer.context))
    );
}

#[test]
fn only_the_udm_can_answer_for_the_udm() {
    let mut core = Core::without_udm();
    let request = core.request(Authenticate {
        identity: suci(),
        serving_network: network("999-70"),
        resynchronization: None,
    });
    core.send(AMF, nausf::Message::Authenticate(request));
    let result = Err(nudm::Error::UserNotFound);
    let id = RequestId(0);
    let forged = nudm::Message::GenerateAuthDataResponse(Response {
        overload: None,
        id,
        result,
    });
    let log = core.send(AMF, forged);
    assert_eq!(log.received, []);
    assert_eq!(log.reported, [Event::Ignored]);
    assert!(!core.ausf().is_idle());
}

#[test]
fn forgets_an_authentication_that_nobody_confirms() {
    let mut core = Core::new();
    let started = core.start(suci(), "999-70").unwrap();
    let Answered { res_star, .. } = Phone::new(1).answer(&started, NAME).unwrap();
    let log = core.wait(Duration::from_secs(59));
    assert_eq!(log.reported, []);
    let log = core.wait(Duration::from_secs(1));
    assert_eq!(log.reported, [Event::Abandoned(started.context)]);
    assert!(core.ausf().is_idle());
    assert_eq!(
        core.confirm(started.context, Answer::ResStar(res_star)),
        Err(Error::ContextNotFound)
    );
}

#[test]
fn a_new_authentication_replaces_only_that_of_the_same_phone_and_network() {
    let mut core = Core::new();
    let mut phone = Phone::new(1);
    let first = core.start(suci(), "999-70").unwrap();
    let elsewhere = core.start(suci(), "001-01").unwrap();
    let second = core.start(suci(), "999-70").unwrap();

    assert_eq!(
        core.confirm(first.context, Answer::None),
        Err(Error::ContextNotFound)
    );
    for (started, name) in [
        (elsewhere, "5G:mnc001.mcc001.3gppnetwork.org"),
        (second, NAME),
    ] {
        let Answered {
            res_star, k_seaf, ..
        } = phone.answer(&started, name).unwrap();
        let result = core.confirm(started.context, Answer::ResStar(res_star));
        let supi = Some(supi());
        assert_eq!(result, Ok(Confirmation::Success { k_seaf, supi }));
    }
    assert!(core.ausf().is_idle());
    // No timer is left of any of them.
    assert_eq!(core.wait(Duration::from_secs(120)).reported, []);
}

#[test]
fn a_saved_run_continues_like_the_original() {
    let mut core = Core::new();
    let started = core.start(suci(), "999-70").unwrap();
    let Answered { res_star, .. } = Phone::new(1).answer(&started, NAME).unwrap();
    let saved = serde_json::to_string(&core.sim).unwrap();
    let mut copy = Core {
        sim: serde_json::from_str(&saved).unwrap(),
        last_request: core.last_request,
        written: String::new(),
    };
    assert_eq!(copy.ausf(), core.ausf());
    let answer = Answer::ResStar(res_star);
    let result = core.confirm(started.context, answer.clone());
    assert!(matches!(result, Ok(Confirmation::Success { .. })));
    assert_eq!(copy.confirm(started.context, answer), result);
}

#[test]
fn drops_what_it_did_not_ask_for() {
    let mut core = Core::new();
    let (id, result) = (RequestId(0), Err(Error::ContextNotFound));
    let answer = nausf::Message::ConfirmResponse(Response {
        overload: None,
        id,
        result,
    });
    let log = core.send(AMF, answer);
    assert_eq!(log.received, []);
    assert_eq!(log.reported, [Event::Ignored]);
}

/// The phone gives any response, and is told that this is the end.
fn is_over(core: &mut Core, context: AuthCtxId, notification: &Packet) {
    let read = eap::Message::read(notification);
    let expected = eap::Message::NotificationRequest(eap::GENERAL_FAILURE);
    assert_eq!(read, Ok(expected));
    assert_eq!(core.recorded(), Some(false));
    let recorded = |core: &Core| {
        let last = core.udm().last_authentication(supi(), network("999-70"));
        last.cloned()
    };
    let before = recorded(core);
    core.wait(Duration::from_secs(1));
    let id = notification.identifier();
    let step = core.go_on(context, Some(eap::notification_response(id)));
    assert_eq!(step, Ok(EapStep::Failure(Some(eap::failure(id)))));
    assert_eq!(recorded(core), before, "recorded twice");
    assert!(core.ausf().is_idle());
}

#[test]
fn a_phone_is_authenticated_with_eap() {
    let mut core = Core::with_eap();
    core.wait(Duration::from_secs(3));
    let started = core.start(suci(), "999-70").unwrap();
    let request = eap_request(&started);
    let answered = Phone::new(1).answer_eap(request).unwrap();
    assert_eq!(core.recorded(), None);

    let step = core.go_on(started.context, Some(answered.response.clone()));
    let expected = EapStep::Success {
        packet: eap::success(request.identifier()),
        k_seaf: answered.k_seaf.clone(),
        supi: Some(supi()),
    };
    assert_eq!(step, Ok(expected));
    assert_eq!(core.recorded(), Some(true));
    assert!(core.ausf().is_idle());
    let again = core.go_on(started.context, Some(answered.response));
    assert_eq!(again, Err(Error::ContextNotFound));

    let secrets: [&[u8]; 3] = [
        answered.k_ausf.as_bytes(),
        answered.k_seaf.as_bytes(),
        answered.k_aut.as_bytes(),
    ];
    for text in secrets.into_iter().flat_map(spellings) {
        assert!(!core.written.contains(&text), "{text}: {}", core.written);
    }
}

#[test]
fn a_phone_known_by_its_supi_is_authenticated_with_eap_without_repeating_it() {
    let mut core = Core::with_eap();
    let started = core.start(SupiOrSuci::Supi(supi()), "999-70").unwrap();
    let answered = Phone::new(1).answer_eap(eap_request(&started)).unwrap();
    let step = core.go_on(started.context, Some(answered.response));
    assert!(matches!(step, Ok(EapStep::Success { supi: None, .. })));
}

/// The right answer, which also says which key derivation function the phone used.
fn with_function(answered: EapAnswered, function: u8) -> Packet {
    let mut octets = Vec::from(answered.response);
    let code = octets.len() - KAut::CODE_LEN..octets.len();
    octets[code.clone()].fill(0);
    octets.extend([24, 1, 0, function]);
    octets[3] += 4;
    let right = answered.k_aut.code(&octets);
    octets[code].copy_from_slice(&right);
    octets.try_into().unwrap()
}

/// See `fits_offer`.
#[test]
fn a_phone_like_that_of_ueransim_is_authenticated() {
    let mut core = Core::with_eap();
    let mut phone = Phone::new(1);
    let started = core.start(suci(), "999-70").unwrap();
    let request = eap_request(&started);
    let Ok(eap::Message::ChallengeRequest(challenge)) = eap::Message::read(request) else {
        panic!("no challenge in {request:?}");
    };
    let auts = phone.synchronize(&challenge.rand, 5_000 << 5);
    let refusal = eap::synchronization_failure(request.identifier(), auts, &[]);
    let step = core.go_on(started.context, Some(refusal));
    let Ok(EapStep::Request(second)) = step else {
        panic!("{step:?}");
    };
    let answer = with_function(phone.answer_eap(&second).unwrap(), 1);
    let step = core.go_on(started.context, Some(answer));
    assert!(matches!(step, Ok(EapStep::Success { .. })), "{step:?}");
}

#[test]
fn a_wrong_answer_with_eap_is_rejected_after_a_notification() {
    let wrong: [fn(&Packet, EapAnswered) -> Packet; 7] = [
        // Another RES, but the right code.
        |request, it| {
            let mut res = *it.res.as_bytes();
            res[7] ^= 1;
            eap::challenge_response(request.identifier(), &Res::from_bytes(res), &it.k_aut)
        },
        // The right RES with a wrong code.
        |_, it| {
            let mut octets = Vec::from(it.response);
            *octets.last_mut().unwrap() ^= 1;
            octets.try_into().unwrap()
        },
        |request, _| eap::nak(request.identifier()),
        |request, _| eap::notification_response(request.identifier()),
        // A function that was not offered.
        |request, _| eap::synchronization_failure(request.identifier(), [0; 14], &[2]),
        |_, it| with_function(it, 2),
        // Not EAP-AKA'.
        |request, _| vec![2, request.identifier(), 0, 5, 1].try_into().unwrap(),
    ];
    for (i, wrong) in wrong.into_iter().enumerate() {
        let mut core = Core::with_eap();
        let started = core.start(suci(), "999-70").unwrap();
        let request = eap_request(&started);
        let answer = wrong(request, Phone::new(1).answer_eap(request).unwrap());
        let step = core.go_on(started.context, Some(answer));
        let Ok(EapStep::Request(notification)) = step else {
            panic!("{i}: {step:?}");
        };
        let next = request.identifier().wrapping_add(1);
        assert_eq!(notification.identifier(), next);
        is_over(&mut core, started.context, &notification);
    }
}

/// The phone says something that is no answer to the last request, and nothing follows.
fn is_dropped(core: &mut Core, context: AuthCtxId, packet: Packet) {
    let recorded = core.recorded();
    let request = core.request(ContinueEap {
        context,
        packet: Some(packet),
    });
    let log = core.send(AMF, nausf::Message::ContinueEap(request));
    assert_eq!(log.received, []);
    assert_eq!(log.reported, [Event::Ignored]);
    assert_eq!(core.recorded(), recorded);
}

/// RFC 3748 §4.1.
#[test]
fn what_does_not_answer_the_last_eap_request_is_dropped() {
    let mut core = Core::with_eap();
    let started = core.start(suci(), "999-70").unwrap();
    let request = eap_request(&started);
    let answered = Phone::new(1).answer_eap(request).unwrap();
    let (first, next) = (request.identifier(), request.identifier().wrapping_add(1));
    let context = started.context;

    // The phone has a challenge.
    let other = eap::challenge_response(next, &answered.res, &answered.k_aut);
    is_dropped(&mut core, context, other);
    is_dropped(&mut core, context, eap::authentication_reject(next));
    is_dropped(&mut core, context, request.clone());
    is_dropped(&mut core, context, eap::success(first));
    let saved = serde_json::to_string(&core.sim).unwrap();
    let step = core.go_on(context, Some(answered.response));
    assert!(matches!(step, Ok(EapStep::Success { .. })), "{step:?}");

    // The other course from there: the phone is told that it failed.
    core.sim = serde_json::from_str(&saved).unwrap();
    let wrong = eap::nak(first);
    let step = core.go_on(context, Some(wrong.clone()));
    let Ok(EapStep::Request(notification)) = step else {
        panic!("{step:?}");
    };
    is_dropped(&mut core, context, wrong);
    is_dropped(&mut core, context, notification.clone());
    is_over(&mut core, context, &notification);
}

/// An SBI message can arrive twice.
#[test]
fn a_repeated_request_does_not_disturb_the_udm_while_it_corrects_the_number() {
    let mut core = Core::with_eap();
    let mut phone = Phone::new(1);
    let started = core.start(suci(), "999-70").unwrap();
    let first = eap_request(&started);
    let Ok(eap::Message::ChallengeRequest(challenge)) = eap::Message::read(first) else {
        panic!("no challenge in {first:?}");
    };
    let auts = phone.synchronize(&challenge.rand, 5_000 << 5);
    let refusal = eap::synchronization_failure(first.identifier(), auts, &[eap::KDF]);
    let request = core.request(ContinueEap {
        context: started.context,
        packet: Some(refusal.clone()),
    });
    let question = nausf::Message::ContinueEap(request);
    let both = [question.clone(), question];
    let log = core.send_all(AMF, both);
    let [nausf::Message::ContinueEapResponse(response)] = &log.received[..] else {
        panic!("{:?}", log.received);
    };
    let Ok(EapStep::Request(second)) = &response.result else {
        panic!("{response:?}");
    };
    assert_eq!(log.reported, [Event::Ignored]);
    assert_eq!(core.recorded(), None);
    // Now it has an older number.
    is_dropped(&mut core, started.context, refusal);

    let answered = phone.answer_eap(second).unwrap();
    let step = core.go_on(started.context, Some(answered.response));
    assert!(matches!(step, Ok(EapStep::Success { .. })), "{step:?}");
}

#[test]
fn a_phone_that_refuses_with_eap_is_rejected_at_once() {
    for refusal in [eap::authentication_reject, eap::client_error] {
        let mut core = Core::with_eap();
        let started = core.start(suci(), "999-70").unwrap();
        let request = eap_request(&started);
        assert!(Phone::new(9).answer_eap(request).is_none());
        let id = request.identifier();
        let step = core.go_on(started.context, Some(refusal(id)));
        assert_eq!(step, Ok(EapStep::Failure(Some(eap::failure(id)))));
        assert_eq!(core.recorded(), Some(false));
        assert!(core.ausf().is_idle());
    }
}

#[test]
fn a_phone_that_does_not_answer_with_eap_is_not_authenticated() {
    let mut core = Core::with_eap();
    let started = core.start(suci(), "999-70").unwrap();
    let step = core.go_on(started.context, None);
    assert_eq!(step, Ok(EapStep::Failure(None)));
    assert_eq!(core.recorded(), Some(false));
    assert!(core.ausf().is_idle());
}

#[test]
fn the_udm_goes_on_where_the_phone_says_with_eap_but_only_once() {
    let refuse = |phone: &mut Phone, request: &Packet, sqn| {
        let Ok(eap::Message::ChallengeRequest(challenge)) = eap::Message::read(request) else {
            panic!("no challenge in {request:?}");
        };
        let auts = phone.synchronize(&challenge.rand, sqn);
        eap::synchronization_failure(request.identifier(), auts, &challenge.kdfs)
    };
    let mut core = Core::with_eap();
    let mut phone = Phone::new(1);
    let started = core.start(suci(), "999-70").unwrap();
    let first = eap_request(&started);
    let refusal = refuse(&mut phone, first, 5_000 << 5);
    let step = core.go_on(started.context, Some(refusal));
    let Ok(EapStep::Request(second)) = step else {
        panic!("{step:?}");
    };
    assert_eq!(second.identifier(), first.identifier().wrapping_add(1));
    assert_eq!(core.recorded(), None);
    let saved = serde_json::to_string(&core.sim).unwrap();

    // `answer_eap` checks that the number is higher.
    let answered = phone.answer_eap(&second).unwrap();
    let step = core.go_on(started.context, Some(answered.response));
    let Ok(EapStep::Success { k_seaf, .. }) = step else {
        panic!("{step:?}");
    };
    assert_eq!(k_seaf, answered.k_seaf);

    // The other course from there: the phone refuses once more.
    core.sim = serde_json::from_str(&saved).unwrap();
    let refusal = refuse(&mut phone, &second, 6_000 << 5);
    let step = core.go_on(started.context, Some(refusal));
    let Ok(EapStep::Request(notification)) = step else {
        panic!("{step:?}");
    };
    is_over(&mut core, started.context, &notification);
}

#[test]
fn gives_up_on_a_udm_that_does_not_correct_the_number() {
    let mut core = Core::with_eap();
    let started = core.start(suci(), "999-70").unwrap();
    let id = eap_request(&started).identifier();
    // The same without the UDM.
    let ausf = core.ausf().clone();
    core.sim = Sim::new(1);
    core.sim.insert(AUSF, Home::Ausf(ausf), Time::ZERO).unwrap();
    let request = core.request(ContinueEap {
        context: started.context,
        packet: Some(eap::synchronization_failure(id, [0; 14], &[eap::KDF])),
    });
    let id = request.id;
    let log = core.send(AMF, nausf::Message::ContinueEap(request));
    assert_eq!(log.received, []);
    let log = core.wait(Duration::from_secs(5));
    let result = Err(Error::UpstreamServerError);
    let expected = nausf::Message::ContinueEapResponse(Response {
        overload: None,
        id,
        result,
    });
    assert_eq!(log.received, [expected]);
    assert!(core.ausf().is_idle());
}

#[test]
fn each_method_has_its_own_way_to_end() {
    let missing = Error::ContextNotFound;
    let mut core = Core::with_eap();
    let started = core.start(suci(), "999-70").unwrap();
    assert_eq!(core.confirm(started.context, Answer::None), Err(missing));
    // It goes on as if nothing had happened.
    let answered = Phone::new(1).answer_eap(eap_request(&started)).unwrap();
    let step = core.go_on(started.context, Some(answered.response));
    assert!(matches!(step, Ok(EapStep::Success { .. })));

    let mut core = Core::new();
    let started = core.start(suci(), "999-70").unwrap();
    assert_eq!(core.go_on(started.context, None), Err(missing));
    assert!(!core.ausf().is_idle());
}

#[test]
fn another_request_gives_the_phone_the_whole_time_again() {
    let mut core = Core::with_eap();
    let started = core.start(suci(), "999-70").unwrap();
    let id = eap_request(&started).identifier();
    core.wait(Duration::from_secs(40));
    let step = core.go_on(started.context, Some(eap::nak(id)));
    assert!(matches!(step, Ok(EapStep::Request(_))));
    assert_eq!(core.wait(Duration::from_secs(59)).reported, []);
    assert!(!core.ausf().is_idle());
    // The failure was reported already.
    assert_eq!(core.wait(Duration::from_secs(1)).reported, []);
    assert!(core.ausf().is_idle());
}

/// The AMF can still ask about an authentication of before. That must not count for another phone.
#[test]
fn an_ausf_that_restarted_uses_no_number_again() {
    let mut core = Core::new();
    let before = core.start(suci(), "999-70").unwrap().context;
    let udm = core.udm().clone();
    core.sim = Sim::new(1);
    let restart = Time::ZERO.after(Duration::from_nanos(1));
    for (id, node) in [(AUSF, Home::Ausf(ausf())), (UDM, Home::Udm(udm))] {
        core.sim.insert(id, node, restart).unwrap();
    }
    core.wait(Duration::from_nanos(1));
    let after = core.start(suci(), "999-70").unwrap().context;
    assert_ne!(after, before);
    let answer = Answer::ResStar(ResStar::from_bytes([0; 16]));
    assert_eq!(core.confirm(before, answer), Err(Error::ContextNotFound));
    assert!(!core.ausf().is_idle());
}
