//! Phones that do what no honest one does: they replay, flood, talk nonsense, use keys that
//! nobody knows, or claim to be somebody else.
//!
//! The rest of the phone does not know about it, and goes on as if nothing happened.

use alloc::{collections::VecDeque, vec, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    damage::damage,
    nas::{
        AccessType, DeregistrationRequest, IdentityResponse, KeySet, Message as Nas, NasContainer,
        RegistrationKind, RegistrationRequest, RequestType, SecurityContext, SecurityHeader, Side,
        UlNasTransport,
        sm::{self, EstablishmentRequest, Transaction},
    },
    ngap::{NasPdu, RrcEstablishmentCause},
    session::SessionType,
    traffic::IpPacket,
};
use rusty_core_crypto::{NasAlgorithm, key::KAmf};
use rusty_core_node::{Time, TimerId};
use rusty_core_types::{Guti, PduSessionId};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Deregistered, Event, Message, Misbehavior, Phone, State, Timer, Uplink,
    habits::Turn,
    session::{CAPABILITY, Security},
};

/// How many of its last messages a phone remembers.
const REMEMBERED: usize = 32;
/// The longest message or packet of random octets.
const MAX_NONSENSE: u64 = 100;

/// The data session that a request in some message asks for. Honest use begins at 1.
const SESSION: PduSessionId = match PduSessionId::new(15) {
    Ok(id) => id,
    Err(_) => panic!("15 is a valid number"),
};

/// How long it is silent before it registers. By then every answer to what it sent before is there, unless a fault or a
/// limit holds it up. For those, its next connection has a number. No longer, or it would not be registered yet at the
/// next step of a timeline.
const CALM: Duration = Duration::from_nanos(1);

/// The kind of message that asks to leave the network.
const GOODBYE: u64 = 3;

/// What a phone needs to misbehave.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Misbehaving {
    /// The last signaling messages that it sent, the oldest first.
    sent: VecDeque<Uplink>,
    plan: Option<Plan>,
    /// When it sent the last message of a plan.
    last: Option<Time>,
    /// When it registers after it misbehaved.
    comeback: Option<TimerId>,
    /// The last identity with which it tried to get the connection of somebody else.
    identity: u16,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Plan {
    how: Misbehavior,
    /// How many messages are left.
    left: u32,
    every: Duration,
    next: Option<TimerId>,
    /// The [turn](crate::habits) in which it does that by itself, until that is over. `None` if it was told to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<Turn>,
}

impl Misbehaving {
    pub(crate) fn remember(&mut self, uplink: &Uplink) {
        if self.sent.len() == REMEMBERED {
            self.sent.pop_front();
        }
        self.sent.push_back(uplink.clone());
    }
}

impl Phone {
    /// Makes the phone keep a copy of the last messages that it sent, so that it can
    /// [replay](Misbehavior::Replay) them. Only do this for phones that will.
    pub fn remember(&mut self) {
        self.misbehaving.get_or_insert_default();
    }

    /// Whether it was told to register and only waits a moment, because it misbehaved.
    pub(crate) fn is_coming_back(&self) -> bool {
        let misbehaving = self.misbehaving.as_ref();
        misbehaving.is_some_and(|misbehaving| misbehaving.comeback.is_some())
    }

    /// The turn in which it misbehaves by itself, if it does.
    pub(crate) fn misbehaves_in(&self) -> Option<Turn> {
        self.misbehaving.as_ref()?.plan?.turn
    }

    /// Whether it was told to misbehave since it last had to register.
    pub(crate) fn was_told_to_misbehave(&self) -> bool {
        let plan = self.misbehaving.as_ref().and_then(|own| own.plan);
        plan.is_some_and(|plan| plan.turn.is_none())
    }

    /// Whether it ever sent something that no honest phone does.
    pub(crate) fn has_misbehaved(&self) -> bool {
        let misbehaving = self.misbehaving.as_ref();
        misbehaving.is_some_and(|misbehaving| misbehaving.last.is_some())
    }

