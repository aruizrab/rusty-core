//! A scripted AMF and a phone authenticate with the AUSF and the UDM.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    num::NonZeroU8,
    time::Duration,
};

use rusty_core_ausf::{Ausf, Config, Event, Message, Timer};
use rusty_core_codec::sbi::{
    Request, RequestId, Response, Resynchronization, SupiOrSuci,
    nausf::{self, Answer, AuthCtxId, Authenticate, Authentication, Confirm, Confirmation, Error},
    nudm,
};
use rusty_core_crypto::{
    Milenage, Profile,
    key::{HomeNetworkPrivateKey, HresStar, K, KAusf, KSeaf, Opc, ResStar},
};
use rusty_core_node::{Ctx, EventKind, Input, Node, NodeId, Observer, RunEvent, Time};
use rusty_core_sim::Sim;
use rusty_core_types::{Plmn, ServingNetworkName, SmallMap, Supi};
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

impl Phone {
    fn new(k: u8) -> Self {
        Self {
            milenage: Milenage::new(&K::from_bytes([k; 16]), &Opc::from_bytes([2; 16])),
            last_sqn: 0,
        }
    }

    /// `None` if the phone does not believe that its home network asks.
    fn answer(&mut self, authentication: &Authentication, network: &str) -> Option<Answered> {
        let rand = &authentication.challenge.rand;
        let autn = authentication.challenge.autn;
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

        let (ck, ik) = (self.milenage.f3(rand), self.milenage.f4(rand));
        let res = self.milenage.f2(rand);
        let k_ausf = KAusf::derive(&ck, &ik, network, hidden_sqn).unwrap();
        Some(Answered {
            res_star: ResStar::derive(&ck, &ik, network, rand, &res).unwrap(),
            k_seaf: KSeaf::derive(&k_ausf, network).unwrap(),
            k_ausf,
        })
    }
}

const NAME: &str = "5G:mnc070.mcc999.3gppnetwork.org";

fn supi() -> Supi {
    SUPI.parse().unwrap()
}

fn network(plmn: &str) -> ServingNetworkName {
    plmn.parse::<Plmn>().unwrap().into()
}

struct Core {
    sim: Sim<Home>,
    last_request: u64,
    /// See [`Log::written`].
    written: String,
}

impl Core {
    fn new() -> Self {
        let mut core = Self::without_udm();
        let subscriber = Subscriber {
            authentication: rusty_core_udm::Authentication {
                k: K::from_bytes([1; 16]),
                opc: Opc::from_bytes([2; 16]),
                sqn: SequenceNumber::default(),
            },
            slices: SubscribedSlices::new(["1".parse().unwrap()], []).unwrap(),
            data_networks: SmallMap::new(),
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
        let ausf = Ausf::new(Config {
            udm: UDM,
            serving_networks: BTreeSet::from([network("999-70"), network("001-01")]),
        });
        sim.insert(AUSF, Home::Ausf(ausf), Time::ZERO).unwrap();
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
        let mut log = Log::default();
        self.sim.send(from, AUSF, message.into(), &mut log);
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
        let [nausf::Message::AuthenticateResponse(Response { id, result })] = &log.received[..]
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
        let [nausf::Message::ConfirmResponse(Response { id, result })] = &log.received[..] else {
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
    let hres_star = HresStar::derive(&started.challenge.rand, &res_star);
    assert_eq!(hres_star, started.hxres_star);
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
    let answered = Phone::new(1).answer(&started, NAME).unwrap();
    let answer = Answer::ResStar(answered.res_star.clone());
    core.confirm(started.context, answer).unwrap();

    let secrets: [&[u8]; 6] = [
        &[1; 16], // K
        &[2; 16], // OPc
        answered.k_ausf.as_bytes(),
        answered.k_seaf.as_bytes(),
        answered.res_star.as_bytes(),
        started.hxres_star.as_bytes(),
    ];
    let snapshot = serde_json::to_string(&core.sim).unwrap();
    assert!(snapshot.contains(&spellings(secrets[0])[0]), "{snapshot}");
    for text in secrets.into_iter().flat_map(spellings) {
        assert!(!core.written.contains(&text), "{text}: {}", core.written);
    }
    // The messages are there, with zeros for the keys.
    let without_key = format!(r#""k_seaf":"{:064}""#, 0);
    assert!(core.written.contains(&without_key), "{}", core.written);
    let rand = &spellings(&started.challenge.rand)[2];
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
    let rand = started.challenge.rand;
    let sqn = 5_000_u64 << 5;
    phone.last_sqn = sqn;
    let sqn = *sqn.to_be_bytes().last_chunk().unwrap();
    let hidden = phone.milenage.f5_star(&rand).mask(sqn);
    let mac = phone.milenage.f1_star(&rand, sqn, [0, 0]);
    let auts = [&hidden[..], mac.as_bytes()].concat();
    let auts = auts.try_into().unwrap();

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

    let log = core.wait(Duration::from_secs(5));
    let result = Err(Error::UpstreamServerError);
    let expected = nausf::Message::AuthenticateResponse(Response { id, result });
    assert_eq!(log.received, [expected]);
    assert_eq!(log.reported, [Event::Refused(Error::UpstreamServerError)]);
    assert!(core.ausf().is_idle());

    // The AUSF numbers its requests from 0. This answer is of no use any more.
    let result = Err(nudm::Error::UserNotFound);
    let id = RequestId(0);
    let late = nudm::Message::GenerateAuthDataResponse(Response { id, result });
    let log = core.send(UDM, late);
    assert_eq!(log.received, []);
    assert_eq!(log.reported, [Event::Ignored]);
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
    let forged = nudm::Message::GenerateAuthDataResponse(Response { id, result });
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
    let answer = nausf::Message::ConfirmResponse(Response { id, result });
    let log = core.send(AMF, answer);
    assert_eq!(log.received, []);
    assert_eq!(log.reported, [Event::Ignored]);
}
