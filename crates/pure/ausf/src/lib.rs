//! Authentication server function (AUSF).
//!
//! [`Ausf`] is the state machine. It authenticates phones with 5G-AKA (TS 33.501
//! §6.1.3.2) for the AMF, whose part is called SEAF there:
//!
//! ```text
//! AMF                       AUSF                          UDM
//!  │── Authenticate ─────────>│── GenerateAuthData ────────>│
//!  │<── challenge, HXRES* ────│<── challenge, XRES*, K_AUSF │
//!  │── Confirm with RES* ────>│── ConfirmAuth ─────────────>│
//!  │<── K_SEAF, SUPI ─────────│                             │
//! ```
//!
//! `K_AUSF` is not kept afterwards, because nothing that needs it is implemented.

#![no_std]

extern crate alloc;

mod contexts;
mod interface;

use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::ToString,
};
use core::time::Duration;

use rusty_core_codec::sbi::{
    Request, RequestId, SupiOrSuci,
    nausf::{self, Answer, AuthCtxId, Authenticate, Authentication, Confirm, Confirmation},
    nudm::{self, AuthData, AuthEvent, GenerateAuthData, HomeVector},
};
use rusty_core_crypto::key::{HresStar, KSeaf};
use rusty_core_node::{Ctx, Input, Node, NodeId, Time, TimerId};
use rusty_core_types::ServingNetworkName;
use serde::{Deserialize, Serialize};

use contexts::{Context, Contexts};
pub use interface::{Event, Message, Timer};

/// How long the UDM may take to answer. Our choice: long for a core function, and
/// shorter than an AMF would wait for a phone.
const UDM_TIMEOUT: Duration = Duration::from_secs(5);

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
    /// The number of the next request to the UDM.
    next_request: u64,
    /// Requests of AMFs for which the UDM was asked.
    waiting: BTreeMap<RequestId, Waiting>,
    /// Authentications that wait for the phone's answer.
    contexts: Contexts,
}

/// A request that waits for the UDM.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Waiting {
    amf: NodeId,
    request: Request<Authenticate>,
    timer: TimerId,
}

impl Ausf {
    /// Creates an AUSF that has nothing to do yet.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            config,
            next_request: 0,
            waiting: BTreeMap::new(),
            contexts: Contexts::default(),
        }
    }

    /// Whether no authentication is under way.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.waiting.is_empty() && self.contexts.is_empty()
    }

    fn next_request(&mut self) -> RequestId {
        let id = RequestId(self.next_request);
        self.next_request += 1;
        id
    }

    fn receive_nausf(&mut self, from: NodeId, message: nausf::Message, ctx: &mut Ctx<'_, Self>) {
        match message {
            nausf::Message::Authenticate(request) => self.start(from, request, ctx),
            nausf::Message::Confirm(request) => {
                let result = self.confirm(&request.operation, ctx);
                if let Err(error) = result {
                    ctx.emit(|| Event::Refused(error));
                }
                let response = nausf::Message::ConfirmResponse(request.respond(result));
                ctx.send(from, response.into());
            }
            nausf::Message::AuthenticateResponse(_) | nausf::Message::ConfirmResponse(_) => {
                ctx.emit(|| Event::Ignored);
            }
        }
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
                    amf,
                    request,
                    timer,
                } = waiting;
                ctx.cancel_timer(timer);
                let result = (response.result.map_err(refusal))
                    .and_then(|data| self.open_context(response.id, &request.operation, data, ctx));
                respond_to_start(amf, &request, result, ctx);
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
            respond_to_start(amf, &request, Err(error), ctx);
            return;
        }
        let id = self.next_request();
        let operation = GenerateAuthData {
            identity: request.operation.identity.clone(),
            serving_network: network,
            resynchronization: request.operation.resynchronization,
        };
        let question = nudm::Message::GenerateAuthData(Request { id, operation });
        ctx.send(self.config.udm, question.into());
        let waiting = Waiting {
            amf,
            request,
            timer: ctx.set_timer(UDM_TIMEOUT, Timer::UdmSilent(id)),
        };
        self.waiting.insert(id, waiting);
    }

    /// Keeps what must stay in the home network and returns the rest (TS 33.501
    /// §6.1.3.2, steps 3 to 5).
    fn open_context(
        &mut self,
        id: RequestId,
        asked: &Authenticate,
        data: AuthData,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Authentication, nausf::Error> {
        let HomeVector {
            challenge,
            xres_star,
            k_ausf,
        } = data.vector;
        let (supi, reveal_supi) = match asked.identity {
            SupiOrSuci::Supi(supi) => (supi, false),
            // The UDM must say who it is (TS 29.503 §6.3.6.2.3).
            SupiOrSuci::Suci(_) => {
                let supi = data.supi.ok_or(nausf::Error::AvGenerationProblem)?;
                (supi, true)
            }
        };
        let k_seaf = KSeaf::derive(&k_ausf, &asked.serving_network.to_string())
            .map_err(|_| nausf::Error::AvGenerationProblem)?;
        let hxres_star = HresStar::derive(&challenge.rand, &xres_star);

        // Each request to the UDM opens at most one, so the number is new.
        let RequestId(number) = id;
        let id = AuthCtxId(number);
        let context = Context {
            supi,
            serving_network: asked.serving_network,
            reveal_supi,
            xres_star,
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
            challenge,
            hxres_star,
        })
    }

    /// Checks the phone's answer and tells the UDM (TS 33.501 §6.1.3.2, steps 11
    /// and 12). There is no second try: a new answer needs a new challenge.
    fn confirm(
        &mut self,
        confirm: &Confirm,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Confirmation, nausf::Error> {
        let id = confirm.context;
        let context = self.contexts.remove(id);
        let context = context.ok_or(nausf::Error::ContextNotFound)?;
        ctx.cancel_timer(context.timer);
        let success = match &confirm.answer {
            // Takes the same time wherever they differ.
            Answer::ResStar(res_star) => *res_star == context.xres_star,
            Answer::None => false,
        };

        let operation = AuthEvent {
            supi: context.supi,
            serving_network: context.serving_network,
            success,
            time: ctx.now().since(Time::ZERO),
        };
        let report = nudm::Message::ConfirmAuth(Request {
            id: self.next_request(),
            operation,
        });
        ctx.send(self.config.udm, report.into());

        if !success {
            ctx.emit(|| Event::NotAuthenticated(id));
            return Ok(Confirmation::Failure);
        }
        ctx.emit(|| Event::Authenticated(id));
        Ok(Confirmation::Success {
            k_seaf: context.k_seaf,
            supi: context.reveal_supi.then_some(context.supi),
        })
    }

    fn time_out(&mut self, timer: Timer, ctx: &mut Ctx<'_, Self>) {
        match timer {
            Timer::UdmSilent(id) => {
                if let Some(Waiting { amf, request, .. }) = self.waiting.remove(&id) {
                    let error = nausf::Error::UpstreamServerError;
                    respond_to_start(amf, &request, Err(error), ctx);
                }
            }
            Timer::ChallengeExpired(id) => {
                if self.contexts.remove(id).is_some() {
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

fn respond_to_start(
    amf: NodeId,
    request: &Request<Authenticate>,
    result: Result<Authentication, nausf::Error>,
    ctx: &mut Ctx<'_, Ausf>,
) {
    if let Err(error) = result {
        ctx.emit(|| Event::Refused(error));
    }
    let response = nausf::Message::AuthenticateResponse(request.respond(result));
    ctx.send(amf, response.into());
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
