//! Authentication server function (AUSF).
//!
//! [`Ausf`] is the state machine. It authenticates phones for the AMF, whose part is called
//! SEAF in TS 33.501. The UDM chooses the method for each phone. With 5G-AKA (§6.1.3.2):
//!
//! ```text
//! AMF                       AUSF                          UDM
//!  │── Authenticate ─────────>│── GenerateAuthData ────────>│
//!  │<── challenge, HXRES* ────│<── challenge, XRES*, K_AUSF │
//!  │── Confirm with RES* ────>│── ConfirmAuth ─────────────>│
//!  │<── K_SEAF, SUPI ─────────│                             │
//! ```
//!
//! With EAP-AKA' (§6.1.3.1), the phone and the AUSF talk to each other, and the AMF only
//! passes the packets on:
//!
//! ```text
//! AMF                       AUSF                          UDM
//!  │── Authenticate ─────────>│── GenerateAuthData ────────>│
//!  │<── EAP request ──────────│<── challenge, XRES, CK', IK'│
//!  │── ContinueEap ──────────>│── ConfirmAuth ─────────────>│
//!  │<── EAP success, K_SEAF ──│                             │
//! ```
//!
//! If the sequence number does not fit the phone, the phone says so to the AUSF, which gets
//! another challenge from the UDM. If the phone gives a wrong answer, it is told so with one
//! more request before the failure. Anything but the answer to the last request is dropped.
//!
//! A request that arrives again gets the same answer again, for a minute. So an AMF can repeat it
//! if no answer comes, and the AUSF does the same with the UDM. A repeated request can be older than
//! the last one about the same phone, which then counts.
//!
//! The remembered answers have `K_SEAF` in them. They are forgotten when the next request arrives after
//! that minute, so the last ones stay until then. `K_AUSF` is not kept afterwards, because nothing that needs it is implemented.

#![no_std]

extern crate alloc;

mod contexts;
mod eap;
mod interface;

use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::ToString,
};
use core::time::Duration;

use rusty_core_codec::sbi::{
    AnsweredRequests, Arrival, OwnOverload, RecoveryTime, Request, RequestId, Response, SupiOrSuci,
    nausf::{
        self, Answer, AuthCtxId, Authenticate, Authentication, Confirm, Confirmation, ContinueEap,
        EapStep, Method,
    },
    nudm::{self, AuthData, AuthEvent, GenerateAuthData, HomeVector, Vector},
};
use rusty_core_crypto::key::{HresStar, KAusf, KSeaf};
use rusty_core_node::{Ctx, Input, Node, NodeId, Time, TimerId};
use rusty_core_types::{ServingNetworkName, Supi};
use serde::{Deserialize, Serialize};

use contexts::{Context, Contexts, Expected};
use eap::{Conversation, Verdict};
pub use interface::{Event, Message, Timer};

/// How long the UDM may take before it is asked again (TS 29.500 §5.2.8). Our choice.
const UDM_TIMEOUT: Duration = Duration::from_secs(1);

/// After so many questions without an answer, the AUSF gives up on the UDM. Our choice: until
/// then, that is long for a core function, and shorter than an AMF would wait for a phone.
const MAX_QUESTIONS: u8 = 5;

/// How long an authentication waits to be confirmed. Our choice: twice the 30
/// seconds after which an AMF gives up on a phone, which are five times T3560
/// (TS 24.501 §5.4.1.3.7 and §10.2).
const CHALLENGE_LIFETIME: Duration = Duration::from_secs(60);

/// What an operator decides about an AUSF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The UDM to ask.
    pub udm: NodeId,
    /// The networks in which phones may be authenticated.
    pub serving_networks: BTreeSet<ServingNetworkName>,
}

