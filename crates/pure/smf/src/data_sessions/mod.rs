//! The data sessions of phones, as the AMF and the phones know them (TS 23.502 §4.3).
//! Each one has a session in a UPF, which this module calls its user plane.

mod chain;
mod counting;
mod handover;
mod modification;
mod open;
mod protection;
mod quiet;
mod relay;
mod release;
mod repeating;
mod suspend;
mod updates;
mod usage;
mod wake;

use alloc::{boxed::Box, vec::Vec};
use core::{net::Ipv4Addr, time::Duration};

use rusty_core_codec::{
    nas::{
        NasContainer, Side,
        sm::{self, EstablishmentReject, ReleaseReject, SmCause, Status, Transaction},
    },
    ngap::Transfer,
    pfcp::{self, CreatedPdr, Seid, Tunnel},
    sbi::{
        AnsweredRequests, Arrival, Request, RequestId, Response, namf,
        nnsacf::{self, Change as Admission, UpdateSessions},
        nsmf::{
            self, CreateError, NotifySmContextStatus, ReleaseError, SmContextCreated, SmContextRef,
            ToGnb, UpdateError, Updated,
        },
        nudm::{self, DeregisterSmf},
    },
};
use rusty_core_node::{Ctx, NodeId, Time, TimerId};
use rusty_core_types::{
    Dnn, GnbId, PduSessionId, Plmn, SmallMap, Snssai, Supi, collections::BTreeMap,
};
use serde::{Deserialize, Serialize};

use crate::{
    Event, Message, NotSent, Operation, Smf, Timer,
    policy::{Terms, Wish, refusal_by_upf},
    pool::{Pool, first_place},
};
use chain::Chain;
use handover::Handover;
use modification::{Notice, Policy};
use relay::Relay;
use release::Release;
use repeating::Repeated;
use usage::Counting;

/// All data sessions of an SMF, and what they need.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DataSessions {
    contexts: BTreeMap<SmContextRef, Box<DataSession>>,
    /// The latest context for each session of a phone. A phone without any has no entry.
    by_phone: BTreeMap<Supi, SmallMap<PduSessionId, SmContextRef>>,
    user_planes: BTreeMap<Seid, UserPlane>,
    /// The place in each range of the first address that a phone gets.
    first_place: u64,
    /// For each UPF, the addresses that its phones have.
    pools: BTreeMap<Snssai, BTreeMap<Dnn, BTreeMap<NodeId, Pool>>>,
    /// Requests to other functions on whose answers a session depends.
    questions: BTreeMap<RequestId, Question>,
    /// What AMFs asked, with the answers, because an AMF repeats what it got no answer to.
    requested: AnsweredRequests<Box<nsmf::Message>>,
    /// Requests to AMFs to call phones for which packets wait.
    calls: BTreeMap<RequestId, SmContextRef>,
    /// What sessions use, if the PCF wants to know.
    counting: Counting,
    /// What the SMF sends again until it is answered.
    repeated: BTreeMap<RequestId, Repeated>,
    /// Names the next context or request.
    next_id: u64,
}

/// What the SMF knows about one data session, `SM context` in the specifications.
#[expect(
    clippy::struct_excessive_bools,
    reason = "they are independent of each other"
)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DataSession {
    /// The AMF that asked for it. No other one may use it.
    amf: NodeId,
    /// The latest request of the AMF that said where its packets go. An older one that arrives
    /// after it would undo it.
    newest: RequestId,
    supi: Supi,
    session: PduSessionId,
    slice: Snssai,
    /// As the configuration writes it.
    dnn: Dnn,
    plmn: Plmn,
    /// The gNB that the phone used when it asked, as far as the AMF said that.
    gnb: Option<GnbId>,
    /// Whether it goes before others if there is too much to do.
    #[serde(default)]
    has_priority: bool,
    /// The request of the phone that all this answers.
    transaction: Transaction,
    stage: Stage,
    /// Guards the stage.
    timer: Option<TimerId>,
    /// The last question about it. Answers to earlier ones do not matter any more.
    question: Option<RequestId>,
    /// Whether packets for the phone wait in the UPF, as far as the SMF knows.
    data_waits: bool,
    /// How often in a row a gNB could not set the session up again.
    in_vain: u8,
    /// Whether the UPF drops packets for the phone, for a while after that.
    drops: bool,
    /// The last request to call the phone for them that has no answer yet.
    call: Option<RequestId>,
    /// What it has in the UPF at the gNB.
    user_plane: Option<Seid>,
    /// The other UPFs, if it passes several.
    chain: Option<Box<Chain>>,
    /// What a gNB needs to set the session up, once the UPF has its end of the tunnel.
    for_gnb: Option<Transfer>,
    /// The request that told the UDM that this SMF serves the session.
    registration: Option<RequestId>,
    /// Whether the NSACF may count it.
    is_counted: bool,
    /// What the PCF decided, if there is one.
    policy: Option<Box<Policy>>,
    /// A handover, which can only go on while the session can move ([`Stage::can_move`]).
    handover: Option<Box<Handover>>,
    /// A tunnel through the UPF from the old gNB to the new one, during a handover and for a while
    /// after it.
    relay: Option<Box<Relay>>,
}