    /// Ends all misbehavior.
    pub(crate) fn behave(&mut self, ctx: &mut Ctx<'_>) {
        let Some(misbehaving) = &mut self.misbehaving else {
            return;
        };
        let plan = misbehaving.plan.take();
        let next = plan.and_then(|plan| plan.next);
        for timer in next.into_iter().chain(misbehaving.comeback.take()) {
            ctx.cancel_timer(timer);
        }
    }

    /// Registers like an honest phone, but not at once if it misbehaved at this very moment.
    /// Else the answer to its last message could come after the new connection has begun.
    pub(crate) fn register_and_behave(&mut self, ctx: &mut Ctx<'_>) {
        self.behave(ctx);
        let last = self.misbehaving.as_ref().and_then(|own| own.last);
        if last == Some(ctx.now()) {
            self.advance(ctx, |phone, state, ctx| {
                let known = phone.stop_everything(state, ctx);
                State::Deregistered(Deregistered {
                    known,
                    ..Deregistered::default()
                })
            });
            let comeback = ctx.set_timer(CALM, Timer::Misbehave);
            self.misbehaving.get_or_insert_default().comeback = Some(comeback);
        } else {
            self.register_anew(ctx);
        }
    }

    /// Misbehaves in the turn that has begun, until that is over.
    pub(crate) fn misbehave_in(
        &mut self,
        turn: Turn,
        (how, every): (Misbehavior, Duration),
        ctx: &mut Ctx<'_>,
    ) {
        let plan = Plan {
            how,
            left: u32::MAX,
            every,
            next: None,
            turn: Some(turn),
        };
        self.carry_out(plan, ctx);
    }

    pub(crate) fn start_misbehaving(
        &mut self,
        how: Misbehavior,
        count: u32,
        every: Duration,
        ctx: &mut Ctx<'_>,
    ) {
        let plan = Plan {
            how,
            left: count,
            every,
            next: None,
            turn: None,
        };
        self.carry_out(plan, ctx);
    }

    fn carry_out(&mut self, plan: Plan, ctx: &mut Ctx<'_>) {
        let how = plan.how;
        self.behave(ctx);
        ctx.emit(|| Event::Misbehaves(how));
        if how == Misbehavior::Flood {
            self.stop_reacting(None, ctx);
            // It leaves its connection for new ones, and does not care for the answers.
            self.advance(ctx, |phone, state, ctx| {
                let known = phone.stop_everything(state, ctx);
                State::Deregistered(Deregistered {
                    known,
                    ..Deregistered::default()
                })
            });
        }
        self.misbehaving.get_or_insert_default().plan = Some(Plan {
            // Without any wait, time could stand still.
            every: plan.every.max(Duration::from_nanos(1)),
            ..plan
        });
        self.misbehave(ctx);
    }

    /// Sends the next message, and plans the one after it.
    pub(crate) fn misbehave(&mut self, ctx: &mut Ctx<'_>) {
        let Some(misbehaving) = &mut self.misbehaving else {
            return;
        };
        if misbehaving.comeback.take().is_some() {
            self.register_anew(ctx);
            return;
        }
        let Some(plan) = &mut misbehaving.plan else {
            return;
        };
        plan.next = None;
        let Some(left) = plan.left.checked_sub(1) else {
            return;
        };
        if plan.turn.is_none() {
            plan.left = left;
        }
        misbehaving.last = Some(ctx.now());
        // Its own state does not know of a connection that this makes or ends, and answers may still come later.
        self.attempt.drops(self.gnb);
        let how = plan.how;
        if left > 0 {
            plan.next = Some(ctx.set_timer(plan.every, Timer::Misbehave));
        }
        match how {
            Misbehavior::Replay => self.replay(ctx),
            Misbehavior::Flood => {
                let request = self.registration_request(ctx).encode();
                let request = request.expect("a request without lists always fits");
                self.connect_with(request, ctx);
                if left == 0 {
                    self.drop_connection(ctx);
                }
            }
            Misbehavior::Malformed => self.send_malformed(ctx),
            Misbehavior::WrongKeys => self.send_with_wrong_keys(ctx),
            Misbehavior::TakeOver => self.take_over(ctx),
            // Its apps do that.
            Misbehavior::RestartModem | Misbehavior::IgnoreWait => {}
        }
    }