/// The state of an AUSF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ausf {
    config: Config,
    /// The number of the next request. `None` before the first input.
    next_request: Option<u64>,
    /// Requests of AMFs for which the UDM was asked.
    waiting: BTreeMap<RequestId, Waiting>,
    /// Authentications that wait for the phone's answer.
    contexts: Contexts,
    /// What AMFs asked, because a copy would replace an authentication or not find it any more.
    answered: AnsweredRequests<Answered>,
    /// What it tells others while it gets more messages than it can handle.
    overload: OwnOverload,
}

/// What an AMF was told, to say it again. It is smaller than a whole message, and there are many.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Answered {
    Authenticate(Result<Authentication, nausf::Error>),
    Confirm(Result<Confirmation, nausf::Error>),
    ContinueEap(Result<EapStep, nausf::Error>),
}

impl Answered {
    fn into_message(self, id: RequestId) -> nausf::Message {
        match self {
            Self::Authenticate(result) => {
                nausf::Message::AuthenticateResponse(Response::to(id, result))
            }
            Self::Confirm(result) => nausf::Message::ConfirmResponse(Response::to(id, result)),
            Self::ContinueEap(result) => {
                nausf::Message::ContinueEapResponse(Response::to(id, result))
            }
        }
    }
}

/// A request that waits for the UDM.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Waiting {
    amf: NodeId,
    asked: Asked,
    /// What the UDM was asked, to repeat it.
    question: GenerateAuthData,
    /// How often.
    questions: u8,
    timer: TimerId,
}

/// Why the UDM was asked for a challenge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Asked {
    /// An authentication begins.
    Start(Request<Authenticate>),
    /// The sequence number of the last one did not fit.
    Correct(Request<ContinueEap>),
}