/// How far a data session is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    /// The NSACF was asked whether the slice has room.
    Counting {
        /// The request of the AMF, which waits for an answer.
        create: Asker,
        wish: Wish,
    },
    /// The UDM was asked what the phone may have.
    Checking {
        /// The request of the AMF, which waits for an answer.
        create: Asker,
        wish: Wish,
    },
    /// The PCF was asked what the session may do.
    Authorizing {
        /// The request of the AMF, which waits for an answer.
        create: Asker,
        /// What it may do without a PCF.
        terms: Terms,
        /// What the PCF decided since it answered, if that arrived first. That is rare and large, and each
        /// session needs room for its largest stage.
        newer: Option<Box<Notice>>,
    },
    /// The UPF was asked to create the user plane.
    Creating {
        terms: Terms,
        /// The message that accepts the session.
        accept: NasContainer,
        /// Until when it tries again if the UPF does not have the session.
        until: Time,
    },
    /// The UPF had restarted. It is asked, or asked again, after the next association.
    Waiting { terms: Terms, until: Time },
    /// The AMF was asked to tell the phone and the gNB.
    Offering(Offer),
    /// The phone was registering, so the AMF has to be asked again.
    Postponed(Offer),
    /// The gNB has set the session up, and the UPF was asked to use the tunnel to it.
    Connecting {
        /// The request of the AMF, which waits for an answer.
        update: Asker,
        /// Why, which decides what the gNB is told.
        way: Way,
        /// The AMF wants to take the tunnel down already.
        then_suspend: Option<Asker>,
        /// The phone is back already, so that the AMF wants a tunnel to another gNB after that.
        then_activate: Option<Asker>,
        /// The phone has moved on, or its gNB has made another tunnel, so that packets have to go
        /// through this one after that. Then nothing else waits.
        then_connect: Option<Box<(Asker, Tunnel, Way)>>,
    },
    /// Packets can go both ways.
    Active,
    /// The phone lost its connection, or the session is quiet, and the UPF was asked not to use the
    /// tunnel to the gNB any more.
    Suspending {
        /// The request of the AMF, which waits for an answer. It is absent if the AMF asked
        /// for a new tunnel at once, or did not ask.
        update: Option<Asker>,
        /// The AMF wants a tunnel to another gNB already.
        then_activate: Option<Asker>,
        /// Whether the gNB has the session and has to be told.
        tells_gnb: bool,
    },
    /// The phone has the session, but no gNB does.
    Suspended,
    /// The phone is back, and the AMF was given what its gNB has to set up.
    Activating,
    /// The phone and the gNB have to release it.
    Releasing(Release),
}

/// Why packets for a phone go to a gNB from now on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Way {
    /// It has set the session up, for the first time or again. They went nowhere before.
    SetUp,
    /// The phone moved there through the AMF.
    HandedOver,
    /// The phone moved there without the AMF.
    Switched(Switched),
    /// The gNB of the phone wants that. It can be the tunnel of another gNB that serves the phone too.
    Moved,
}

/// What a gNB is told to which a phone moved without the AMF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Switched {
    /// Whether the old gNB told it something else about the protection of the packets than the SMF
    /// wants.
    corrects_security: bool,
}

impl Stage {
    /// The updates of the AMF that wait for the UPF, and those of them that a gNB started.
    fn updates(&self) -> impl Iterator<Item = (Asker, Option<Way>)> + use<> {
        let other = |update: Asker| (update, None);
        let updates = match *self {
            Self::Connecting {
                update,
                way,
                then_suspend,
                then_activate,
                ref then_connect,
            } => {
                let next = then_connect.as_ref();
                let next = next.map(|next| (next.0, Some(next.2)));
                [
                    Some((update, Some(way))),
                    then_suspend.map(other),
                    then_activate.map(other),
                    next,
                ]
            }
            Self::Suspending {
                update,
                then_activate,
                tells_gnb: _,
            } => [update.map(other), then_activate.map(other), None, None],
            _ => [None; 4],
        };
        updates.into_iter().flatten()
    }

