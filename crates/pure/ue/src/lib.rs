//! Simulated phone (UE): it registers with the core as a real one does.
//!
//! A [`Phone`] is a [`Node`]. When it is told to [register](Command::Register), it
//! connects to its gNB and exchanges real NAS octets with the AMF (TS 24.501,
//! Release 17). It does not trust the network: its SIM checks that a challenge is
//! genuine and new before it answers, and it takes a message without protection
//! only where the specification allows that.
//!
//! It shares message formats, identifiers and cryptography with the core, and no
//! logic. So a mistake in how the core behaves does not repeat itself here.
//!
//! Once registered, it [opens](Command::OpenSession) and
//! [closes](Command::CloseSession) data sessions, and keeps what the network gives it for
//! each ([`DataSession`]). In an open IPv4 session it can [ping](Command::Ping) a host, and
//! exchange [test traffic](Traffic) with it, also such that the host begins.
//!
//! It leaves the network when it is told to [deregister](Command::Deregister) or is
//! [switched off](Command::SwitchOff), or when the network says so. A phone without a
//! connection makes one for that, if it still has keys. Its data sessions end at once. The
//! temporary identity and the keys stay for the next registration (TS 33.501 §6.8.1.1.1),
//! unless the network made it leave for good.
//!
//! It conceals its permanent identity with the [key of its home network](ConcealmentKey).
//! Without one, it sends the identity in the open.
//!
//! # When something goes wrong
//!
//! After most failures, the phone tries again by itself: up to five times with ten
//! seconds in between, and then again after twelve minutes (TS 24.501 §5.5.1.2.7). It
//! keeps its keys and its temporary identity until the fifth failure. It stops if the
//! network told it to, or did not prove that it is genuine. If a slice that it asks for is not
//! available in its area and it gets no other, it tries again every twelve minutes.
//!
//! Anyone can refuse a phone in a message without protection. Then the phone stops too, but
//! tries again after 30 to 60 minutes. Only after ten such refusals that are about its SIM or
//! its use of 5G, and no success in between, does it stop for good (TS 24.501 §5.3.20.2).
//!
//! A phone that is told to open a data session before it is registered does so once it is, if it
//! is registering or is going to try again by itself (TS 24.501 §6.1.1).
//!
//! If the network did not get an answer, the phone answers the same message again. It
//! takes new keys at any time.
//!
//! # When it moves
//!
//! A phone with a [`Movement`] measures the cells around it from when it is told to register
//! until it is switched off, and [reports](Event::Measured) where it is and how well it hears
//! its gNB. At each measurement without a connection, and whenever it connects, it changes to
//! the gNB that it hears best. That is simpler than TS 38.304 §5.2.4.6, by which a phone
//! changes only if the new cell stays better for a while.
//!
//! While it is registered and has a connection, it tells its gNB about another one that has been
//! better by a margin for a while ([`Movement::handover`]), and changes when its gNB says so. Its
//! data sessions go on. It proves to the new gNB that it has the key for it, which it makes by itself
//! (TS 33.501 §6.9.2.3.4).
//!
//! What it sends when it misbehaves goes to the gNB of its last measurement.
//!
//! # When it rests
//!
//! Its gNB can let it [rest](Event::Rests) (`RRC_INACTIVE`, TS 38.331 §5.3.8). It keeps its keys and
//! sessions, and for the core it is connected. When it has something to send, or its gNB calls it, it asks
//! that gNB to go on. It also says now and then that it is there.
//!
//! Its gNB names others where it can rest too, and it goes there without a word. If it leaves them, it says
//! that it is somewhere else. Wherever it comes back, it shows with its key that it is the one that rested, and
//! has a new key if that is another gNB (TS 33.501 §6.8.2.1.3). If the gNB there cannot find out about it, it
//! connects anew.
//!
//! # When it misbehaves
//!
//! On [command](Command::Misbehave), a phone does what no honest one does, to see how the
//! core copes. It has everything that an attacker with a real SIM has, also its keys. So it can
//! protect nonsense in a valid way.
//!
//! # What it leaves out
//!
//! - It keeps its connection, however weak the signal is, until its gNB hands it over.
//! - If the network refuses to serve it where it is, only a phone that moves looks for another
//!   cell, and only for one in another tracking area. Any other one stops until it is told to
//!   register. A real one also returns to a cell that it did not trust after some minutes.
//! - If a registered phone misses that the network has ended its connection, it takes itself for
//!   connected until it has something to send. So one that says nothing does not tell the network
//!   either that it is still there. T3540 runs only if the phone left, was refused or has to
//!   register again, and in the last case not while a data session has a user plane (TS 24.501
//!   §5.3.1.3 e). After a registration or service it would have to run too (cases b and f).
//! - If the network wants it to register again, it does not open its data sessions again.
//! - What arrives over the radio does not say to which connection it belongs. A real phone has another
//!   identity on the radio (C-RNTI) in each connection. Here, a phone that dropped a connection gives
//!   the next one with that gNB a number, and ignores what comes until the gNB says that it has heard
//!   it. A gNB does not know such a number of an earlier connection. So it takes a late copy of the
//!   message of one, which only a fault makes, for a new connection, and ends the one that the phone
//!   has by then.
//! - It believes a Registration Reject without protection that has cause 81 or 82,
//!   against TS 24.501 §4.4.4.2, because the codec reads both as an unspecified
//!   error.
//! - If it stops resting at the gNB that let it rest, it does not prove who it is, because the simulated radio
//!   does not let anyone send in the name of another phone (`resumeMAC-I`, TS 38.331 §5.3.13.3).
//! - It sends its 5GMM capability only to say that it reads why a slice is full, and only if it is set
//!   up for that. So the network does not know which other features it has.
//! - It never names a slice for a data session, and the network chooses one of those that the
//!   phone may use. After a refusal it does not ask for other slices by itself (TS 24.501
//!   §5.5.1.2.5, cause 62), only again for one that was full.
//! - It does not ask for a slice that was refused in its area if it is told to register while it is
//!   registered, because it is still in that area.
//! - Without a connection, it asks for a service to open or close a data session, to send user
//!   data, because the network called it, or to repeat a request about a session.
//! - It updates its registration only in another tracking area, to say that it is still there, to
//!   tell about a session that it dropped, after it was refused a service in a restricted area
//!   (TS 24.501 §5.5.1.3.2, cases a, b, m and t), or because the network wants it. After five
//!   attempts that failed in its own area, it still asks for services and sends user data
//!   (§5.2.3.2.3). If it is told to leave during an update or in another area, it does not wait for
//!   the update (§5.5.1.3.7 l). Both are issue #401.
//! - It asks only for new sessions, not for changes, but follows those of the network. If the
//!   network refuses a type of session or asks the phone to open one again, it waits for the
//!   next command. In two cases it refuses a change that it should accept, and then ask to delete a
//!   flow (issue #158): a flow besides the default one in a session of unstructured data (TS 24.501
//!   §6.3.2.4 a, case 16), and one that lacks a guaranteed rate next to a valid one (b, case 8).
//! - Pings and test traffic are all that it sends. It drops every packet that it did not ask
//!   for, and does not notice when traffic that it asked for is lost.
//! - It cannot tell the flow of a packet if a rule of the network looks into packets.
//! - It does not know the command of the network to authenticate a session, and answers with
//!   5GSM STATUS, cause 97 (TS 24.501 §7.4).
//! - It does not put its IMEISV in a Security Mode Complete, although a Security Mode Command
//!   can ask for it (TS 24.501 §5.4.2.3). It says it in an Identity Response.