    fn replay(&mut self, ctx: &mut Ctx<'_>) {
        let sent = self
            .misbehaving
            .as_ref()
            .map(|misbehaving| &misbehaving.sent);
        let old = sent.and_then(|sent| sent.get(random_index(sent.len(), ctx)));
        match old.cloned() {
            // Not remembered again, or old messages would soon be all that there is.
            Some(uplink) => ctx.send(self.gnb, Message::Uplink(uplink)),
            None => ctx.emit(|| Event::NothingToReplay),
        }
    }

    fn send_malformed(&mut self, ctx: &mut Ctx<'_>) {
        let session = match &self.state {
            State::Registered(registered) => registered.sessions.open().next().map(|(id, _)| id),
            State::Deregistered(_) | State::Registering(_) | State::Leaving(_) => None,
        };
        // Most of what a core reads is signaling.
        if let Some(session) = session
            && let Some(flow) = self.default_flow(session)
            && ctx.random_below(4) == 0
        {
            let packet = IpPacket {
                octets: nonsense(ctx),
                stands_for: None,
                departure: None,
            };
            let uplink = Uplink::Data {
                session,
                flow,
                packet,
            };
            ctx.send(self.gnb, Message::Uplink(uplink));
            return;
        }
        let is_protected = ctx.random_below(4) > 0;
        let mut octets = if ctx.random_below(4) == 0 {
            nonsense(ctx)
        } else {
            // If the core believed one that says goodbye, it would forget the keys, and could
            // check none of what follows.
            let kinds = if is_protected { GOODBYE } else { GOODBYE + 1 };
            let message = self.some_message(kinds, ctx).encode();
            let mut octets = message.expect("short messages always fit");
            for _ in 0..=ctx.random_below(3) {
                damage(&mut octets, &mut |bound| ctx.random_below(bound));
            }
            octets
        };
        // Like the messages of an honest phone, or the core would not look further.
        let header = if self.is_connected() {
            SecurityHeader::IntegrityCiphered
        } else {
            SecurityHeader::Integrity
        };
        if let Some(security) = self.security().filter(|_| is_protected) {
            // It stops once every count is used up, like an honest phone.
            let Ok(protected) = security.context.protect_anything(header, octets) else {
                return;
            };
            octets = protected;
            if ctx.random_below(8) == 0 {
                damage(&mut octets, &mut |bound| ctx.random_below(bound));
            }
        }
        self.send_somehow(octets, ctx);
    }

    fn send_with_wrong_keys(&mut self, ctx: &mut Ctx<'_>) {
        let mut key = [0; 32];
        ctx.fill_random(&mut key);
        let key = KAmf::from_bytes(key);
        let mut context = SecurityContext::new(Side::Phone, &key, NasAlgorithm::Aes);
        let message = self.some_message(GOODBYE + 1, ctx);
        let protected = if self.is_connected() {
            context.protect(&message)
        } else {
            // The network can only look for the keys if it can read who it is.
            match message {
                Nas::RegistrationRequest(request) => context.protect_initial(request),
                Nas::DeregistrationRequest(request) => context.protect_initial(request),
                message => context.protect(&message),
            }
        };
        self.send_somehow(protected.expect("short messages always fit"), ctx);
    }

    /// Claims to be a phone that comes from another gNB. A gNB counts such phones, so this one tries
    /// the numbers one by one. It can only guess the code.
    fn take_over(&mut self, ctx: &mut Ctx<'_>) {
        let misbehaving = self.misbehaving.get_or_insert_default();
        misbehaving.identity = misbehaving.identity.wrapping_add(1);
        let identity = misbehaving.identity;
        let mut code = [0; 4];
        ctx.fill_random(&mut code);
        let arrive = Uplink::Arrive {
            identity,
            code,
            stays: false,
        };
        ctx.send(self.gnb, Message::Uplink(arrive));
    }