    /// Whether the phone has the session, as far as the SMF knows, or is getting it.
    const fn is_offered(&self) -> bool {
        matches!(
            self,
            Self::Offering(_)
                | Self::Connecting { .. }
                | Self::Active
                | Self::Suspending { .. }
                | Self::Suspended
                | Self::Activating
        )
    }

    /// Whether the phone can take the session to another gNB. The UPF can still be busy with a tunnel that the
    /// old one wanted.
    fn can_move(&self) -> bool {
        match self {
            Self::Active => true,
            Self::Connecting {
                way: Way::Moved,
                then_suspend: None,
                then_activate: None,
                then_connect,
                ..
            } => (then_connect.as_ref()).is_none_or(|next| next.2 == Way::Moved),
            _ => false,
        }
    }

    /// Whether a gNB may have the session.
    const fn is_at_gnb(&self) -> bool {
        self.is_offered()
            && !matches!(
                self,
                Self::Connecting {
                    then_suspend: Some(_),
                    ..
                } | Self::Suspending {
                    tells_gnb: false,
                    ..
                } | Self::Suspended
            )
    }
}

/// A session that is set up for a phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Offer {
    accept: NasContainer,
    /// How often the AMF was asked to pass it on.
    tries: u8,
}

/// Who asked something, for the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Asker {
    node: NodeId,
    request: RequestId,
    /// The message of this SMF that it answers, or the latest that the phone got.
    after: Option<RequestId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Question {
    to: NodeId,
    context: SmContextRef,
}

/// What a data session has in a UPF. It stays here until the UPF does not have it any
/// more, so that nobody else gets the address before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct UserPlane {
    /// The session that needs it, if there still is one.
    context: Option<SmContextRef>,
    supi: Supi,
    session: PduSessionId,
    slice: Snssai,
    dnn: Dnn,
    /// The address of the phone, if this is the UPF at the data network.
    address: Option<Ipv4Addr>,
}

/// What became of a user plane.
pub(crate) enum Change {
    Created(Vec<CreatedPdr>),
    Modified,
    Refused(Operation, pfcp::Cause),
    Gone,
}

/// Why a data session ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// It was never set up, and the phone was told why.
    Refused(SmCause),
    /// It is gone, or could not be set up. The AMF has to know.
    Released,
    /// The AMF gave it up, or replaced it with another one.
    ByAmf,
}

impl DataSessions {
    pub(crate) fn has_priority(&self, id: SmContextRef) -> bool {
        self.contexts
            .get(&id)
            .is_some_and(|session| session.has_priority)
    }

    /// Names and addresses from before a restart must not come again, or late messages and packets
    /// would find the wrong session.
    pub(crate) fn start(&mut self, first_id: u64, since: Duration) {
        self.next_id = first_id;
        self.first_place = first_place(since);
    }

    /// What the next request of this SMF will have at least.
    const fn next_request(&self) -> RequestId {
        RequestId(self.next_id)
    }

    fn new_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn give_back(&mut self, slice: Snssai, dnn: &Dnn, address: Ipv4Addr) {
        let pools = self.pools.get_mut(&slice).and_then(|of| of.get_mut(dnn));
        // The UPFs have different addresses, so it is in use in one of the pools at most.
        let Some(pools) = pools else {
            return;
        };
        let full = pools
            .values_mut()
            .filter_map(|pool| pool.give_back(address));
        // It counts no more for the one that was full.
        for upf in full.collect::<Vec<_>>() {
            if let Some(pool) = pools.get_mut(&upf) {
                pool.elsewhere = pool.elsewhere.saturating_sub(1);
            }
        }
    }
}

impl DataSession {
    fn reject(&self, reject: EstablishmentReject) -> Option<NasContainer> {
        self.message(Some(self.transaction), reject)
    }

    /// A message for the phone. `None` if it cannot be encoded, which those that the SMF
    /// sends always can, except one that accepts a session.
    fn message(
        &self,
        transaction: Option<Transaction>,
        body: impl Into<sm::Body>,
    ) -> Option<NasContainer> {
        encode(&sm::Message {
            session: Some(self.session),
            transaction,
            body: body.into(),
        })
    }
}

fn encode(message: &sm::Message) -> Option<NasContainer> {
    message.encode().map(NasContainer).ok()
}