#![no_std]

extern crate alloc;

mod arrivals;
mod authentication;
mod barring;
mod data_session;
mod deregistration;
mod habits;
mod identity;
mod interface;
mod misbehavior;
mod movement;
mod ping;
mod radio_keys;
mod refusals;
mod registration;
mod release;
mod rest;
mod retries;
mod second_gnb;
mod service;
mod session;
mod silence;
mod sim_card;
mod slices;
mod traffic;
mod unsent;
mod update;
mod vanishing;
mod waits;

pub use data_session::DataSession;
pub use habits::{Behavior, DAY, Habits, Part, Plan};
pub use identity::{ConcealmentKey, ReservedKeyId};
pub use interface::{
    App, Command, Departure, Downlink, EapRefusal, Event, Failure, MeasuredSecond, Message,
    Misbehavior, NewTraffic, ResumeCause, SendFailure, SessionEnd, SessionFailure, Timer, Traffic,
    Uplink,
};
pub use movement::{Cells, Movement};
pub use traffic::TrafficCounts;

use alloc::{boxed::Box, vec::Vec};
use core::fmt;

use rusty_core_codec::{
    nas::{
        self, IdentityRequest, IdentityResponse, IdentityType, MobileIdentity, RegistrationAccept,
    },
    ngap::NasPdu,
};
use rusty_core_crypto::key::{K, Opc};
use rusty_core_node::{Input, Node, NodeId, TimerId};
use rusty_core_types::{Guti, Imeisv, PduSessionId, Plmn, STmsi, Snssai, Supi};
use serde::{Deserialize, Serialize};

use data_session::{DataSessions, Wanted};
use deregistration::Leaving;
use identity::Identity;
use misbehavior::Misbehaving;
use movement::Moving;
pub use ping::PING_TIMEOUT;
use ping::Pings;
use refusals::Refusals;
use registration::Registration;
use release::Remainder;
use rest::Resting;
use retries::Retries;
use service::Service;
use session::{Outcome, Security, Session};
use sim_card::SimCard;
use slices::Slices;
use traffic::OwnTraffic;
use unsent::{Unsent, What};
use update::{Update, UpdateEvery};
use vanishing::Vanished;
use waits::Waits;

type Ctx<'a> = rusty_core_node::Ctx<'a, Phone>;

/// What a phone is and where it belongs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The gNB that it connects to. A phone with a [`movement`](Self::movement) chooses for
    /// itself.
    pub gnb: NodeId,
    /// Its permanent identity.
    pub supi: Supi,
    /// Its home network, which is also the one it registers with.
    pub network: Plmn,
    /// The identity of its device, which it says when the network asks (TS 23.003 §6.2).
    pub device: Imeisv,
    /// The permanent key in its SIM.
    pub k: K,
    /// The operator's part of Milenage in its SIM.
    pub opc: Opc,
    /// The key in its SIM that conceals its permanent identity. Without one, the phone sends
    /// the identity in the open (TS 33.501 §6.12.2).
    pub concealment_key: Option<ConcealmentKey>,
    /// The slices that it asks for, at most 8. Without any, the network chooses.
    pub slices: Vec<Snssai>,
    /// Whether the network can tell it that a slice is full. Then it asks for the slice again later.
    /// Otherwise it is told something else (TS 24.501 §4.6.2.5).
    pub knows_full_slices: bool,
    /// How it moves. Without this, it is nowhere, and always hears its gNB.
    pub movement: Option<Movement>,
    /// Whether it drops what is more than a data session may send. A real one always does
    /// (TS 23.501 §5.7.1.8).
    pub enforces_rates: bool,
    /// What it sends and receives whenever it has a data session, if anything.
    pub traffic: Option<Traffic>,
    /// Which streams it has when. Then its traffic says the rest, and the streams there do not count.
    pub habits: Option<Habits>,
}

/// The permanent identity does not belong to the network of the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrongNetwork;

impl fmt::Display for WrongNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the SUPI does not belong to the network of the phone")
    }
}

impl core::error::Error for WrongNetwork {}

