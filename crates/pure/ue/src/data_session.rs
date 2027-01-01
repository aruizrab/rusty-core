//! The data sessions of a phone: how it opens and closes them, and what it does when the
//! network closes one (TS 24.501 §6).

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    nas::{
        DlNasTransport, GmmCause, NasContainer, RequestType, Side, UlNasTransport,
        sm::{
            self, Body, DecodeError, EstablishmentAccept, EstablishmentRequest, FlowDescription,
            ModificationCommand, ModificationCommandReject, ModificationComplete, NotChanged,
            PduAddress, QosRule, ReleaseCommand, ReleaseComplete, ReleaseRequest, SmCause, Status,
            Transaction,
        },
    },
    rate::{Passed, RateLimit, WINDOW},
    session::{Ambr, SessionType, SscMode},
};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_types::{
    Dnn, Gather as _, PduSessionId, Qfi, SmallMap, Snssai, collections::BTreeSet,
};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Event, Phone, Registered, SessionEnd, SessionFailure, State as PhoneState, Timer,
    retries::Retries, service::Errand, session::Session,
};

/// How long T3580 and T3582 run (TS 24.501 §10.3).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(16);
/// How often the phone sends a request before it gives up (TS 24.501 §6.4.1.6 and
/// §6.4.3.5).
const MAX_SENT: u8 = 5;

/// An open data session, as the network described it (TS 24.501 §6.4.1.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataSession {
    /// What it carries.
    pub session_type: SessionType,
    /// What happens to it when the phone moves.
    pub ssc_mode: SscMode,
    /// The address of the phone. Only a session that carries IP packets has one.
    pub address: Option<PduAddress>,
    /// The data network.
    pub dnn: Option<Dnn>,
    /// The slice.
    pub slice: Option<Snssai>,
    /// Which packets belong to which flow.
    pub qos_rules: Vec<QosRule>,
    /// The flows whose number is not their 5QI.
    pub flows: Vec<FlowDescription>,
    /// The most that the flows may use together.
    pub ambr: Ambr,
}

/// A session that a phone asks for once it is registered.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Wanted {
    pub(crate) session: PduSessionId,
    pub(crate) session_type: SessionType,
    pub(crate) dnn: Option<Dnn>,
    /// How often the phone has asked for it again since it last had it.
    pub(crate) tries: u8,
    /// Whether the phone asks again if this attempt fails.
    pub(crate) asks_again: bool,
}

/// The data sessions of a registered phone. One that is not here is inactive.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct DataSessions {
    all: SmallMap<PduSessionId, Entry>,
    /// The transaction in which each session was last closed because the phone asked for
    /// it. If the network did not get the confirmation, it closes the session again in
    /// that transaction (§6.3.3.3).
    closed: SmallMap<PduSessionId, Transaction>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    /// The data network that the phone asked for.
    dnn: Option<Dnn>,
    /// What it asked for. The network may have chosen less.
    session_type: SessionType,
    /// As in [`Wanted`].
    tries: u8,
    /// Whether the phone asks for it again if it does not get it or loses it.
    asks_again: bool,
    state: State,
    /// Whether an open session can carry packets. It cannot after the connection ended,
    /// until the network brings the user plane back.
    has_user_plane: bool,
    /// If the network said that it serves the phone, but did not bring the user plane back. Boxed, because
    /// few phones have it.
    in_vain: Option<Box<InVain>>,
    /// What it sent so far of what it may send, if the phone keeps to that.
    #[serde(default)]
    sent: Passed,
}

/// The states of TS 24.501 §6.1.3.2 that are implemented, without the inactive one.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum State {
    Opening(Procedure),
    Open(Box<DataSession>),
    /// The session is absent if the phone could not use what the network offered.
    Closing(Procedure, Option<Box<DataSession>>),
}

/// A request that the network has not answered yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Procedure {
    transaction: Transaction,
    /// The octets of the request.
    request: Vec<u8>,
    /// How often it was sent.
    sent: u8,
    /// Whether only T3580 or T3582 may repeat it, because the timer was the reason to send it last
    /// or, to open a session, because the network has reacted since (TS 24.501 §6.4.1.6 h and
    /// §6.4.3.5 f).
    waits_for_timer: bool,
    /// T3580 or T3582.
    answer_due: TimerId,
}

/// Which procedure of a session the transaction of a message belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Procedures {
    Opening,
    Closing,
    /// The network started the procedure.
    OfNetwork,
    /// None that the phone knows.
    Unknown,
}

/// After requests for a user plane that the network accepted, but that brought none, for example because
/// the gNB does not reach the UPF. When the phone asks again is up to the phone (TS 24.501 §5.6.1.4.1, NOTE 1).
#[derive(Clone, Debug, Serialize, Deserialize)]
struct InVain {
    /// Another gNB may have what this one lacks.
    gnb: NodeId,
    tries: u8,
    /// Until then, the phone does not ask again.
    until: Time,
}

/// How long the phone waits after the first such request. Each further wait is twice as long. These
/// times are our choice.
const FIRST_WAIT: Duration = Duration::from_secs(10);
/// How long it waits at most.
const LONGEST_WAIT: Duration = Duration::from_mins(1);

impl Entry {
    /// The session, if the phone asks for it again.
    fn wanted(&self, session: PduSessionId) -> Wanted {
        Wanted {
            session,
            session_type: self.session_type,
            dnn: self.dnn.clone(),
            tries: self.tries,
            asks_again: self.asks_again,
        }
    }
}