impl Ausf {
    /// Creates an AUSF that has nothing to do yet.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            config,
            next_request: None,
            waiting: BTreeMap::new(),
            contexts: Contexts::default(),
            answered: AnsweredRequests::default(),
            overload: OwnOverload::new(None),
        }
    }

    /// What it adds to its answers while it gets more messages than it can handle (TS 29.500 §6.4.3). Whoever runs it
    /// says whether it does, because it cannot know that by itself. Usually it says nothing.
    #[must_use]
    pub const fn overload(&mut self) -> &mut OwnOverload {
        &mut self.overload
    }

    /// Whether no authentication is under way.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.waiting.is_empty() && self.contexts.is_empty()
    }

    /// Names a request, and the context that comes from it. An AUSF that restarted uses none of
    /// its former life again, which others still know.
    fn next_request(&mut self) -> RequestId {
        let next = self.next_request.get_or_insert_default();
        let id = RequestId(*next);
        *next += 1;
        id
    }

    fn receive_nausf(&mut self, from: NodeId, message: nausf::Message, ctx: &mut Ctx<'_, Self>) {
        let id = match &message {
            nausf::Message::Authenticate(request) => request.id,
            nausf::Message::Confirm(request) => request.id,
            nausf::Message::ContinueEap(request) => request.id,
            nausf::Message::AuthenticateResponse(_)
            | nausf::Message::ConfirmResponse(_)
            | nausf::Message::ContinueEapResponse(_) => {
                ctx.emit(|| Event::Ignored);
                return;
            }
        };
        match self.answered.receive(from, id, ctx.now()) {
            Arrival::New => {}
            Arrival::Open => {
                ctx.emit(|| Event::Ignored);
                return;
            }
            Arrival::Answered(answer) => {
                self.send_answer(from, id, answer, ctx);
                return;
            }
        }
        match message {
            nausf::Message::Authenticate(request) => self.start(from, request, ctx),
            nausf::Message::Confirm(request) => {
                let result = self.confirm(&request.operation, ctx);
                if let Err(error) = result {
                    ctx.emit(|| Event::Refused(error));
                }
                self.answer(from, request.id, Answered::Confirm(result), ctx);
            }
            nausf::Message::ContinueEap(request) => {
                if let Some(result) = self.continue_eap(from, &request, ctx) {
                    self.respond_to_eap(from, &request, result, ctx);
                }
            }
            // They were dropped above.
            nausf::Message::AuthenticateResponse(_)
            | nausf::Message::ConfirmResponse(_)
            | nausf::Message::ContinueEapResponse(_) => {}
        }
    }

    fn respond_to_start(
        &mut self,
        amf: NodeId,
        request: &Request<Authenticate>,
        result: Result<Authentication, nausf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Err(error) = result {
            ctx.emit(|| Event::Refused(error));
        }
        self.answer(amf, request.id, Answered::Authenticate(result), ctx);
    }

    fn respond_to_eap(
        &mut self,
        amf: NodeId,
        request: &Request<ContinueEap>,
        result: Result<EapStep, nausf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Err(error) = result {
            ctx.emit(|| Event::Refused(error));
        }
        self.answer(amf, request.id, Answered::ContinueEap(result), ctx);
    }

    fn answer(&mut self, amf: NodeId, id: RequestId, answer: Answered, ctx: &mut Ctx<'_, Self>) {
        self.answered.answer(amf, id, answer.clone());
        self.send_answer(amf, id, answer, ctx);
    }

    fn send_answer(&self, amf: NodeId, id: RequestId, answer: Answered, ctx: &mut Ctx<'_, Self>) {
        let overload = self.overload.tell(ctx.now());
        ctx.send(amf, answer.into_message(id).telling(overload).into());
    }

    fn receive_nudm(&mut self, from: NodeId, message: nudm::Message, ctx: &mut Ctx<'_, Self>) {
        if from != self.config.udm {
            ctx.emit(|| Event::Ignored);
            return;
        }
        match message {
            nudm::Message::GenerateAuthDataResponse(response) => {
                let Some(waiting) = self.waiting.remove(&response.id) else {
                    ctx.emit(|| Event::Ignored);
                    return;
                };
                let Waiting {
                    amf, asked, timer, ..
                } = waiting;
                ctx.cancel_timer(timer);
                let data = response.result.map_err(refusal);
                match asked {
                    Asked::Start(request) => {
                        let result = data.and_then(|data| {
                            self.open_context(response.id, amf, &request, data, ctx)
                        });
                        self.respond_to_start(amf, &request, result, ctx);
                    }
                    Asked::Correct(request) => {
                        let id = request.operation.context;
                        let result = data.and_then(|data| self.challenge_again(id, data, ctx));
                        if result.is_err() {
                            self.drop_context(id, ctx);
                        }
                        self.respond_to_eap(amf, &request, result, ctx);
                    }
                }
            }
            nudm::Message::ConfirmAuthResponse(response) => {
                if let Err(error) = response.result {
                    ctx.emit(|| Event::NotRecorded(error));
                }
            }
            nudm::Message::GenerateAuthData(_)
            | nudm::Message::ConfirmAuth(_)
            | nudm::Message::RegisterAmf(_)
            | nudm::Message::RegisterAmfResponse(_)
            | nudm::Message::DeregisterAmf(_)
            | nudm::Message::DeregisterAmfResponse(_)
            | nudm::Message::RegisterSmf(_)
            | nudm::Message::RegisterSmfResponse(_)
            | nudm::Message::DeregisterSmf(_)
            | nudm::Message::DeregisterSmfResponse(_)
            | nudm::Message::GetAccessData(_)
            | nudm::Message::GetAccessDataResponse(_)
            | nudm::Message::GetSessionData(_)
            | nudm::Message::GetSessionDataResponse(_) => {
                ctx.emit(|| Event::Ignored);
            }
        }
    }

    /// Asks the UDM for a vector if the phone may be authenticated in this network
    /// (TS 33.501 §6.1.2).
    fn start(&mut self, amf: NodeId, request: Request<Authenticate>, ctx: &mut Ctx<'_, Self>) {
        let network = request.operation.serving_network;
        if !self.config.serving_networks.contains(&network) {
            let error = nausf::Error::ServingNetworkNotAuthorized;
            self.respond_to_start(amf, &request, Err(error), ctx);
            return;
        }
        let operation = GenerateAuthData {
            identity: request.operation.identity.clone(),
            serving_network: network,
            resynchronization: request.operation.resynchronization,
        };
        self.ask_udm(amf, operation, Asked::Start(request), ctx);
    }

    fn ask_udm(
        &mut self,
        amf: NodeId,
        operation: GenerateAuthData,
        asked: Asked,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let id = self.next_request();
        let question = operation.clone();
        let message = nudm::Message::GenerateAuthData(Request { id, operation });
        ctx.send(self.config.udm, message.into());
        let waiting = Waiting {
            amf,
            asked,
            question,
            questions: 1,
            timer: ctx.set_timer(UDM_TIMEOUT, Timer::UdmSilent(id)),
        };
        self.waiting.insert(id, waiting);
    }

    /// Asks the UDM again, or gives up. The first answer counts, and another one only means that
    /// the next challenge has a higher number.
    fn udm_silent(&mut self, id: RequestId, ctx: &mut Ctx<'_, Self>) {
        let Some(waiting) = self.waiting.get_mut(&id) else {
            return;
        };
        if waiting.questions < MAX_QUESTIONS {
            waiting.questions += 1;
            waiting.timer = ctx.set_timer(UDM_TIMEOUT, Timer::UdmSilent(id));
            let operation = waiting.question.clone();
            let question = nudm::Message::GenerateAuthData(Request { id, operation });
            ctx.send(self.config.udm, question.into());
            return;
        }
        let Some(Waiting { amf, asked, .. }) = self.waiting.remove(&id) else {
            return;
        };
        let error = nausf::Error::UpstreamServerError;
        match asked {
            Asked::Start(request) => self.respond_to_start(amf, &request, Err(error), ctx),
            Asked::Correct(request) => {
                self.drop_context(request.operation.context, ctx);
                self.respond_to_eap(amf, &request, Err(error), ctx);
            }
        }
    }

    /// Keeps what must stay in the home network and returns the rest (TS 33.501
    /// §6.1.3.1, steps 2 and 3, and §6.1.3.2, steps 3 to 5).
    fn open_context(
        &mut self,
        id: RequestId,
        amf: NodeId,
        request: &Request<Authenticate>,
        data: AuthData,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Authentication, nausf::Error> {
        let asked = &request.operation;
        let (supi, reveal_supi) = match asked.identity {
            SupiOrSuci::Supi(supi) => (supi, false),
            // The UDM must say who it is (TS 29.503 §6.3.6.2.3).
            SupiOrSuci::Suci(_) => {
                let supi = data.supi.ok_or(nausf::Error::AvGenerationProblem)?;
                (supi, true)
            }
        };
        let network = asked.serving_network;
        let asked_by = (amf, request.id);
        if self.contexts.has_newer(supi, network, asked_by) {
            // The phone has started again since, and answers that challenge.
            return Err(nausf::Error::ContextNotFound);
        }
        let (method, expected, k_ausf) = match data.vector {
            Vector::FiveGAka(HomeVector {
                challenge,
                xres_star,
                k_ausf,
            }) => {
                let hxres_star = HresStar::derive(&challenge.rand, &xres_star);
                let method = Method::FiveGAka {
                    challenge,
                    hxres_star,
                };
                (method, Expected::ResStar(xres_star), k_ausf)
            }
            Vector::EapAkaPrime(vector) => {
                // Any number will do for the first request, and one that nobody can guess is
                // best (RFC 3748 §4.1).
                let mut identifier = [0];
                ctx.fill_random(&mut identifier);
                let (conversation, packet, k_ausf) =
                    Conversation::start(identifier[0], vector, network, supi);
                (Method::Eap(packet), Expected::Eap(conversation), k_ausf)
            }
        };
        let k_seaf = anchor_key(&k_ausf, network)?;

        // Each request to the UDM opens at most one, so the number is new.
        let RequestId(number) = id;
        let id = AuthCtxId(number);
        let context = Context {
            asked_by,
            supi,
            serving_network: network,
            reveal_supi,
            expected,
            k_seaf,
            timer: ctx.set_timer(CHALLENGE_LIFETIME, Timer::ChallengeExpired(id)),
        };
        if let Some((old, replaced)) = self.contexts.insert(id, context) {
            ctx.cancel_timer(replaced.timer);
            ctx.emit(|| Event::Abandoned(old));
        }
        ctx.emit(|| Event::ChallengeSent(id));
        Ok(Authentication {
            context: id,
            method,
        })
    }

    /// Reads what the phone said with EAP. `None` if the UDM has to answer first, or if this
    /// needs no answer.
    fn continue_eap(
        &mut self,
        amf: NodeId,
        request: &Request<ContinueEap>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<Result<EapStep, nausf::Error>> {
        let ContinueEap {
            context: id,
            ref packet,
        } = request.operation;
        let missing = Err(nausf::Error::ContextNotFound);
        let Some(context) = self.contexts.get_mut(id) else {
            return Some(missing);
        };
        let (supi, serving_network) = (context.supi, context.serving_network);
        let Some(conversation) = context.conversation() else {
            return Some(missing);
        };
        let had_failed = conversation.has_failed();
        let verdict = (packet.as_ref()).map_or(Verdict::Failure, |it| conversation.judge(it));
        Some(Ok(match verdict {
            Verdict::Success => {
                let packet = conversation.success();
                let context = self.drop_context(id, ctx)?;
                self.report(id, supi, serving_network, true, ctx);
                EapStep::Success {
                    packet,
                    k_seaf: context.k_seaf,
                    supi: context.reveal_supi.then_some(supi),
                }
            }
            Verdict::Failure => {
                let packet = packet.as_ref().map(|_| conversation.failure());
                self.drop_context(id, ctx);
                if !had_failed {
                    self.report(id, supi, serving_network, false, ctx);
                }
                EapStep::Failure(packet)
            }
            Verdict::Notify(packet) => {
                self.extend(id, ctx);
                self.report(id, supi, serving_network, false, ctx);
                EapStep::Request(packet)
            }
            Verdict::Correct(resynchronization) => {
                let operation = GenerateAuthData {
                    identity: SupiOrSuci::Supi(supi),
                    serving_network,
                    resynchronization: Some(resynchronization),
                };
                self.ask_udm(amf, operation, Asked::Correct(request.clone()), ctx);
                return None;
            }
            // An error would end the authentication in the AMF.
            Verdict::Discard => {
                ctx.emit(|| Event::Ignored);
                return None;
            }
        }))
    }

    /// Goes on with a challenge whose sequence number fits (TS 33.501 §6.1.3.3.2).
    fn challenge_again(
        &mut self,
        id: AuthCtxId,
        data: AuthData,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<EapStep, nausf::Error> {
        let Vector::EapAkaPrime(vector) = data.vector else {
            return Err(nausf::Error::AvGenerationProblem);
        };
        // The AMF can have given up meanwhile.
        let missing = nausf::Error::ContextNotFound;
        let context = self.contexts.get_mut(id).ok_or(missing)?;
        let (supi, network) = (context.supi, context.serving_network);
        let conversation = context.conversation().ok_or(missing)?;
        let (packet, k_ausf) = conversation.go_on(vector, network, supi);
        context.k_seaf = anchor_key(&k_ausf, network)?;
        self.extend(id, ctx);
        Ok(EapStep::Request(packet))
    }

    /// Gives the phone the whole time again.
    fn extend(&mut self, id: AuthCtxId, ctx: &mut Ctx<'_, Self>) {
        if let Some(context) = self.contexts.get_mut(id) {
            ctx.cancel_timer(context.timer);
            context.timer = ctx.set_timer(CHALLENGE_LIFETIME, Timer::ChallengeExpired(id));
        }
    }

    fn drop_context(&mut self, id: AuthCtxId, ctx: &mut Ctx<'_, Self>) -> Option<Context> {
        let context = self.contexts.remove(id)?;
        ctx.cancel_timer(context.timer);
        Some(context)
    }

    /// Tells the UDM how an authentication went (TS 33.501 §6.1.4.1a).
    fn report(
        &mut self,
        id: AuthCtxId,
        supi: Supi,
        serving_network: ServingNetworkName,
        success: bool,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let operation = AuthEvent {
            supi,
            serving_network,
            success,
            time: ctx.now().since(Time::ZERO),
        };
        let report = nudm::Message::ConfirmAuth(Request {
            id: self.next_request(),
            operation,
        });
        ctx.send(self.config.udm, report.into());
        ctx.emit(|| {
            if success {
                Event::Authenticated(id)
            } else {
                Event::NotAuthenticated(id)
            }
        });
    }

    /// Checks the phone's answer and tells the UDM (TS 33.501 §6.1.3.2, steps 11
    /// and 12). There is no second try: a new answer needs a new challenge.
    fn confirm(
        &mut self,
        confirm: &Confirm,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Confirmation, nausf::Error> {
        let id = confirm.context;
        let missing = nausf::Error::ContextNotFound;
        let expected = match self.contexts.get_mut(id).map(|context| &context.expected) {
            Some(Expected::ResStar(xres_star)) => xres_star,
            Some(Expected::Eap(_)) | None => return Err(missing),
        };
        let success = match &confirm.answer {
            // Takes the same time wherever they differ.
            Answer::ResStar(res_star) => res_star == expected,
            Answer::None => false,
        };
        let context = self.drop_context(id, ctx).ok_or(missing)?;
        self.report(id, context.supi, context.serving_network, success, ctx);
        if !success {
            return Ok(Confirmation::Failure);
        }
        Ok(Confirmation::Success {
            k_seaf: context.k_seaf,
            supi: context.reveal_supi.then_some(context.supi),
        })
    }

    fn time_out(&mut self, timer: Timer, ctx: &mut Ctx<'_, Self>) {
        match timer {
            Timer::UdmSilent(id) => self.udm_silent(id, ctx),
            Timer::ChallengeExpired(id) => {
                let context = self.contexts.remove(id);
                // An authentication that has failed is over already, whether or not the phone
                // confirms that.
                if context.is_some_and(|context| !context.has_failed()) {
                    ctx.emit(|| Event::Abandoned(id));
                }
            }
        }
    }
}

impl Node for Ausf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        let first = RecoveryTime::at(ctx.now()).first_number();
        self.next_request.get_or_insert(first);
        match input {
            Input::Start => {}
            Input::Message { from, message } => match message {
                Message::Nausf(message) => self.receive_nausf(from, message, ctx),
                Message::Nudm(message) => self.receive_nudm(from, message, ctx),
            },
            Input::Timer(timer) => self.time_out(timer, ctx),
        }
    }
}

/// The key for the serving network (TS 33.501 §6.2.2.1).
fn anchor_key(k_ausf: &KAusf, network: ServingNetworkName) -> Result<KSeaf, nausf::Error> {
    KSeaf::derive(k_ausf, &network.to_string()).map_err(|_| nausf::Error::AvGenerationProblem)
}

/// How the AUSF passes on that the UDM refused.
fn refusal(error: nudm::Error) -> nausf::Error {
    match error {
        nudm::Error::UserNotFound => nausf::Error::UserNotFound,
        nudm::Error::UnsupportedProtectionScheme => nausf::Error::UnsupportedProtectionScheme,
        nudm::Error::InvalidPublicKeyId => nausf::Error::InvalidPublicKeyId,
        nudm::Error::InvalidSchemeOutput => nausf::Error::InvalidSchemeOutput,
        nudm::Error::DataNotFound
        | nudm::Error::DnnNotAllowed
        | nudm::Error::ContextNotFound
        | nudm::Error::InvalidGuami
        | nudm::Error::SystemFailure => nausf::Error::AvGenerationProblem,
    }
}