/// A simulated phone.
///
/// It serializes with its keys, so that a snapshot is complete.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Phone {
    gnb: NodeId,
    supi: Supi,
    identity: Identity,
    device: Imeisv,
    network: Plmn,
    sim: SimCard,
    /// How many registrations in a row failed, the registration attempt counter.
    attempts: u8,
    refusals: Refusals,
    /// The number of the last transaction about a data session, or 0 before the first.
    last_transaction: u8,
    slices: Slices,
    #[serde(default)]
    knows_full_slices: bool,
    #[serde(default)]
    enforces_rates: bool,
    update_every: UpdateEvery,
    /// Which data sessions it may not ask for at the moment.
    waits: Waits,
    /// The data sessions that it asks for once it is registered.
    wanted: Vec<Wanted>,
    /// The data sessions that it asks for again after some time.
    retries: Retries,
    pings: Pings,
    /// Only for a phone that has some.
    traffic: Option<Box<OwnTraffic>>,
    /// What waits for a user plane, in the order in which it came.
    unsent: Vec<Unsent>,
    /// Runs while something waits and there is no gNB.
    #[serde(default)]
    patience: Option<TimerId>,
    /// Only for a phone that misbehaves, because an honest one needs nothing of it.
    misbehaving: Option<Box<Misbehaving>>,
    /// Only for a phone that moves, so that the others need no memory for it.
    moving: Option<Box<Moving>>,
    /// Where and with which identity it waits for the network to call.
    listening: Option<(NodeId, STmsi)>,
    reach: Reach,
    attempt: Attempt,
    /// A connection that it does not use any more.
    remainder: Option<Remainder>,
    /// Only while its gNB lets it rest.
    #[serde(default)]
    resting: Option<Box<Resting>>,
    /// T3346. While it runs, the core has too much to do.
    core_is_busy: Option<TimerId>,
    state: State,
}

/// How a phone that connects again tells what belongs to its new connection.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Attempt {
    /// The gNBs whose connections it dropped, so that something from there may still be on its way.
    dropped: Vec<NodeId>,
    last: u8,
    /// The gNB has not said yet that it heard the last one.
    is_unheard: bool,
    /// Nothing has come from the gNB on the last one.
    is_unanswered: bool,
}

impl Attempt {
    /// The phone drops its connection to this gNB.
    fn drops(&mut self, gnb: NodeId) {
        if !self.dropped.contains(&gnb) {
            self.dropped.push(gnb);
        }
    }

    /// The number to connect with, if it needs one.
    fn next(&mut self, gnb: NodeId) -> Option<u8> {
        let dropped = self.dropped.iter().position(|dropped| *dropped == gnb);
        self.is_unheard = dropped.is_some();
        self.is_unanswered = true;
        self.dropped.swap_remove(dropped?);
        self.last = self.last.wrapping_add(1);
        Some(self.last)
    }

    /// Whether this belongs to a connection that the phone has dropped, or only says that the gNB has heard it.
    fn has_to_ignore(&mut self, downlink: &Downlink) -> bool {
        if let Downlink::Heard(attempt) = downlink {
            if *attempt == self.last {
                self.is_unheard = false;
                self.is_unanswered = false;
            }
            return true;
        }
        // The network calls a phone without a connection, so a page belongs to none.
        if matches!(downlink, Downlink::Page(_)) {
            return false;
        }
        if self.is_unheard || self.is_too_late(downlink) {
            return true;
        }
        self.is_unanswered = false;
        false
    }

    /// Whether this answers something that the phone sent when its gNB had already ended the connection before. A gNB
    /// never answers the first message of a connection like this.
    fn is_too_late(&self, downlink: &Downlink) -> bool {
        self.is_unanswered && *downlink == Downlink::NoConnection
    }
}

/// The states of TS 24.501 §5.1.3.2.1 that are implemented.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum State {
    Deregistered(Deregistered),
    Registering(Registration),
    Registered(Registered),
    /// 5GMM-DEREGISTERED-INITIATED.
    Leaving(Leaving),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Deregistered {
    known: Known,
    /// T3511 or T3502, after which the phone registers by itself.
    retry: Option<TimerId>,
    /// Whether it registers by itself once T3247 expires, because it doubts that the network
    /// refused it.
    register_after_refusal: bool,
    /// What has to happen before it registers by itself.
    register_on: Option<Occasion>,
    /// Whether it registers by itself in another tracking area.
    register_elsewhere: bool,
    /// Only if it vanished and is still away.
    vanished: Option<Vanished>,
}

/// What a phone waits for before it registers.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Occasion {
    /// The network has ended the connection.
    Release,
    /// Its gNB may have room for it, or there is a gNB again, and the core may have time.
    MayConnect,
    /// A slice that was full may have room for it.
    Slice,
}

/// Whether the phone can ask its gNB for a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Reach {
    /// As far as it knows.
    Open,
    /// The gNB has no room for it until this timer, T302, expires.
    Full(TimerId),
    /// It hears nothing from the gNB to which it is connected. The connection has failed when this
    /// timer, T310, expires.
    Silent(TimerId),
    /// It hears no gNB that it may use.
    None,
}

impl Deregistered {
    /// Whether the phone registers by itself, without being told to. One that misbehaved can
    /// also be [coming back](Phone::is_coming_back), or do so once it no longer
    /// [misbehaves by itself](Phone::misbehaves_in).
    const fn will_register(&self) -> bool {
        self.retry.is_some() || self.register_after_refusal || self.register_on.is_some()
    }

    /// Whether it would register at once in another tracking area (TS 24.501 §5.2.2.3.2 and
    /// §5.2.2.3.3 d).
    const fn tries_elsewhere(&self) -> bool {
        self.register_elsewhere || self.retry.is_some()
    }

    /// The phone does not register by itself any more.
    fn stop_waiting(&mut self, ctx: &mut Ctx<'_>) {
        self.register_on = None;
        self.register_after_refusal = false;
        self.register_elsewhere = false;
        if let Some(timer) = self.retry.take() {
            ctx.cancel_timer(timer);
        }
    }
}

/// What a phone has from an earlier registration.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Known {
    guti: Option<Guti>,
    security: Option<Security>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Registered {
    guti: Option<Guti>,
    session: Session,
    sessions: DataSessions,
    /// Whether there is a radio connection, and the network serves the phone on it.
    connected: bool,
    /// Only if the phone needs a connection or a user plane that it does not have.
    service: Option<Box<Service>>,
    /// Only if the network does not know yet what changed.
    update: Option<Box<Update>>,
    /// Whether T3512 is the only reason for the update.
    only_periodic: bool,
    /// Whether the phone came to another area, or the core had no time for its update or no slice for it
    /// (TS 24.501 §5.5.1.3.5), and the network has accepted no update since, also if the phone is back. Then its
    /// registration does not count (5U2 NOT UPDATED, TS 24.501 §5.1.3.2.2).
    is_outdated: bool,
    /// T3512. It runs while the phone has no connection.
    periodic: Option<TimerId>,
}