impl Procedure {
    /// Goes on in another transaction.
    fn restart(&mut self, transaction: Transaction) {
        self.transaction = transaction;
        // After the discriminator and the number of the session (TS 24.501 §9.6).
        self.request[2] = transaction.get();
    }
}

impl State {
    const fn procedure(&self) -> Option<&Procedure> {
        match self {
            Self::Opening(procedure) | Self::Closing(procedure, _) => Some(procedure),
            Self::Open(_) => None,
        }
    }
}

impl DataSessions {
    pub(crate) fn open(&self) -> impl Iterator<Item = (PduSessionId, &DataSession)> {
        self.all
            .iter()
            .filter_map(|(id, entry)| match &entry.state {
                State::Open(session) => Some((*id, &**session)),
                State::Opening(_) | State::Closing(..) => None,
            })
    }

    /// Whether a session is open, but cannot carry packets.
    pub(crate) fn lacks_user_plane(&self, id: PduSessionId) -> bool {
        let entry = self.all.get(&id);
        entry.is_some_and(|it| matches!(it.state, State::Open(_)) && !it.has_user_plane)
    }

    /// Whether an open session can carry packets.
    pub(crate) fn has_user_plane(&self, id: PduSessionId) -> bool {
        self.all.get(&id).is_some_and(|entry| entry.has_user_plane)
    }

    /// What an open session may send in this flow and others without a guaranteed rate, what it sent so far in
    /// all of them, and its slice. `None` if the flow has a guaranteed rate, because this limit is not about it
    /// (TS 23.501 §5.7.2.6).
    pub(crate) fn rate(
        &mut self,
        id: PduSessionId,
        flow: Qfi,
    ) -> Option<(RateLimit, &mut Passed, Option<Snssai>)> {
        let entry = self.all.get_mut(&id)?;
        let State::Open(session) = &entry.state else {
            return None;
        };
        let mut flows = session.flows.iter();
        if flows.any(|it| it.flow == flow && it.rates.is_some()) {
            return None;
        }
        let limit = RateLimit {
            rate: session.ambr.uplink.get(),
            window: WINDOW,
        };
        Some((limit, &mut entry.sent, session.slice))
    }

    /// Whether any session can carry packets.
    pub(crate) fn have_user_plane(&self) -> bool {
        self.all.values().any(|entry| entry.has_user_plane)
    }

    /// The sessions that can carry packets.
    pub(crate) fn with_user_plane(&self) -> impl Iterator<Item = PduSessionId> {
        let all = self.all.iter();
        all.filter_map(|(id, entry)| entry.has_user_plane.then_some(*id))
    }

    /// Whether the phone asked to open or close a session, and has no answer yet.
    pub(crate) fn wait_for_answer(&self) -> bool {
        let mut entries = self.all.values();
        entries.any(|entry| entry.state.procedure().is_some())
    }

    /// The network brought the user plane of a session back.
    pub(crate) fn activate(&mut self, id: PduSessionId) {
        if let Some(entry) = self.all.get_mut(&id) {
            entry.has_user_plane = true;
            entry.in_vain = None;
        }
    }

    /// The network accepted a request for the user planes of these sessions, which the phone sent at this
    /// gNB. A user plane comes before that.
    pub(crate) fn were_asked(&mut self, ids: &BTreeSet<PduSessionId>, gnb: NodeId, now: Time) {
        for id in ids {
            let entry = self.all.get_mut(id).filter(|entry| !entry.has_user_plane);
            if let Some(entry) = entry {
                let earlier = entry.in_vain.as_ref().filter(|it| it.gnb == gnb);
                let tries = earlier.map_or(0, |it| it.tries);
                let wait = FIRST_WAIT
                    .saturating_mul(1 << tries.min(3))
                    .min(LONGEST_WAIT);
                entry.in_vain = Some(Box::new(InVain {
                    gnb,
                    tries: tries.saturating_add(1),
                    until: now.after(wait),
                }));
            }
        }
    }

    /// The phone may ask for every user plane at once.
    pub(crate) fn forget_waits(&mut self) {
        for entry in self.all.values_mut() {
            entry.in_vain = None;
        }
    }

    /// Whether it is too early to ask this gNB for the user plane of a session again.
    pub(crate) fn asked_in_vain(&self, id: PduSessionId, gnb: NodeId, now: Time) -> bool {
        let in_vain = self.all.get(&id).and_then(|entry| entry.in_vain.as_ref());
        in_vain.is_some_and(|it| it.gnb == gnb && now < it.until)
    }

    /// These sessions stay open, but have no user plane any more.
    pub(crate) fn deactivate(&mut self, ids: &[PduSessionId]) {
        for id in ids {
            if let Some(entry) = self.all.get_mut(id) {
                entry.has_user_plane = false;
            }
        }
    }

    /// The next number that no procedure uses (TS 24.501 §6.4.1.2). `last` is the one that
    /// was given out last, and changes.
    fn new_transaction(&self, last: &mut u8) -> Transaction {
        let mut used = (self.all.values())
            .filter_map(|entry| entry.state.procedure())
            .map(|procedure| procedure.transaction)
            .chain(self.closed.values().copied())
            .collect::<Vec<_>>();
        used.sort_unstable();
        loop {
            *last = if *last >= 254 { 1 } else { *last + 1 };
            // At most two numbers per session are in use, so this ends soon.
            if let Some(new) = Transaction::new(*last)
                && used.binary_search(&new).is_err()
            {
                return new;
            }
        }
    }