/// What to tell a phone about a message that cannot be read.
fn answer_unreadable(
    error: sm::DecodeError,
    is_under_way: impl FnOnce(sm::Procedure, Option<Transaction>) -> bool,
) -> Option<NasContainer> {
    let mut answer = error.answer(Side::Network)?;
    let fits = match error.ends(Side::Network) {
        Some(procedure) => is_under_way(procedure, answer.transaction),
        None => true,
    };
    if !fits {
        // TS 24.501 §7.3.1 a, which comes before the type and the content (§7.1).
        let cause = SmCause::PtiMismatch;
        answer.body = Status { cause }.into();
    }
    encode(&answer)
}

/// What to tell a phone whose message is not about the session that the AMF names. They mean
/// different sessions, so there is nobody to tell, except that a request to release a session
/// without its number gets an answer (TS 24.501 §7.3.1 c and §7.3.2 b).
fn answer_other_session(message: &sm::Message) -> Option<NasContainer> {
    if message.session.is_some() || !matches!(message.body, sm::Body::ReleaseRequest(_)) {
        return None;
    }
    let body = if message.transaction.is_none() {
        let cause = SmCause::InvalidPtiValue;
        Status { cause }.into()
    } else {
        let cause = SmCause::InvalidSessionIdentity;
        ReleaseReject { cause }.into()
    };
    encode(&sm::Message {
        body,
        ..message.clone()
    })
}

/// What the SMF has for a data session, or still has in a UPF after its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known<'a> {
    /// What it calls the session on N11. `None` once that has ended.
    pub context: Option<SmContextRef>,
    /// The permanent identity of the phone.
    pub supi: Supi,
    /// The number that the phone gave the session.
    pub session: PduSessionId,
    /// The slice.
    pub slice: Snssai,
    /// The data network that it leads to.
    pub data_network: &'a Dnn,
    /// The address of the phone in it, once there is one.
    pub address: Option<Ipv4Addr>,
    /// Where that is used: the UPF at the gNB first, and the one at the data network last. Only one of them if the
    /// session has ended.
    pub in_upfs: Vec<InUpf>,
}

/// What the SMF has in a UPF for a data session, or has asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InUpf {
    /// The UPF.
    pub upf: NodeId,
    /// What the SMF calls the session on N4.
    pub local: Seid,
    /// What the UPF calls it there, once the SMF knows that.
    pub remote: Option<Seid>,
}