    /// The keys that the phone uses for its messages.
    const fn security(&mut self) -> Option<&mut Security> {
        match &mut self.state {
            State::Registered(registered) => registered.session.keys(),
            State::Registering(_) | State::Leaving(_) => None,
            State::Deregistered(deregistered) => deregistered.known.security.as_mut(),
        }
    }

    fn is_connected(&self) -> bool {
        match &self.state {
            State::Registered(registered) => registered.has_radio(),
            State::Registering(_) | State::Leaving(_) => true,
            State::Deregistered(_) => false,
        }
    }

    const fn guti(&self) -> Option<Guti> {
        match &self.state {
            State::Registered(registered) => registered.guti,
            State::Registering(_) | State::Leaving(_) => None,
            State::Deregistered(deregistered) => deregistered.known.guti,
        }
    }

    /// Sends it on the connection that the phone has, or else on a new one.
    fn send_somehow(&self, octets: Vec<u8>, ctx: &mut Ctx<'_>) {
        if self.is_connected() {
            ctx.send(self.gnb, Message::Uplink(Uplink::Nas(NasPdu(octets))));
        } else {
            self.connect_with(octets, ctx);
        }
    }

    fn connect_with(&self, octets: Vec<u8>, ctx: &mut Ctx<'_>) {
        let connect = Uplink::Connect {
            cause: RrcEstablishmentCause::MoSignalling,
            s_tmsi: self.guti().map(Guti::s_tmsi),
            nas: octets.into(),
            attempt: None,
            can_use_two: self.can_use_two(),
        };
        ctx.send(self.gnb, Message::Uplink(connect));
    }

    fn registration_request(&mut self, ctx: &mut Ctx<'_>) -> Nas {
        let key_set = self.key_set();
        let request = RegistrationRequest {
            kind: RegistrationKind::Initial,
            follow_on: false,
            key_set,
            identity: self.identity(self.guti(), ctx),
            security_capability: Some(CAPABILITY),
            requested_slices: None,
            sessions: None,
            container: None,
        };
        request.into()
    }

    fn key_set(&mut self) -> Option<KeySet> {
        self.security()
            .and_then(|keys| KeySet::native(keys.key_set))
    }

    /// One of the messages that an honest phone could send. If the core took it for a real one,
    /// it would do something. Picks from this many kinds, of which [`GOODBYE`] is the last.
    fn some_message(&mut self, kinds: u64, ctx: &mut Ctx<'_>) -> Nas {
        match ctx.random_below(kinds) {
            0 => self.registration_request(ctx),
            GOODBYE => {
                let request = DeregistrationRequest {
                    switch_off: ctx.random_below(2) == 0,
                    access: AccessType::ThreeGpp,
                    key_set: self.key_set(),
                    identity: self.identity(self.guti(), ctx),
                };
                request.into()
            }
            1 => {
                let identity = Some(self.identity(None, ctx));
                IdentityResponse { identity }.into()
            }
            _ => {
                let request = EstablishmentRequest {
                    session_type: Some(SessionType::Ipv4),
                    ..EstablishmentRequest::default()
                };
                let message = sm::Message {
                    session: Some(SESSION),
                    transaction: Transaction::new(1),
                    body: request.into(),
                };
                let transport = UlNasTransport {
                    session: SESSION,
                    payload: NasContainer(message.encode().expect("requests are short")),
                    request: Some(RequestType::Initial),
                    slice: None,
                    dnn: None,
                };
                transport.into()
            }
        }
    }
}

fn random_index(length: usize, ctx: &mut Ctx<'_>) -> usize {
    let index = ctx.random_below(length as u64);
    usize::try_from(index).expect("it is below a number of this type")
}

/// Up to [`MAX_NONSENSE`] random octets.
fn nonsense(ctx: &mut Ctx<'_>) -> Vec<u8> {
    let length = ctx.random_below(MAX_NONSENSE + 1);
    let mut octets = vec![0; usize::try_from(length).expect("it is small")];
    ctx.fill_random(&mut octets);
    octets
}