    /// The phone wants this session again, if it is not done with it yet.
    pub(crate) fn want_again(&mut self, session: PduSessionId) {
        if let Some(entry) = self.all.get_mut(&session) {
            entry.asks_again = true;
        }
    }

    /// The phone does not ask by itself again for this session, or for any if absent.
    pub(crate) fn stop_wanting(&mut self, session: Option<PduSessionId>) {
        let entries = self.all.iter();
        let same = entries.filter(|(id, _)| session.is_none_or(|session| session == **id));
        let ids: Vec<_> = same.map(|(id, _)| *id).collect();
        for id in ids {
            if let Some(entry) = self.all.get_mut(&id) {
                entry.asks_again = false;
            }
        }
    }

    /// What the phone asks for if it opens this session again.
    pub(crate) fn wanted(&self, session: PduSessionId) -> Option<Wanted> {
        let entry = self.all.get(&session)?;
        Some(Wanted {
            session,
            session_type: entry.session_type,
            dnn: entry.dnn.clone(),
            // It is not the first time, so it asks again if the network has it wait.
            tries: entry.tries.max(1),
            asks_again: true,
        })
    }

    /// Whether the phone has this session, in whatever state.
    pub(crate) fn has(&self, id: PduSessionId) -> bool {
        self.all.contains_key(&id)
    }

    /// Drops the sessions that the network does not have, if it said which it has
    /// (TS 24.501 §5.5.1.3.4 and §5.6.1.4.1).
    pub(crate) fn keep_only(
        &mut self,
        known: Option<&BTreeSet<PduSessionId>>,
        retries: &mut Retries,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(known) = known else {
            return;
        };
        let is_opening = |entry: &Entry| matches!(entry.state, State::Opening(_));
        let there = self.all.iter().filter(|(_, entry)| !is_opening(entry));
        let gone: Vec<_> = there.map(|(id, _)| *id).collect();
        for id in gone.into_iter().filter(|id| !known.contains(id)) {
            self.drop_session(id, SessionFailure::UnknownToNetwork, retries, ctx);
        }
    }

    /// The sessions that the phone has, also those that are being opened or closed
    /// (TS 24.501 §9.11.3.44).
    pub(crate) fn numbers(&self) -> BTreeSet<PduSessionId> {
        self.all.keys().copied().gather()
    }

    pub(crate) fn is_closing(&self, id: PduSessionId) -> bool {
        let state = self.all.get(&id).map(|entry| &entry.state);
        matches!(state, Some(State::Closing(..)))
    }

    fn procedure_of(&self, id: PduSessionId, transaction: Option<Transaction>) -> Procedures {
        let Some(transaction) = transaction else {
            return Procedures::OfNetwork;
        };
        match self.all.get(&id).map(|entry| &entry.state) {
            Some(State::Opening(procedure)) if procedure.transaction == transaction => {
                Procedures::Opening
            }
            Some(State::Closing(procedure, _)) if procedure.transaction == transaction => {
                Procedures::Closing
            }
            _ => Procedures::Unknown,
        }
    }

    /// Takes a session out, and stops waiting for an answer about it.
    fn take(&mut self, id: PduSessionId, ctx: &mut Ctx<'_>) -> Option<Entry> {
        let entry = self.all.remove(&id)?;
        if let Some(procedure) = entry.state.procedure() {
            ctx.cancel_timer(procedure.answer_due);
        }
        Some(entry)
    }

    /// Forgets a session without telling the network.
    fn drop_session(
        &mut self,
        id: PduSessionId,
        reason: SessionFailure,
        retries: &mut Retries,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(entry) = self.take(id, ctx) else {
            return;
        };
        if !matches!(entry.state, State::Closing(..)) {
            retries.failed(entry.wanted(id), reason);
        }
        match entry.state {
            State::Opening(_) => ctx.emit(|| Event::SessionNotOpened {
                session: id,
                reason,
            }),
            State::Open(_) | State::Closing(_, Some(_)) => ctx.emit(|| Event::SessionClosed {
                session: id,
                reason: SessionEnd::Dropped(reason),
            }),
            // The phone has already reported that it did not open.
            State::Closing(_, None) => {}
        }
    }

    /// The registration ended, and the sessions with it. The specification says so of a
    /// phone that deregisters (TS 24.501 §5.5.2.2.3).
    pub(crate) fn end(mut self, retries: &mut Retries, ctx: &mut Ctx<'_>) {
        let ids: Vec<_> = self.all.keys().copied().collect();
        for id in ids {
            self.drop_session(id, SessionFailure::RegistrationEnded, retries, ctx);
        }
    }

    /// The connection ended. The sessions stay, and so do the requests that the network has not
    /// answered. [`Phone::ask_again`] and the timers repeat them.
    pub(crate) fn disconnect(&mut self) {
        for entry in self.all.values_mut() {
            entry.has_user_plane = false;
        }
    }