impl Smf {
    /// All that it has for data sessions: first those that go on, then what has to go from UPFs.
    pub fn known_sessions(&self) -> impl Iterator<Item = Known<'_>> {
        let DataSessions {
            contexts,
            user_planes,
            ..
        } = &self.data_sessions;
        let going_on = contexts.iter().map(|(&id, context)| Known {
            context: Some(id),
            supi: context.supi,
            session: context.session,
            slice: context.slice,
            data_network: &context.dnn,
            address: context.address_in(user_planes),
            in_upfs: context
                .planes()
                .filter_map(|local| self.in_upf(local))
                .collect(),
        });
        let ended = user_planes.iter().filter(|(_, it)| it.context.is_none());
        going_on.chain(ended.map(|(&local, plane)| Known {
            context: None,
            supi: plane.supi,
            session: plane.session,
            slice: plane.slice,
            data_network: &plane.dnn,
            address: plane.address,
            in_upfs: self.in_upf(local).into_iter().collect(),
        }))
    }

    fn in_upf(&self, local: Seid) -> Option<InUpf> {
        let session = self.sessions.get(&local)?;
        Some(InUpf {
            upf: session.upf,
            local,
            remote: session.remote(),
        })
    }

    /// The data sessions that it has a context for, with the address of each that has one.
    pub fn data_sessions(&self) -> impl Iterator<Item = (Supi, PduSessionId, Option<Ipv4Addr>)> {
        self.data_sessions.contexts.values().map(|session| {
            let address = session.address_in(&self.data_sessions.user_planes);
            (session.supi, session.session, address)
        })
    }

    pub(crate) fn receive_nsmf(
        &mut self,
        from: NodeId,
        message: nsmf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let nsmf::Message::CreateSmContext(Request { id, .. })
        | nsmf::Message::UpdateSmContext(Request { id, .. })
        | nsmf::Message::ReleaseSmContext(Request { id, .. }) = message
        {
            match self.data_sessions.requested.receive(from, id, ctx.now()) {
                Arrival::New => {}
                // The answer follows, and does for both.
                Arrival::Open => return ctx.emit(|| Event::Ignored),
                Arrival::Answered(answer) => return self.send_answer(from, *answer, ctx),
            }
        }
        match message {
            nsmf::Message::CreateSmContext(request) => self.creation_requested(from, request, ctx),
            nsmf::Message::UpdateSmContext(request) => self.sm_update_requested(from, request, ctx),
            nsmf::Message::ReleaseSmContext(request) => {
                let id = request.operation.context;
                let result = if self.is_known_to(from, id) {
                    self.close(id, End::ByAmf, ctx);
                    Ok(())
                } else {
                    Err(ReleaseError {
                        error: nsmf::Error::ContextNotFound,
                        recovery_time: self.recovery_time,
                    })
                };
                let response = request.respond(result);
                let asker = Asker {
                    node: from,
                    request: request.id,
                    after: None,
                };
                self.answer_amf(
                    asker,
                    nsmf::Message::ReleaseSmContextResponse(response),
                    ctx,
                );
            }
            nsmf::Message::NotifySmContextStatusResponse(response) => {
                self.was_answered(from, response.id, ctx);
            }
            nsmf::Message::CreateSmContextResponse(_)
            | nsmf::Message::UpdateSmContextResponse(_)
            | nsmf::Message::ReleaseSmContextResponse(_)
            | nsmf::Message::NotifySmContextStatus(_) => ctx.emit(|| Event::Ignored),
        }
    }

    pub(crate) fn receive_namf(
        &mut self,
        from: NodeId,
        message: &namf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match message {
            namf::Message::N1N2MessageTransferResponse(Response { id, result, .. }) => {
                if let Some(context) = self.call_answered(from, *id) {
                    self.wake_answered(context, *result, ctx);
                } else if let Some(context) = self.answer_to(from, *id) {
                    self.transfer_answered(context, *result, ctx);
                }
            }
            namf::Message::NotifyTransferFailure(request) => {
                let id = request.operation.context;
                let session = self.data_sessions.contexts.get(&id);
                let result = match session.filter(|session| session.amf == from) {
                    None => Err(namf::Error::ContextNotFound),
                    // The phone has come back since, and packets may wait for it again.
                    Some(session) if session.newest > request.id => {
                        Err(namf::Error::TimedOutRequest)
                    }
                    Some(_) => {
                        self.phone_not_reached(id, ctx);
                        Ok(())
                    }
                };
                let response = request.respond(result);
                let response = namf::Message::NotifyTransferFailureResponse(response);
                ctx.send(from, response.into());
            }
            namf::Message::N1N2MessageTransfer(_)
            | namf::Message::NotifyTransferFailureResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    pub(crate) fn receive_nudm(
        &mut self,
        from: NodeId,
        message: nudm::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.peers.learn(from, message.overload(), ctx.now());
        match message {
            nudm::Message::GetSessionDataResponse(Response { id, result, .. }) => {
                if let Some(context) = self.answer_to(from, id) {
                    self.subscription_answered(context, result, ctx);
                }
            }
            nudm::Message::RegisterSmfResponse(Response { id, result, .. }) => {
                self.was_answered(from, id, ctx);
                if let Some(context) = self.answer_to(from, id) {
                    self.registration_answered(context, result, ctx);
                }
            }
            nudm::Message::DeregisterSmfResponse(response) => {
                self.was_answered(from, response.id, ctx);
            }
            _ => ctx.emit(|| Event::Ignored),
        }
    }

    /// The session that waits for this answer. The answers to all other questions arrive
    /// too, but nothing depends on them.
    fn answer_to(&mut self, from: NodeId, id: RequestId) -> Option<SmContextRef> {
        let question = self.data_sessions.questions.get(&id)?;
        if question.to != from {
            return None;
        }
        let context = question.context;
        self.data_sessions.questions.remove(&id);
        self.data_sessions.contexts.get_mut(&context)?.question = None;
        Some(context)
    }

    /// Asks something on which a session depends, and which replaces what was asked before.
    fn ask(
        &mut self,
        context: SmContextRef,
        to: NodeId,
        message: impl FnOnce(RequestId) -> Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let id = self.tell(to, message, ctx);
        self.wait_for(context, to, id);
    }

    /// The session depends on the answer to this, and not on what was asked before.
    fn wait_for(&mut self, context: SmContextRef, to: NodeId, id: RequestId) {
        let Some(session) = self.data_sessions.contexts.get_mut(&context) else {
            return;
        };
        if let Some(old) = session.question.replace(id) {
            self.data_sessions.questions.remove(&old);
        }
        let question = Question { to, context };
        self.data_sessions.questions.insert(id, question);
    }

    /// Sends a request whose answer does not matter.
    fn tell(
        &mut self,
        to: NodeId,
        message: impl FnOnce(RequestId) -> Message,
        ctx: &mut Ctx<'_, Self>,
    ) -> RequestId {
        let id = RequestId(self.data_sessions.new_id());
        ctx.send(to, message(id));
        id
    }

    /// Whether this AMF asked for the session.
    fn is_known_to(&self, amf: NodeId, id: SmContextRef) -> bool {
        let session = self.data_sessions.contexts.get(&id);
        session.is_some_and(|session| session.amf == amf)
    }

    /// Goes on to another stage. The timer of the last one stops, and a new one starts if
    /// the stage must not take forever.
    fn enter(
        &mut self,
        id: SmContextRef,
        stage: Stage,
        time: Option<Duration>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
            // The UPF sends to the gNB what waited.
            session.data_waits &= stage != Stage::Active;
            if stage == Stage::Active {
                session.in_vain = 0;
            }
            session.drops &= matches!(stage, Stage::Suspending { .. } | Stage::Suspended);
            // A late answer to a call must not count for the next time that the phone sleeps.
            if stage != Stage::Suspended
                && let Some(call) = session.call.take()
            {
                self.data_sessions.calls.remove(&call);
            }
            // The old gNB can have another tunnel while the phone gets ready to go to a new one.
            let moves_tunnel = match (&session.stage, &stage) {
                (_, Stage::Connecting { way, .. })
                | (Stage::Connecting { way, .. }, Stage::Active) => *way == Way::Moved,
                _ => false,
            };
            if !moves_tunnel {
                session.handover = None;
            }
            session.stage = stage;
            if let Some(policy) = session.policy.as_deref_mut() {
                if moves_tunnel {
                    policy.abort_at_same_gnb();
                } else {
                    policy.abort();
                }
            }
            let timer = time.map(|time| ctx.set_timer(time, Timer::DataSession(id)));
            if let Some(old) = core::mem::replace(&mut session.timer, timer) {
                ctx.cancel_timer(old);
            }
        }
    }

    /// A stage took too long, or it is time to try something again.
    pub(crate) fn data_session_expired(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        session.timer = None;
        match &session.stage {
            Stage::Counting { .. } => self.skip_counting(id, ctx),
            Stage::Checking { .. } | Stage::Authorizing { .. } => self.answer_is_late(id, ctx),
            Stage::Active => self.change_is_late(id, ctx),
            Stage::Offering(_) => self.release_from_network(id, SmCause::NetworkFailure, ctx),
            Stage::Postponed(offer) => {
                let offer = offer.clone();
                self.offer(id, offer, ctx);
            }
            Stage::Releasing(_) => self.release_is_late(id, ctx),
            Stage::Suspended if session.drops => self.stop_dropping(id, ctx),
            Stage::Suspended => self.wake_phone(id, ctx),
            // The gNB or the AMF did not answer, or an answer was lost.
            Stage::Activating => self.give_up_activating(id, None, ctx),
            // The UPF or the loss of its association ends these.
            Stage::Creating { .. }
            | Stage::Waiting { .. }
            | Stage::Connecting { .. }
            | Stage::Suspending { .. } => {}
        }
    }

    /// Follows what happens in the UPF. Every session there comes to an end here.
    pub(crate) fn user_plane_changed(
        &mut self,
        seid: Seid,
        change: &Change,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(plane) = self.data_sessions.user_planes.get(&seid) else {
            return;
        };
        let context = plane.context;
        if let Change::Gone | Change::Refused(Operation::Establish, _) = change
            && let Some(plane) = self.data_sessions.user_planes.remove(&seid)
        {
            self.count_ended(seid, ctx);
            let UserPlane {
                slice,
                dnn,
                address,
                ..
            } = plane;
            if let Some(address) = address {
                self.data_sessions.give_back(slice, &dnn, address);
            }
            if let Some(id) = context {
                if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
                    session.user_plane.take_if(|first| *first == seid);
                }
                self.relay_lost(id, ctx);
            }
        }
        // Otherwise the SMF wanted this, or could not prevent it.
        let Some(id) = context else {
            return;
        };
        match change {
            Change::Created(created) => self.chain_goes_on(id, created, ctx),
            Change::Modified => {
                if !self.chain_modified(id, seid, ctx) {
                    self.user_plane_modified(id, ctx);
                }
            }
            Change::Refused(_, cause) => self.user_plane_failed(id, refusal_by_upf(*cause), ctx),
            Change::Gone if self.try_again(id, ctx) => {}
            Change::Gone => self.user_plane_failed(id, SmCause::InsufficientResources, ctx),
        }
    }

    /// A session cannot go on, because the UPF does not do its part. `cause` is for a phone
    /// that does not have the session yet.
    fn user_plane_failed(&mut self, id: SmContextRef, cause: SmCause, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        match session.stage {
            Stage::Creating { .. } | Stage::Postponed(_) => self.reject_late(id, cause, ctx),
            Stage::Connecting { .. } | Stage::Suspending { .. } => {
                let stage = if session.stage.is_at_gnb() {
                    Stage::Active
                } else {
                    Stage::Suspended
                };
                let error = nsmf::Error::UpfNotResponding;
                for (update, _) in session.stage.updates() {
                    self.answer_update(update, Err(update_error(error)), ctx);
                }
                self.enter(id, stage, None, ctx);
                self.release_from_network(id, SmCause::NetworkFailure, ctx);
            }
            Stage::Offering(_) | Stage::Active | Stage::Suspended | Stage::Activating => {
                self.release_from_network(id, SmCause::NetworkFailure, ctx);
            }
            // They have none.
            Stage::Counting { .. }
            | Stage::Checking { .. }
            | Stage::Authorizing { .. }
            | Stage::Waiting { .. }
            | Stage::Releasing(_) => {}
        }
    }

    /// Has the UPFs delete what they have for a session. The address is free again once that is
    /// done.
    fn drop_user_plane(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        self.relay_lost(id, ctx);
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let planes = session.take_planes();
        self.count_the_rest(id);
        for seid in planes {
            if let Some(plane) = self.data_sessions.user_planes.get_mut(&seid) {
                plane.context = None;
            }
            // If the association is ending, the session in the UPF ends with it.
            if let Err(NotSent::Invalid(error)) = self.delete(seid, ctx) {
                ctx.emit(|| Event::NotSent(error));
            }
        }
    }

    /// Forgets a session and gives back all that it has. This is the only way out, however
    /// far the session was. Returns what is left to tell others.
    fn forget(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) -> Option<DataSession> {
        self.drop_user_plane(id, ctx);
        let data = self.data_sessions.contexts.remove(&id)?;
        let (supi, session) = (data.supi, data.session);
        if let Some(of_phone) = self.data_sessions.by_phone.get_mut(&supi) {
            of_phone.remove(&session);
            if of_phone.is_empty() {
                self.data_sessions.by_phone.remove(&supi);
            }
        }
        if let Some(question) = data.question {
            self.data_sessions.questions.remove(&question);
        }
        if let Some(call) = data.call {
            self.data_sessions.calls.remove(&call);
        }
        if let Some(timer) = data.timer {
            ctx.cancel_timer(timer);
        }
        if let Some(registration) = data.registration {
            let operation = DeregisterSmf {
                supi,
                session,
                recovery_time: self.recovery_time,
            };
            let request = |id| nudm::Message::DeregisterSmf(Request { id, operation }).into();
            let udm = self.config.udm;
            self.tell_until_answered(udm, request, ctx);
            // A copy of the registration that arrives long after this would bring the session back.
            self.was_answered(udm, registration, ctx);
        }
        let is_counted = self.stop_counting(id, ctx);
        if let Some(policy) = data.policy.as_ref().filter(|_| !is_counted) {
            self.delete_policy(policy.reference, Vec::new(), ctx);
        }
        if data.is_counted
            && let Some(choice) = &self.config.nsacf
        {
            let operation = UpdateSessions {
                supi,
                session,
                slice: data.slice,
                change: Admission::Leave,
                recovery_time: self.recovery_time,
            };
            let request = |id| nnsacf::Message::UpdateSessions(Request { id, operation }).into();
            let nsacf = choice.nsacf;
            self.tell_until_answered(nsacf, request, ctx);
        }
        Some(*data)
    }

    /// Ends a session that the AMF knows, or waits for.
    fn close(&mut self, id: SmContextRef, mut end: End, ctx: &mut Ctx<'_, Self>) {
        let Some(data) = self.forget(id, ctx) else {
            return;
        };
        let (supi, session) = (data.supi, data.session);
        // Nobody must wait for an answer that never comes.
        match data.stage {
            Stage::Counting { create, .. }
            | Stage::Checking { create, .. }
            | Stage::Authorizing { create, .. } => {
                let error = nsmf::Error::SystemFailure;
                self.answer_creation(create, Err((error, None)), ctx);
                // This AMF never learned the name of the context.
                end = End::ByAmf;
            }
            stage => {
                let error = nsmf::Error::ContextNotFound;
                for (update, _) in stage.updates() {
                    self.answer_update(update, Err(update_error(error)), ctx);
                }
            }
        }
        // TS 29.502 §5.2.2.5.
        if end != End::ByAmf {
            let operation = NotifySmContextStatus {
                supi,
                session,
                context: id,
            };
            let request =
                |id| nsmf::Message::NotifySmContextStatus(Request { id, operation }).into();
            self.tell_until_answered(data.amf, request, ctx);
        }
        ctx.emit(|| match end {
            End::Refused(cause) => Event::DataSessionRefused {
                supi,
                session,
                cause,
            },
            End::Released | End::ByAmf => Event::DataSessionReleased { supi, session },
        });
    }
}