impl Phone {
    /// Creates a phone, which does nothing until it is told to.
    ///
    /// # Errors
    ///
    /// If its permanent identity belongs to another network.
    pub fn new(config: Config) -> Result<Self, WrongNetwork> {
        let Config {
            gnb,
            supi,
            network,
            device,
            k,
            opc,
            concealment_key,
            slices,
            knows_full_slices,
            movement,
            enforces_rates,
            traffic,
            habits,
        } = config;
        // Only one that replays needs to know from the start what it sent.
        let replays = habits
            .as_ref()
            .is_some_and(|habits| habits.misbehave(|how| how == Misbehavior::Replay));
        Ok(Self {
            gnb,
            supi,
            device,
            identity: Identity::new(supi, network, concealment_key).ok_or(WrongNetwork)?,
            network,
            sim: SimCard::new(k, opc),
            attempts: 0,
            refusals: Refusals::default(),
            last_transaction: 0,
            slices: Slices::new(slices),
            knows_full_slices,
            enforces_rates,
            update_every: UpdateEvery::default(),
            waits: Waits::default(),
            wanted: Vec::new(),
            retries: Retries::default(),
            pings: Pings::default(),
            traffic: traffic.map(|traffic| Box::new(OwnTraffic::new(traffic, habits))),
            unsent: Vec::new(),
            patience: None,
            misbehaving: replays.then(Default::default),
            moving: movement.map(|movement| Box::new(Moving::new(movement))),
            listening: None,
            reach: Reach::Open,
            attempt: Attempt::default(),
            remainder: None,
            resting: None,
            core_is_busy: None,
            state: State::Deregistered(Deregistered::default()),
        })
    }

    /// The permanent identity of the phone.
    #[must_use]
    pub const fn supi(&self) -> Supi {
        self.supi
    }

    /// Whether the phone takes itself for registered. The network may have given it up since.
    #[must_use]
    pub const fn is_registered(&self) -> bool {
        matches!(self.state, State::Registered(_))
    }

    /// Whether the phone can ask for data sessions right now, without a new connection or registration.
    #[must_use]
    pub fn asks_at_once(&self) -> bool {
        matches!(&self.state, State::Registered(registered) if registered.may_use_connection())
    }