    /// The network reports an error (TS 24.501 §6.5.2).
    fn handle_status(
        &mut self,
        id: PduSessionId,
        procedure: Procedures,
        cause: SmCause,
        retries: &mut Retries,
        ctx: &mut Ctx<'_>,
    ) {
        ctx.emit(|| Event::ReportedBySmf { session: id, cause });
        let is_known = matches!(procedure, Procedures::Opening | Procedures::Closing);
        let aborts = match cause {
            SmCause::PtiMismatch | SmCause::InvalidPtiValue => is_known,
            SmCause::MessageTypeNotImplemented => true,
            _ => false,
        };
        if !aborts {
            return;
        }
        let reason = SessionFailure::Aborted(cause);
        match self.all.get_mut(&id) {
            // It stays open, because only the attempt to close it ends.
            Some(Entry {
                state: state @ State::Closing(_, Some(_)),
                ..
            }) => {
                if let State::Closing(procedure, Some(session)) = state {
                    ctx.cancel_timer(procedure.answer_due);
                    *state = State::Open(session.clone());
                }
                ctx.emit(|| Event::SessionNotClosed {
                    session: id,
                    reason,
                });
            }
            Some(Entry {
                state: State::Opening(_) | State::Closing(_, None),
                ..
            }) => self.drop_session(id, reason, retries, ctx),
            Some(Entry {
                state: State::Open(_),
                ..
            })
            | None => {}
        }
    }
}

/// Whether a session has the address that its type needs (TS 24.501 §6.2.4.2).
const fn has_address(accept: &EstablishmentAccept) -> bool {
    match accept.session_type {
        SessionType::Ipv4 => matches!(accept.address, Some(PduAddress::V4(_))),
        SessionType::Ipv6 => matches!(accept.address, Some(PduAddress::V6(_))),
        SessionType::Ipv4v6 => matches!(accept.address, Some(PduAddress::V4v6(..))),
        SessionType::Ethernet | SessionType::Unstructured => true,
    }
}

impl Phone {
    /// Remembers a session that the phone cannot ask for before it is registered
    /// (TS 24.501 §6.1.1), unless it is not going to be.
    pub(crate) fn open_later(&mut self, wanted: Wanted, will_register: bool, ctx: &mut Ctx<'_>) {
        let session = wanted.session;
        let reason = if !will_register {
            SessionFailure::NotConnected
        } else if self.wanted.iter().any(|other| other.session == session) {
            SessionFailure::InUse
        } else {
            self.wanted.push(wanted);
            return;
        };
        ctx.emit(|| Event::SessionNotOpened { session, reason });
    }

    /// Asks for the sessions that the phone remembers, if it is registered now. Forgets them
    /// if it is not going to be.
    pub(crate) fn open_wanted(&mut self, ctx: &mut Ctx<'_>) {
        if self.wanted.is_empty() {
            return;
        }
        self.advance(ctx, |phone, state, ctx| match state {
            PhoneState::Registered(mut registered) => {
                for wanted in core::mem::take(&mut phone.wanted) {
                    phone.open_session(&mut registered, wanted, ctx);
                }
                phone.stay(registered, ctx)
            }
            state => {
                if !phone.will_register(&state) {
                    phone.forget_wanted(ctx);
                }
                state
            }
        });
    }

    /// The phone does not ask any more for the sessions that it remembers.
    pub(crate) fn forget_wanted(&mut self, ctx: &mut Ctx<'_>) {
        for Wanted { session, .. } in core::mem::take(&mut self.wanted) {
            let reason = SessionFailure::RegistrationEnded;
            ctx.emit(|| Event::SessionNotOpened { session, reason });
        }
    }

    /// Closes a session while the phone is not registered. It can only be one that the phone
    /// has not asked for yet.
    pub(crate) fn close_unregistered(&mut self, session: PduSessionId, ctx: &mut Ctx<'_>) {
        let before = self.wanted.len();
        self.wanted.retain(|wanted| wanted.session != session);
        if self.wanted.len() < before {
            let reason = SessionFailure::Withdrawn;
            ctx.emit(|| Event::SessionNotOpened { session, reason });
        } else {
            let reason = SessionFailure::NotConnected;
            ctx.emit(|| Event::SessionNotClosed { session, reason });
        }
    }

    /// Asks for a session (TS 24.501 §6.4.1.2), if the phone has a connection for that.
    /// Otherwise it needs one first.
    pub(crate) fn open_session(
        &mut self,
        registered: &mut Registered,
        wanted: Wanted,
        ctx: &mut Ctx<'_>,
    ) {
        let id = wanted.session;
        let refusal = if registered.sessions.has(id) || registered.will_open(id) {
            Some(SessionFailure::InUse)
        } else if self.waits.forbid(wanted.dnn.as_ref(), ctx.now()) {
            Some(SessionFailure::MustWait)
        } else {
            None
        };
        if let Some(reason) = refusal {
            ctx.emit(|| Event::SessionNotOpened {
                session: id,
                reason,
            });
            if reason == SessionFailure::MustWait {
                self.retries.failed(wanted, reason);
            }
            return;
        }
        if !registered.may_use_connection() {
            registered.needs_connection(Errand::Open(wanted), &mut self.retries, ctx);
            return;
        }
        let Wanted {
            session_type,
            dnn,
            tries,
            asks_again,
            ..
        } = wanted;
        let request = EstablishmentRequest {
            session_type: Some(session_type),
            ..EstablishmentRequest::default()
        };
        let procedure = self.start(registered, id, request.into(), ctx);
        let state = State::Opening(procedure);
        let entry = Entry {
            dnn,
            session_type,
            tries,
            asks_again,
            state,
            has_user_plane: false,
            in_vain: None,
            sent: Passed::default(),
        };
        self.request(id, &entry, &mut registered.session, ctx);
        registered.sessions.all.insert(id, entry);
    }