/// Why something about a session could not be done, for the AMF.
#[derive(Clone, Debug, PartialEq, Eq)]
struct NotUpdated {
    error: nsmf::Error,
    /// A message for the phone.
    nas: Option<NasContainer>,
    /// What the gNB has to do.
    gnb: Option<ToGnb>,
}

const fn update_error(error: nsmf::Error) -> NotUpdated {
    NotUpdated {
        error,
        nas: None,
        gnb: None,
    }
}

/// Everything that answers an AMF says when this SMF started, unless the context proves it.
impl Smf {
    fn answer_creation(
        &mut self,
        to: Asker,
        result: Result<SmContextRef, (nsmf::Error, Option<NasContainer>)>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let recovery_time = self.recovery_time;
        let result = match result {
            Ok(context) => Ok(SmContextCreated {
                context,
                recovery_time,
            }),
            Err((error, nas)) => Err(CreateError {
                error,
                nas,
                recovery_time,
            }),
        };
        let id = to.request;
        let response = nsmf::Message::CreateSmContextResponse(Response::to(id, result));
        self.answer_amf(to, response, ctx);
    }

    fn answer_update(
        &mut self,
        to: Asker,
        result: Result<Updated, NotUpdated>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let result = result.map_err(|NotUpdated { error, nas, gnb }| UpdateError {
            error,
            nas,
            gnb,
            recovery_time: self.recovery_time,
        });
        let id = to.request;
        let response = nsmf::Message::UpdateSmContextResponse(Response::to(id, result));
        self.answer_amf(to, response, ctx);
    }