    /// Whether the phone still registers or leaves, or opens or closes data sessions, or is going to do so by itself.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        let is_busy = match &self.state {
            State::Registered(registered) => {
                registered.sessions.wait_for_answer() || registered.has_errands()
            }
            State::Leaving(_) => true,
            state => self.will_register(state),
        };
        is_busy || !self.retries.is_empty()
    }

    /// The gNB that it is connected to, or that it used last.
    #[must_use]
    pub const fn gnb(&self) -> NodeId {
        self.gnb
    }

    /// The data sessions that are open, by number.
    pub fn data_sessions(&self) -> impl Iterator<Item = (PduSessionId, &DataSession)> {
        let sessions = match &self.state {
            State::Registered(registered) => Some(&registered.sessions),
            State::Deregistered(_) | State::Registering(_) | State::Leaving(_) => None,
        };
        sessions.into_iter().flat_map(DataSessions::open)
    }

    /// How many pings it still has to send, or waits for the answer to.
    #[must_use]
    pub fn waiting_pings(&self) -> usize {
        let unsent = self.unsent.iter().filter(|unsent| unsent.is_ping());
        unsent.count() + self.pings.waiting()
    }

    /// How many pings it was told to send, and could not.
    #[must_use]
    pub const fn pings_not_sent(&self) -> u64 {
        self.pings.not_sent()
    }

    /// How many of its pings were answered.
    #[must_use]
    pub const fn answered_pings(&self) -> u64 {
        self.pings.answered()
    }

    /// How many streams of traffic it has, and how many parts of them it remembers because something is
    /// missing. They take memory.
    #[must_use]
    pub fn size_of_traffic(&self) -> [usize; 2] {
        self.traffic
            .as_ref()
            .map_or_default(|traffic| traffic.size())
    }

    /// What it did with its traffic so far.
    #[must_use]
    pub fn traffic(&self) -> TrafficCounts {
        let traffic = self.traffic.as_ref();
        traffic.map_or_else(TrafficCounts::default, |traffic| traffic.counts())
    }

    /// Whether the phone, in this state, is registering or does so later by itself.
    fn will_register(&self, state: &State) -> bool {
        match state {
            State::Registering(_) => true,
            State::Deregistered(deregistered) => {
                deregistered.will_register()
                    || deregistered.register_elsewhere
                        && (self.is_elsewhere() || self.will_go_elsewhere())
                    || self.is_coming_back()
                    || self.misbehaves_in().is_some()
            }
            State::Registered(_) | State::Leaving(_) => false,
        }
    }

    /// Takes the state out, handles an input and puts the next state in.
    fn advance(
        &mut self,
        ctx: &mut Ctx<'_>,
        next: impl FnOnce(&mut Self, State, &mut Ctx<'_>) -> State,
    ) {
        let nothing = State::Deregistered(Deregistered::default());
        let state = core::mem::replace(&mut self.state, nothing);
        let was_registered = matches!(state, State::Registered(_));
        self.state = next(self, state, ctx);
        if was_registered && matches!(self.state, State::Deregistered(_) | State::Leaving(_)) {
            self.slices.left();
        }
        if let State::Registered(registered) = &mut self.state {
            registered.time_periodic_update(self.update_every, ctx);
        }
    }

    fn handle_command(&mut self, command: Command, ctx: &mut Ctx<'_>) {
        self.come_back(&command, ctx);
        match command {
            Command::Register => {
                self.forget_wanted(ctx);
                self.register_and_behave(ctx);
                self.retries.forget(ctx);
            }
            Command::Deregister => {
                self.behave(ctx);
                self.advance(ctx, |phone, state, ctx| {
                    phone.leave_network(state, false, ctx)
                });
            }
            Command::SwitchOff => {
                self.behave(ctx);
                self.stop_measuring(ctx);
                self.advance(ctx, |phone, state, ctx| {
                    phone.leave_network(state, true, ctx)
                });
            }
            Command::Vanish { keeps_keys } => self.vanish(keeps_keys, ctx),
            Command::OpenSession {
                session,
                session_type,
                dnn,
            } => {
                self.want_again(session);
                self.advance(ctx, |phone, state, ctx| {
                    // The phone does at once what it would have done later.
                    phone.retries.withdraw(session, ctx);
                    let wanted = Wanted {
                        session,
                        session_type,
                        dnn,
                        tries: 0,
                        asks_again: true,
                    };
                    let State::Registered(mut registered) = state else {
                        phone.open_later(wanted, phone.will_register(&state), ctx);
                        return state;
                    };
                    phone.open_session(&mut registered, wanted, ctx);
                    phone.stay(registered, ctx)
                });
            }
            Command::CloseSession(session) => self.advance(ctx, |phone, state, ctx| {
                if phone.retries.withdraw(session, ctx).is_some() {
                    let reason = SessionFailure::Withdrawn;
                    ctx.emit(|| Event::SessionNotOpened { session, reason });
                    return state;
                }
                let State::Registered(mut registered) = state else {
                    phone.close_unregistered(session, ctx);
                    return state;
                };
                phone.close_session(&mut registered, session, ctx);
                phone.stay(registered, ctx)
            }),
            Command::StopWanting(session) => self.stop_wanting(session, ctx),
            Command::Ping { session, to } => self.send_in(session, What::Ping(to), ctx),
            Command::ChangeTraffic { change, to } => self.change_traffic(change, to, ctx),
            Command::EndTraffic { change } => self.end_traffic(change, ctx),
            Command::Move { mobility, key } => self.move_on(mobility, key, ctx),
            Command::Misbehave { how, count, every } => {
                self.start_misbehaving(how, count, every, ctx);
            }
        }
    }

    fn register_anew(&mut self, ctx: &mut Ctx<'_>) {
        self.advance(ctx, |phone, state, ctx| {
            phone.reset_attempts(ctx);
            let known = phone.stop_everything(state, ctx);
            phone.start_measuring(ctx);
            phone.register(known, ctx)
        });
    }

    /// Ends whatever goes on, without a word to the network. Returns what the phone can use
    /// for the next registration.
    fn stop_everything(&mut self, state: State, ctx: &mut Ctx<'_>) -> Known {
        match state {
            State::Deregistered(mut deregistered) => {
                deregistered.stop_waiting(ctx);
                deregistered.known
            }
            State::Registering(registration) => {
                self.drop_connection(ctx);
                registration.end(ctx)
            }
            State::Registered(registered) => {
                if registered.has_radio() {
                    self.drop_connection(ctx);
                }
                registered.end(&mut self.retries, ctx)
            }
            State::Leaving(leaving) => {
                self.drop_connection(ctx);
                leaving.end(ctx)
            }
        }
    }

    /// Whether this says nothing about the connection that the phone has or makes.
    fn has_to_ignore(&mut self, downlink: &Downlink) -> bool {
        // The answer to a packet that overtook the phone. The gNB refuses the phone itself with a
        // release.
        let has_overtaken = *downlink == Downlink::NoConnection && self.is_arriving();
        self.attempt.has_to_ignore(downlink) || has_overtaken
    }

    fn handle_downlink(&mut self, downlink: Downlink, ctx: &mut Ctx<'_>) {
        if self.has_to_ignore(&downlink) {
            return;
        }
        // Whatever it says, its gNB knows it.
        self.stop_arriving(ctx);
        let Some(downlink) = self.hear_while_resting(downlink, ctx) else {
            return;
        };
        if let Downlink::Data {
            session, packet, ..
        } = downlink
        {
            self.receive_packet(session, &packet, ctx);
            return;
        }
        let Some(downlink) = self.obey_gnb(downlink, ctx) else {
            return;
        };
        if self.has_heard_about_room(&downlink, ctx) {
            return;
        }
        self.advance(ctx, |phone, state, ctx| match (state, downlink) {
            (State::Registering(registration), Downlink::Nas(NasPdu(octets))) => {
                phone.continue_registration(registration, &octets, ctx)
            }
            (State::Registering(registration), Downlink::Reject { .. }) => {
                phone.fail(registration, Failure::NoConnection, ctx)
            }
            (State::Registering(registration), Downlink::Release | Downlink::NoConnection) => {
                phone.fail(registration, Failure::ConnectionLost, ctx)
            }
            (State::Registered(registered), Downlink::Nas(NasPdu(octets)))
                if registered.has_radio() =>
            {
                phone.serve(registered, &octets, ctx)
            }
            (State::Registered(mut registered), Downlink::SessionReady { session })
                if registered.has_radio() =>
            {
                registered.sessions.activate(session);
                State::Registered(registered)
            }
            // §5.6.1.7 l.
            (State::Registered(mut registered), Downlink::Reject { .. })
                if registered.is_asking() || registered.is_updating() =>
            {
                let reason = SessionFailure::NotConnected;
                registered.stop_asking(reason, &mut phone.retries, ctx);
                phone.update_failed(&mut registered, Failure::NoConnection, ctx);
                let registered = phone.disconnected(registered, ctx);
                phone.stay(registered, ctx)
            }
            (State::Registered(registered), Downlink::Page(identity)) => {
                phone.called(registered, identity, ctx)
            }
            // It does not have this identity any more, or gets another one.
            // Or it does not wait for the end of its connection any more.
            (state, Downlink::Page(_))
            | (
                state @ State::Deregistered(_),
                Downlink::Release | Downlink::NoConnection | Downlink::Reject { .. },
            ) => state,
            // It knows already, and may be connecting again. If the gNB lost that new connection
            // and did not say so, the phone finds out when T3517 or T3510 expires.
            (State::Registered(registered), Downlink::NoConnection) if !registered.connected => {
                State::Registered(registered)
            }
            (State::Registered(registered), Downlink::Release | Downlink::NoConnection) => {
                let registered = phone.disconnected(registered, ctx);
                phone.stay(registered, ctx)
            }
            (State::Leaving(leaving), Downlink::Nas(NasPdu(octets))) => {
                phone.continue_leaving(leaving, &octets, ctx)
            }
            // The phone does not need the answer any more (TS 24.501 §5.5.2.2.6 a).
            (
                State::Leaving(leaving),
                Downlink::Release | Downlink::NoConnection | Downlink::Reject { .. },
            ) => deregistration::gone(leaving.end(ctx), Departure::Wanted, ctx),
            (
                state,
                Downlink::Heard(_)
                | Downlink::Nas(_)
                | Downlink::SessionReady { .. }
                | Downlink::SessionReleased { .. }
                | Downlink::Reject { .. }
                | Downlink::HandOver { .. }
                | Downlink::NewKey(_)
                | Downlink::Arrived
                | Downlink::UseSecond { .. }
                | Downlink::SecondServes(_)
                | Downlink::LeaveSecond
                | Downlink::Silence
                | Downlink::Signal
                | Downlink::Rest { .. }
                | Downlink::CallResting(_)
                | Downlink::Resumed
                | Downlink::CannotResume
                | Downlink::Data { .. },
            ) => {
                let from = phone.gnb;
                ctx.emit(|| Event::Unexpected { from });
                state
            }
        });
    }

    /// Does what a gNB says about gNBs and the keys for them. Returns the message if it is about
    /// something else.
    fn obey_gnb(&mut self, downlink: Downlink, ctx: &mut Ctx<'_>) -> Option<Downlink> {
        match downlink {
            Downlink::HandOver {
                to,
                command,
                without,
            } => self.hand_over(to, command, &without, ctx),
            Downlink::NewKey(count) => self.take_new_key(count, ctx),
            Downlink::SessionReleased { session } => self.lose_user_plane(session),
            Downlink::Arrived => self.check_area(ctx),
            Downlink::UseSecond {
                gnb,
                command,
                counter,
                sessions,
            } => self.use_second(gnb, command, counter, sessions, ctx),
            Downlink::SecondServes(sessions) => self.second_serves(sessions, ctx),
            Downlink::LeaveSecond => {
                self.forget_second(ctx);
            }
            other => return Some(other),
        }
        None
    }

    /// The phone finds out why when it wants to use the session. In any other state, it has given
    /// the session up already.
    fn lose_user_plane(&mut self, session: PduSessionId) {
        self.leaves_second(session);
        if let State::Registered(registered) = &mut self.state {
            registered.sessions.deactivate(&[session]);
        }
    }

    fn handle_timer(&mut self, timer: Timer, ctx: &mut Ctx<'_>) {
        match timer {
            Timer::PingAnswer(number) => return self.give_up_ping(number, ctx),
            Timer::SuciLifetime => return self.identity.forget_suci(ctx),
            Timer::Measurement => return self.measure_again(ctx),
            Timer::Arrival => return self.not_arrived(ctx),
            Timer::SecondArrival => return self.lose_second(ctx),
            Timer::Misbehave => return self.misbehave(ctx),
            Timer::NoRoom => return self.try_again(ctx),
            Timer::Silence => return self.link_failed(ctx),
            Timer::Patience => return self.drop_old(ctx),
            Timer::FullSlice => return self.slice_may_have_room(ctx),
            Timer::Burst(stream) => return self.burst_is_due(stream, ctx),
            Timer::Count(stream) => return self.count_on(stream, ctx),
            Timer::Turn => return self.turn_is_over(ctx),
            Timer::Begin => return self.begin_by_itself(ctx),
            Timer::GoOn(stream) => return self.go_on(stream, ctx),
            Timer::OrderAgain(stream) => return self.order_again(stream, ctx),
            Timer::Release => return self.not_released(ctx),
            Timer::OpenAgain(session) => return self.open_again(session, ctx),
            Timer::CoreIsBusy => return self.try_core_again(ctx),
            Timer::RestUpdate => return self.resume(ResumeCause::Update, ctx),
            Timer::Resume => return self.not_resumed(ctx),
            _ => {}
        }
        self.advance(ctx, |phone, state, ctx| match (state, timer) {
            (State::Deregistered(deregistered), Timer::ShortPause | Timer::LongPause) => {
                phone.register_after_pause(deregistered.known, timer, ctx)
            }
            (state, Timer::Refusal) => {
                phone.refusals.expired();
                phone.trust_doubted_areas();
                match state {
                    State::Deregistered(deregistered) if deregistered.register_after_refusal => {
                        phone.reset_attempts(ctx);
                        phone.register(deregistered.known, ctx)
                    }
                    State::Registered(mut registered) => {
                        service::doubt_is_over(&mut registered);
                        phone.stay(registered, ctx)
                    }
                    other => other,
                }
            }
            (State::Registered(registered), Timer::ReleaseForUpdate) => {
                phone.stop_waiting_for_release(registered, ctx)
            }
            (State::Registering(registration), Timer::Registration) => {
                phone.give_up(registration, Failure::NoAnswer, ctx)
            }
            (State::Registering(registration), Timer::Challenge) => {
                phone.give_up(registration, Failure::NetworkNotGenuine, ctx)
            }
            (State::Registered(registered), Timer::Challenge) => {
                phone.leave(registered, Failure::NetworkNotGenuine, ctx)
            }
            (State::Registered(registered), Timer::Service) => {
                phone.service_not_answered(registered, ctx)
            }
            (State::Registered(registered), Timer::Registration) => {
                phone.update_not_answered(registered, ctx)
            }
            (State::Registered(registered), Timer::ShortPause) => {
                phone.update_again(registered, ctx)
            }
            (State::Registered(registered), Timer::LongPause) => {
                phone.reset_attempts(ctx);
                phone.update_again(registered, ctx)
            }
            (State::Registered(registered), Timer::PeriodicUpdate) => {
                phone.is_still_there(registered, ctx)
            }
            (State::Registered(mut registered), Timer::ServicePause) => {
                service::pause_is_over(&mut registered);
                phone.stay(registered, ctx)
            }
            (State::Leaving(leaving), Timer::Deregistration) => {
                phone.ask_to_leave_again(leaving, ctx)
            }
            (State::Leaving(leaving), Timer::Challenge) => phone.stop_leaving(leaving, ctx),
            (State::Leaving(mut leaving), Timer::AnswerLifetime) => {
                leaving.forget_answer(ctx);
                State::Leaving(leaving)
            }
            (State::Registering(mut registration), Timer::AnswerLifetime) => {
                registration.forget_answer(ctx);
                State::Registering(registration)
            }
            (State::Registered(mut registered), Timer::AnswerLifetime) => {
                registered.session.forget_answer(ctx);
                State::Registered(registered)
            }
            (State::Registered(mut registered), Timer::SessionAnswer(session)) => {
                phone.repeat_session_request(&mut registered, session, true, ctx);
                phone.stay(registered, ctx)
            }
            // The phone cancels a timer when it leaves the state that it belongs to.
            (state, _) => state,
        });
    }

    /// Handles a message of the core while the phone is registered.
    fn serve(&mut self, mut registered: Registered, octets: &[u8], ctx: &mut Ctx<'_>) -> State {
        let is_asking = registered.is_asking();
        let update = registered.update_request();
        let is_served = registered.connected;
        let session = &mut registered.session;
        match self.receive(session, update.as_deref(), is_served, octets, ctx) {
            Outcome::Done => {}
            Outcome::Answered => {
                service::wait_for_answer(&mut registered, true, ctx);
                registered.wait_for_update(true, ctx);
            }
            Outcome::Refused => {
                service::wait_for_answer(&mut registered, false, ctx);
                registered.wait_for_update(false, ctx);
            }
            Outcome::NotGenuine => {
                return self.leave(registered, Failure::NetworkNotGenuine, ctx);
            }
            // TS 24.501 §5.4.1.3.5.
            Outcome::Other(nas::Message::AuthenticationReject(_)) => {
                self.refusals.believe(Failure::AuthenticationRejected);
                registered.end(&mut self.retries, ctx);
                self.identity.forget_suci(ctx);
                ctx.emit(|| Event::Deregistered(Departure::AuthenticationRejected));
                self.expect_release(ctx);
                return State::Deregistered(Deregistered::default());
            }
            Outcome::Other(nas::Message::RegistrationAccept(accept)) if update.is_some() => {
                self.update_accepted(&mut registered, &accept, ctx);
            }
            Outcome::Other(nas::Message::RegistrationReject(reject)) if update.is_some() => {
                return self.update_rejected(registered, &reject, ctx);
            }
            // The network did not get the answer to the first one.
            Outcome::Other(nas::Message::RegistrationAccept(RegistrationAccept {
                guti: Some(guti),
                ..
            })) => self.take_identity(&mut registered, Some(guti), ctx),
            Outcome::Other(nas::Message::NetworkDeregistrationRequest(request))
                if deregistration::concerns_this_access(request) =>
            {
                return self.told_to_leave(registered, request, ctx);
            }
            Outcome::Other(nas::Message::ServiceAccept(accept)) if is_asking => {
                self.service_accepted(&mut registered, &accept, ctx);
            }
            Outcome::Other(nas::Message::ServiceReject(reject)) if is_asking => {
                return self.service_rejected(registered, reject, ctx);
            }
            Outcome::Other(nas::Message::ConfigurationUpdateCommand(command)) => {
                self.slices.changed(&command, ctx);
                self.area_changed(&command);
                if command.acknowledge {
                    let complete = nas::ConfigurationUpdateComplete;
                    self.send(complete, &mut registered.session, ctx);
                }
                if command.register {
                    registered.needs_update_after_release(ctx);
                }
            }
            Outcome::Other(nas::Message::DlNasTransport(transport)) => {
                self.handle_transport(&mut registered, &transport, ctx);
            }
            Outcome::Other(message) => {
                self.handle_any_time(&message, registered.guti, session, ctx);
            }
        }
        self.stay(registered, ctx)
    }

    /// Goes on being registered, but without a connection if no message can be sent any
    /// more. If the phone needs a connection that it does not have, it asks for one.
    fn stay(&mut self, registered: Registered, ctx: &mut Ctx<'_>) -> State {
        if registered.session.is_used_up() {
            return self.leave(registered, Failure::ConnectionLost, ctx);
        }
        self.connect_if_needed(registered, ctx)
    }

    /// Drops the connection of a phone that stays registered.
    fn leave(&mut self, registered: Registered, reason: Failure, ctx: &mut Ctx<'_>) -> State {
        self.drop_connection(ctx);
        ctx.emit(|| Event::Disconnected(reason));
        let registered = self.disconnected(registered, ctx);
        self.connect_if_needed(registered, ctx)
    }

    /// The network refused what the phone asked for, and ends the connection. The phone stays
    /// registered.
    fn refused(&mut self, registered: Registered, ctx: &mut Ctx<'_>) -> State {
        self.expect_release(ctx);
        State::Registered(self.disconnected(registered, ctx))
    }

    /// Ends all that belongs to the connection. The keys stay.
    fn disconnected(&mut self, mut registered: Registered, ctx: &mut Ctx<'_>) -> Registered {
        let was_connected = core::mem::take(&mut registered.connected);
        if was_connected {
            // That aborts the service request (§5.6.1.7 l), but the phone still has something to send, which is
            // a reason for a new one (§5.6.1.1 d). Giving up if that connection ends too is our choice.
            registered.postpone_service(ctx);
        }
        registered.stop_asking(SessionFailure::ConnectionLost, &mut self.retries, ctx);
        self.update_failed(&mut registered, Failure::ConnectionLost, ctx);
        registered.sessions.disconnect();
        if was_connected {
            self.ask_again(&mut registered, ctx);
        }
        Registered {
            session: Session::new(registered.session.end(ctx)),
            ..registered
        }
    }

    /// Who the phone says it is.
    fn identity(&mut self, guti: Option<Guti>, ctx: &mut Ctx<'_>) -> MobileIdentity {
        guti.map_or_else(
            || MobileIdentity::Suci(self.identity.suci(ctx)),
            MobileIdentity::Guti,
        )
    }

    /// Starts to count failed registrations from zero. That also ends the use of the last
    /// SUCI (TS 24.501 §5.5.1.1).
    fn reset_attempts(&mut self, ctx: &mut Ctx<'_>) {
        self.attempts = 0;
        self.identity.forget_suci(ctx);
    }

    /// A registered phone without a connection, or one that rests, waits for the network to call it (TS 38.304 §7.1).
    fn listen_if_idle(&mut self, ctx: &mut Ctx<'_>) {
        if self.has_vanished() {
            // The gNB does not learn that it calls nobody.
            return;
        }
        let wanted = match &self.state {
            State::Registered(registered)
                if (!registered.has_radio() || self.rests_quietly()) && self.hears_gnb(ctx) =>
            {
                registered.guti.map(|guti| (self.gnb, guti.s_tmsi()))
            }
            _ => None,
        };
        if wanted != self.listening {
            if let Some((gnb, identity)) = self.listening
                && !ctx.is_silent(gnb)
            {
                ctx.send(gnb, Message::Uplink(Uplink::StopListening(identity)));
            }
            if let Some((gnb, identity)) = wanted {
                ctx.send(gnb, Message::Uplink(Uplink::Listen(identity)));
            }
            self.listening = wanted;
        }
        self.listen_for_call(ctx);
    }

    fn drop_connection(&mut self, ctx: &mut Ctx<'_>) {
        self.attempt.drops(self.gnb);
        // One that rests cannot say so.
        if !self.rests_quietly() {
            ctx.send(self.gnb, Message::Uplink(Uplink::Release));
        }
        self.stop_resting(ctx);
    }

    /// Handles a message that has no special meaning at the moment.
    fn handle_any_time(
        &mut self,
        message: &nas::Message,
        guti: Option<Guti>,
        session: &mut Session,
        ctx: &mut Ctx<'_>,
    ) {
        match message {
            // The phone must always be able to answer this (TS 24.501 §5.4.3.3).
            nas::Message::IdentityRequest(IdentityRequest { identity }) => {
                let identity = match identity {
                    IdentityType::Suci => Some(MobileIdentity::Suci(self.identity.suci(ctx))),
                    IdentityType::Guti => guti.map(MobileIdentity::Guti),
                    IdentityType::Imei => Some(MobileIdentity::Imei(self.device.imei())),
                    IdentityType::Imeisv => Some(MobileIdentity::Imeisv(self.device)),
                    _ => None,
                };
                self.send(IdentityResponse { identity }, session, ctx);
            }
            nas::Message::GmmStatus(status) => ctx.emit(|| Event::ReportedByCore(status.cause)),
            _ => {
                // TS 24.501 §7.4.
                let cause = nas::GmmCause::MessageTypeNotCompatible;
                self.send(nas::GmmStatus { cause }, session, ctx);
                let from = self.gnb;
                ctx.emit(|| Event::Unexpected { from });
            }
        }
    }

    fn send_nas(&mut self, octets: Vec<u8>, ctx: &mut Ctx<'_>) {
        self.send_signaling(Uplink::Nas(NasPdu(octets)), ctx);
    }

    /// Sends the first message of a connection, or a later one.
    fn send_signaling(&mut self, mut uplink: Uplink, ctx: &mut Ctx<'_>) {
        if let Uplink::Connect { attempt, .. } = &mut uplink {
            self.stop_arriving(ctx);
            self.forget_second(ctx);
            self.choose_gnb(ctx);
            self.replace_remainder(ctx);
            self.tries_here();
            *attempt = self.attempt.next(self.gnb);
        }
        let Some(uplink) = self.hold_while_resting(uplink, ctx) else {
            return;
        };
        if let Some(misbehaving) = &mut self.misbehaving {
            misbehaving.remember(&uplink);
        }
        ctx.send(self.gnb, Message::Uplink(uplink));
    }
}