    /// Asks to release a session (TS 24.501 §6.4.3.2).
    pub(crate) fn close_session(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        ctx: &mut Ctx<'_>,
    ) {
        if registered.will_open(id) {
            registered.withdraw(id);
            let reason = SessionFailure::Withdrawn;
            ctx.emit(|| Event::SessionNotOpened {
                session: id,
                reason,
            });
            return;
        }
        // Also if the phone cannot close it now, or finds out that it is gone.
        registered.sessions.stop_wanting(Some(id));
        let entry = registered.sessions.all.remove(&id);
        let reason = match entry {
            Some(entry) => {
                let is_open = matches!(entry.state, State::Open(_));
                if is_open && registered.may_use_connection() {
                    self.start_closing(registered, id, entry, SmCause::RegularDeactivation, ctx);
                    return;
                }
                registered.sessions.all.insert(id, entry);
                if is_open && !registered.will_close(id) {
                    registered.needs_connection(Errand::Close(id), &mut self.retries, ctx);
                    return;
                }
                SessionFailure::NotOpen
            }
            None => SessionFailure::NotOpen,
        };
        ctx.emit(|| Event::SessionNotClosed {
            session: id,
            reason,
        });
    }

    fn start_closing(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        entry: Entry,
        cause: SmCause,
        ctx: &mut Ctx<'_>,
    ) {
        let session = match entry.state {
            State::Open(session) => Some(session),
            State::Opening(_) | State::Closing(..) => None,
        };
        let request = ReleaseRequest { cause: Some(cause) };
        let procedure = self.start(registered, id, request.into(), ctx);
        let entry = Entry {
            state: State::Closing(procedure, session),
            ..entry
        };
        self.request(id, &entry, &mut registered.session, ctx);
        registered.sessions.all.insert(id, entry);
    }

    /// Prepares a request in a transaction of its own.
    fn start(
        &mut self,
        registered: &Registered,
        id: PduSessionId,
        body: Body,
        ctx: &mut Ctx<'_>,
    ) -> Procedure {
        let transaction = (registered.sessions).new_transaction(&mut self.last_transaction);
        let request = sm::Message {
            session: Some(id),
            transaction: Some(transaction),
            body,
        };
        Procedure {
            transaction,
            request: request.encode().expect("requests are short"),
            sent: 1,
            waits_for_timer: false,
            answer_due: ctx.set_timer(ANSWER_TIMEOUT, Timer::SessionAnswer(id)),
        }
    }

    /// Sends the request of a session that is opening or closing, for the first time or
    /// again (TS 24.501 §5.4.5.2.2).
    fn request(
        &mut self,
        id: PduSessionId,
        entry: &Entry,
        session: &mut Session,
        ctx: &mut Ctx<'_>,
    ) {
        let (procedure, request, dnn) = match &entry.state {
            State::Opening(procedure) => (procedure, Some(RequestType::Initial), entry.dnn.clone()),
            State::Closing(procedure, _) => (procedure, None, None),
            State::Open(_) => return,
        };
        let transport = UlNasTransport {
            session: id,
            payload: NasContainer(procedure.request.clone()),
            request,
            slice: None,
            dnn,
        };
        self.send(transport, session, ctx);
    }

    /// Sends a message that needs no answer.
    fn tell(
        &mut self,
        session: &mut Session,
        id: PduSessionId,
        transaction: Option<Transaction>,
        body: impl Into<Body>,
        ctx: &mut Ctx<'_>,
    ) {
        let message = sm::Message {
            session: Some(id),
            transaction,
            body: body.into(),
        };
        let transport = UlNasTransport {
            session: id,
            payload: NasContainer(message.encode().expect("a cause always fits")),
            request: None,
            slice: None,
            dnn: None,
        };
        self.send(transport, session, ctx);
    }

    /// The connection ended. A request that the network has not answered may have been lost with
    /// it, so the phone repeats it at once, if it may (TS 24.501 §6.4.1.6 h and §6.4.3.5 f).
    /// Otherwise it waits for T3580 or T3582, as it also does after the last attempt.
    ///
    /// Against §6.4.1.6 h, a request to open a session goes out in a new transaction. If the
    /// network got the first request, it starts over with the second one (§6.4.1.7 c). With the
    /// same transaction, the phone could take the answer to the first for the one to the second.
    pub(crate) fn ask_again(&mut self, registered: &mut Registered, ctx: &mut Ctx<'_>) {
        let entries = registered.sessions.all.iter();
        let is_due = |it: &Procedure| !it.waits_for_timer && it.sent < MAX_SENT;
        let due = entries.filter(|(_, entry)| entry.state.procedure().is_some_and(is_due));
        let due: Vec<_> = due.map(|(id, _)| *id).collect();
        for id in due {
            let sessions = &mut registered.sessions;
            let is_closing = sessions.is_closing(id);
            let new = (!is_closing).then(|| sessions.new_transaction(&mut self.last_transaction));
            if let Some(Entry { state, .. }) = sessions.all.get_mut(&id)
                && let (State::Opening(procedure), Some(new)) = (state, new)
            {
                procedure.restart(new);
            }
            self.repeat_session_request(registered, id, false, ctx);
        }
    }