    /// Answers an AMF, and keeps the answer for a copy of its request, because it may get lost.
    fn answer_amf(&mut self, to: Asker, answer: nsmf::Message, ctx: &mut Ctx<'_, Self>) {
        let Asker { node, request, .. } = to;
        let copy = Box::new(answer.clone());
        self.data_sessions.requested.answer(node, request, copy);
        self.send_answer(node, answer, ctx);
    }

    /// The same answer can go out again later. How much there is to do is what holds then.
    fn send_answer(&self, amf: NodeId, answer: nsmf::Message, ctx: &mut Ctx<'_, Self>) {
        let overload = self.overload.tell(ctx.now());
        ctx.send(amf, answer.telling(overload).into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AddressRange, policy::Share};

    /// Once a session ends that another UPF has for a full one, it counts for neither of them.
    #[test]
    fn a_session_that_ends_counts_for_no_upf() {
        let (slice, dnn) = ("1".parse().unwrap(), "internet".parse::<Dnn>().unwrap());
        let (full, other) = (NodeId::new(5, 1), NodeId::new(5, 2));
        let first = Ipv4Addr::new(10, 0, 0, 1);
        let range = AddressRange::new(first, Ipv4Addr::new(10, 0, 0, 9)).unwrap();
        let mut sessions = DataSessions::default();
        let of_slice = sessions.pools.entry(slice).or_default();
        let pools = of_slice.entry(dnn.clone()).or_default();
        let pool = pools.entry(other).or_default();
        let addresses = [(); 3].map(|()| pool.take(range, 0).unwrap());
        for address in &addresses[1..] {
            pool.takes_for(*address, full);
        }
        pools.entry(full).or_default().elsewhere = 2;
        let mut shares = |address| {
            sessions.give_back(slice, &dnn, address);
            let pools = &sessions.pools[&slice][&dnn];
            [other, full].map(|upf| {
                let Share {
                    open,
                    for_others,
                    elsewhere,
                } = pools[&upf].share();
                (open, for_others, elsewhere)
            })
        };
        assert_eq!(shares(addresses[0]), [(2, 2, 0), (0, 0, 2)]);
        assert_eq!(shares(addresses[1]), [(1, 1, 0), (0, 0, 1)]);
        assert_eq!(shares(addresses[1]), [(1, 1, 0), (0, 0, 1)]);
        assert_eq!(shares(addresses[2]), [(0, 0, 0), (0, 0, 0)]);
    }
}