impl Node for Phone {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_>) {
        match input {
            Input::Start => {}
            Input::Timer(timer) => self.handle_timer(timer, ctx),
            Input::Message { from, message } => match message {
                Message::Command(command) => self.handle_command(command, ctx),
                Message::Downlink(Downlink::Silence) => self.hears_nothing_from(from, ctx),
                Message::Downlink(Downlink::Signal) => self.hears_again(from, ctx),
                Message::Downlink(downlink) if self.has_vanished() => {
                    Self::miss(from, &downlink, ctx);
                }
                Message::NotSent(_) if self.has_vanished() => {}
                // Its gNB is too weak, but does not know that the phone gave up.
                Message::Downlink(downlink) if from == self.gnb && self.reach == Reach::None => {
                    Self::miss(from, &downlink, ctx);
                }
                // Also from a gNB that the phone used before.
                Message::Downlink(downlink) if self.ends_remainder(from, &downlink) => {
                    self.released(ctx);
                }
                Message::Downlink(downlink) if from == self.gnb => {
                    self.handle_downlink(downlink, ctx);
                }
                // The gNB that let it rest calls it in its own cell too, where it is not any more.
                Message::Downlink(Downlink::CallResting(_)) => {}
                Message::Downlink(downlink) if self.is_second_gnb(from) => {
                    self.hear_second(downlink, ctx);
                }
                Message::NotSent(uplink) => self.send_there(from, uplink, ctx),
                Message::Downlink(Downlink::Data {
                    session, packet, ..
                }) if self.is_late_data(from, ctx.now()) => {
                    self.receive_packet(session, &packet, ctx);
                }
                Message::Downlink(_) | Message::Uplink(_) => {
                    ctx.emit(|| Event::Unexpected { from });
                }
            },
        }
        self.forget_second_if_idle(ctx);
        self.open_wanted(ctx);
        self.plan_retries(ctx);
        self.send_waiting(ctx);
        self.follow_sessions(ctx);
        self.listen_if_idle(ctx);
    }
}