    /// T3580 or T3582 expired (TS 24.501 §6.4.1.6 and §6.4.3.5), or the connection ended.
    /// A phone without a connection asks for one first. If it does not get one, that counts as an
    /// attempt too, and the next one follows when the timer expires.
    pub(crate) fn repeat_session_request(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        by_timer: bool,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(entry) = registered.sessions.all.get_mut(&id) else {
            return;
        };
        let (State::Opening(procedure) | State::Closing(procedure, _)) = &mut entry.state else {
            return;
        };
        if procedure.sent >= MAX_SENT {
            if registered.sessions.is_closing(id) {
                registered.needs_update();
            }
            (registered.sessions).drop_session(
                id,
                SessionFailure::NoAnswer,
                &mut self.retries,
                ctx,
            );
            return;
        }
        procedure.sent += 1;
        procedure.waits_for_timer = by_timer;
        ctx.cancel_timer(procedure.answer_due);
        procedure.answer_due = ctx.set_timer(ANSWER_TIMEOUT, Timer::SessionAnswer(id));
        if registered.may_use_connection() {
            self.send_session_request(registered, id, ctx);
        } else if !registered.will_repeat(id) {
            registered.needs_connection(Errand::Repeat(id), &mut self.retries, ctx);
        }
    }

    /// Sends a request again that the network has not answered, if there still is one.
    pub(crate) fn send_session_request(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        ctx: &mut Ctx<'_>,
    ) {
        if let Some(entry) = registered.sessions.all.get(&id) {
            self.request(id, entry, &mut registered.session, ctx);
        }
    }

    /// Handles what the core sends about a session (TS 24.501 §5.4.5.3.3).
    pub(crate) fn handle_transport(
        &mut self,
        registered: &mut Registered,
        transport: &DlNasTransport,
        ctx: &mut Ctx<'_>,
    ) {
        let id = transport.session;
        if let Some(entry) = registered.sessions.all.get_mut(&id)
            && let State::Opening(procedure) = &mut entry.state
        {
            procedure.waits_for_timer = true;
        }
        let NasContainer(octets) = &transport.payload;
        let decoded = sm::Message::decode(octets);
        let modifies = match &decoded {
            Ok(message) => matches!(message.body, Body::ModificationCommand(_)),
            Err(error) => error.is_modification_command(),
        };
        if transport.cause.is_some() {
            self.handle_returned_message(registered, transport, decoded.ok(), ctx);
            return;
        }
        let (message, fault) = match decoded {
            Ok(message) => (message, None),
            Err(error) => {
                ctx.emit(|| Event::UndecodableSession(error));
                let Some(answer) = error.answer(Side::Phone) else {
                    return;
                };
                (answer, Some(error))
            }
        };
        // The number 0 in the message is ignored (§7.3.2), and so is another session than
        // the one that the AMF names.
        if message.session != Some(id) {
            self.drop_message(ctx);
            return;
        }
        let entry = registered.sessions.all.get(&id);
        if modifies && matches!(entry.map(|entry| &entry.state), Some(State::Closing(..))) {
            // The session goes away, so its changes do not matter (§6.4.3.5).
            self.drop_message(ctx);
            return;
        }
        match fault {
            None => self.handle_session_message(registered, id, message, ctx),
            Some(error) => self.handle_faulty_message(registered, id, message, error, ctx),
        }
    }

    fn handle_session_message(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        message: sm::Message,
        ctx: &mut Ctx<'_>,
    ) {
        let transaction = message.transaction;
        let procedure = registered.sessions.procedure_of(id, transaction);
        match (message.body, procedure) {
            (Body::EstablishmentAccept(accept), Procedures::Opening) => {
                self.accept(registered, id, transaction, accept, ctx);
            }
            // §6.4.1.4.
            (Body::EstablishmentReject(reject), Procedures::Opening) => {
                if let Some(Entry { dnn, .. }) = registered.sessions.all.get(&id) {
                    let dnn = dnn.clone();
                    (self.waits).rejected(dnn, reject.cause, reject.back_off, ctx.now());
                }
                let reason = SessionFailure::Rejected(reject.cause);
                registered
                    .sessions
                    .drop_session(id, reason, &mut self.retries, ctx);
            }
            // The phone closes it anyway (§6.4.3.4).
            (Body::ReleaseReject(reject), Procedures::Closing) => {
                let reason = SessionFailure::Rejected(reject.cause);
                registered
                    .sessions
                    .drop_session(id, reason, &mut self.retries, ctx);
            }
            (Body::ModificationCommand(command), _) => {
                self.modify(registered, id, transaction, Ok(command), ctx);
            }
            (Body::ReleaseCommand(command), _) => {
                self.release(registered, id, transaction, Ok(command), ctx);
            }
            (Body::Status(Status { cause }), _) => {
                (registered.sessions).handle_status(id, procedure, cause, &mut self.retries, ctx);
            }
            (
                Body::EstablishmentAccept(_)
                | Body::EstablishmentReject(_)
                | Body::ReleaseReject(_),
                _,
            ) => self.refuse_answer(registered, id, transaction, procedure, ctx),
            // What only a phone sends (§7.4).
            _ => {
                let cause = SmCause::MessageTypeNotImplemented;
                self.tell(
                    &mut registered.session,
                    id,
                    transaction,
                    Status { cause },
                    ctx,
                );
                self.drop_message(ctx);
            }
        }
    }

    /// Handles an answer of the network that fits no request (TS 24.501 §7.3.1 and §7.4).
    fn refuse_answer(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        transaction: Option<Transaction>,
        procedure: Procedures,
        ctx: &mut Ctx<'_>,
    ) {
        let cause = match procedure {
            Procedures::OfNetwork => None,
            Procedures::Unknown => Some(SmCause::PtiMismatch),
            Procedures::Opening | Procedures::Closing => Some(SmCause::MessageTypeNotCompatible),
        };
        if let Some(cause) = cause {
            self.tell(
                &mut registered.session,
                id,
                transaction,
                Status { cause },
                ctx,
            );
        }
        self.drop_message(ctx);
    }

    /// Handles a message that the phone cannot use as it is. `answer` is what the codec
    /// would answer, which also tells what kind of message it was.
    fn handle_faulty_message(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        answer: sm::Message,
        error: DecodeError,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(cause) = error.cause(Side::Phone) else {
            return;
        };
        let transaction = answer.transaction;
        let procedure = registered.sessions.procedure_of(id, transaction);
        let fits = match error.ends(Side::Phone) {
            Some(sm::Procedure::Establishment) => procedure == Procedures::Opening,
            Some(sm::Procedure::Release) => procedure == Procedures::Closing,
            // In a transaction that the phone knows, only the type is wrong.
            Some(sm::Procedure::Modification) => procedure != Procedures::Unknown,
            None => true,
        };
        if !fits {
            self.refuse_answer(registered, id, transaction, procedure, ctx);
            return;
        }
        match answer.body {
            // An accept (§6.4.1.3 and §7.5.3).
            Body::ReleaseRequest(_) => {
                let Some(entry) = registered.sessions.take(id, ctx) else {
                    return;
                };
                ctx.emit(|| Event::SessionNotOpened {
                    session: id,
                    reason: SessionFailure::Unusable(cause),
                });
                self.start_closing(registered, id, entry, cause, ctx);
            }
            // A command to release the session, which happens nevertheless (§7.5.3).
            Body::ReleaseComplete(_) => {
                self.release(registered, id, transaction, Err(cause), ctx);
            }
            // A command to change the session (§6.3.2.4).
            Body::ModificationCommandReject(_) => {
                self.modify(registered, id, transaction, Err(cause), ctx);
            }
            body => self.tell(&mut registered.session, id, transaction, body, ctx),
        }
    }

    /// The session is there (TS 24.501 §6.4.1.3).
    fn accept(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        transaction: Option<Transaction>,
        accept: EstablishmentAccept,
        ctx: &mut Ctx<'_>,
    ) {
        if !has_address(&accept) {
            // No clause says what to do then, so the general rule holds (§7.8).
            let cause = SmCause::SemanticallyIncorrectMessage;
            self.tell(
                &mut registered.session,
                id,
                transaction,
                Status { cause },
                ctx,
            );
            self.drop_message(ctx);
            return;
        }
        let Some(Entry {
            dnn,
            session_type,
            asks_again,
            ..
        }) = registered.sessions.take(id, ctx)
        else {
            return;
        };
        let session = DataSession {
            session_type: accept.session_type,
            ssc_mode: accept.ssc_mode,
            address: accept.address,
            dnn: accept.dnn,
            slice: accept.slice,
            qos_rules: accept.qos_rules,
            flows: accept.flows,
            ambr: accept.ambr,
        };
        ctx.emit(|| Event::SessionOpened {
            session: id,
            session_type: session.session_type,
            address: session.address,
            dnn: session.dnn.clone(),
        });
        let state = State::Open(Box::new(session));
        let entry = Entry {
            dnn,
            session_type,
            tries: 0,
            asks_again,
            state,
            has_user_plane: true,
            in_vain: None,
            sent: Passed::default(),
        };
        registered.sessions.all.insert(id, entry);
        self.leaves_second(id);
    }

    /// The network changes an open session (TS 24.501 §6.3.2). A command that cannot be
    /// followed comes as the reason for that.
    fn modify(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        transaction: Option<Transaction>,
        command: Result<ModificationCommand, SmCause>,
        ctx: &mut Ctx<'_>,
    ) {
        // The phone never asks for a change, so a transaction fits nothing (§7.3.1).
        let procedure = registered.sessions.procedure_of(id, transaction);
        if procedure != Procedures::OfNetwork {
            self.refuse_answer(registered, id, transaction, procedure, ctx);
            return;
        }
        let entry = registered.sessions.all.get_mut(&id);
        let Some(Entry { dnn, state, .. }) = entry else {
            // §6.3.2.6 a.
            let cause = SmCause::InvalidSessionIdentity;
            let status = Status { cause };
            self.tell(&mut registered.session, id, transaction, status, ctx);
            self.drop_message(ctx);
            return;
        };
        let State::Open(session) = state else {
            // It is about an earlier session with this number.
            self.drop_message(ctx);
            return;
        };
        let changed = command.map_err(NotChanged::Refused).and_then(|command| {
            let DataSession {
                qos_rules, flows, ..
            } = &**session;
            let (rules, flows) = command.change(qos_rules, flows, session.session_type)?;
            Ok((rules, flows, command.ambr.unwrap_or(session.ambr)))
        });
        self.waits.modified(dnn.clone());
        let (rules, flows, ambr) = match changed {
            Ok(changed) => changed,
            Err(NotChanged::Released(cause)) => {
                if let Some(entry) = registered.sessions.take(id, ctx) {
                    ctx.emit(|| Event::SessionNotChanged { session: id, cause });
                    self.start_closing(registered, id, entry, cause, ctx);
                }
                return;
            }
            Err(NotChanged::Refused(cause)) => {
                let reject = ModificationCommandReject { cause };
                self.tell(&mut registered.session, id, transaction, reject, ctx);
                ctx.emit(|| Event::SessionNotChanged { session: id, cause });
                return;
            }
        };
        // The network repeats a command if it did not get the answer. Then nothing is new.
        let before = (&session.qos_rules, &session.flows, session.ambr);
        let is_new = (&rules, &flows, ambr) != before;
        (session.qos_rules, session.flows, session.ambr) = (rules, flows, ambr);
        if is_new {
            ctx.emit(|| Event::SessionChanged {
                session: id,
                ambr,
                flows: session.flows.clone(),
            });
        }
        let complete = ModificationComplete;
        self.tell(&mut registered.session, id, transaction, complete, ctx);
    }

    /// The network releases a session, by itself or because the phone asked for it
    /// (TS 24.501 §6.3.3.3). A command that cannot be read comes as what is wrong with it.
    fn release(
        &mut self,
        registered: &mut Registered,
        id: PduSessionId,
        transaction: Option<Transaction>,
        command: Result<ReleaseCommand, SmCause>,
        ctx: &mut Ctx<'_>,
    ) {
        let sessions = &mut registered.sessions;
        let complete = ReleaseComplete {
            cause: command.err(),
        };
        let status = match sessions.procedure_of(id, transaction) {
            Procedures::Closing => None,
            // The network overtakes a request of the phone (§6.4.3.5).
            Procedures::OfNetwork => match sessions.all.get(&id).map(|entry| &entry.state) {
                Some(State::Open(_) | State::Closing(..)) => None,
                // The command is about an earlier session with this number (§6.4.1.6).
                Some(State::Opening(_)) => {
                    self.drop_message(ctx);
                    return;
                }
                None => Some(SmCause::InvalidSessionIdentity),
            },
            Procedures::Opening => {
                self.drop_message(ctx);
                return;
            }
            // The network did not get the confirmation (§7.3.1).
            Procedures::Unknown if sessions.closed.get(&id).copied() == transaction => {
                self.tell(&mut registered.session, id, transaction, complete, ctx);
                return;
            }
            Procedures::Unknown => Some(SmCause::PtiMismatch),
        };
        if let Some(cause) = status {
            self.tell(
                &mut registered.session,
                id,
                transaction,
                Status { cause },
                ctx,
            );
            self.drop_message(ctx);
            return;
        }
        let Some(entry) = sessions.take(id, ctx) else {
            return;
        };
        if let Some(transaction) = transaction {
            sessions.closed.insert(id, transaction);
        }
        if let State::Open(_) = entry.state {
            let cause = command.as_ref().map(|command| command.cause);
            // Without a readable cause, nothing speaks against it.
            let cause = cause.unwrap_or(SmCause::NetworkFailure);
            self.retries.released(entry.wanted(id), cause);
        }
        let reason = match command {
            Ok(ReleaseCommand { cause, back_off }) => {
                (self.waits).released(entry.dnn, cause, back_off, ctx.now());
                SessionEnd::Released(cause)
            }
            Err(fault) => SessionEnd::ReleasedWithFault(fault),
        };
        self.tell(&mut registered.session, id, transaction, complete, ctx);
        if let State::Open(_) | State::Closing(_, Some(_)) = entry.state {
            ctx.emit(|| Event::SessionClosed {
                session: id,
                reason,
            });
        }
    }

    /// The AMF sends a message of the phone back that it could not pass on
    /// (TS 24.501 §6.4.1.4.2, §6.4.1.6 and §6.4.3.5).
    fn handle_returned_message(
        &mut self,
        registered: &mut Registered,
        transport: &DlNasTransport,
        returned: Option<sm::Message>,
        ctx: &mut Ctx<'_>,
    ) {
        let id = transport.session;
        let sessions = &mut registered.sessions;
        let returned = returned.filter(|message| message.session == Some(id));
        let (Some(cause), Some(message)) = (transport.cause, returned) else {
            self.drop_message(ctx);
            return;
        };
        let procedure = sessions.procedure_of(id, message.transaction);
        match (message.body, procedure) {
            (Body::EstablishmentRequest(_), Procedures::Opening) => {
                if let Some(Entry { dnn, .. }) = sessions.all.get(&id) {
                    let dnn = dnn.clone();
                    (self.waits).not_forwarded(dnn, cause, transport.back_off, ctx.now());
                }
            }
            (Body::ReleaseRequest(_), Procedures::Closing) => registered.needs_update(),
            _ => {
                self.drop_message(ctx);
                return;
            }
        }
        if cause == GmmCause::RestrictedServiceArea {
            // §5.5.1.3.2 t.
            registered.needs_update();
        }
        let reason = SessionFailure::NotForwarded(cause);
        (registered.sessions).drop_session(id, reason, &mut self.retries, ctx);
    }

    fn drop_message(&self, ctx: &mut Ctx<'_>) {
        let from = self.gnb;
        ctx.emit(|| Event::Unexpected { from });
    }
}
