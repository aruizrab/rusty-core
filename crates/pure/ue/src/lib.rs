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
//! # When something goes wrong
//!
//! After most failures, the phone tries again by itself: up to five times with ten
//! seconds in between, and then again after twelve minutes (TS 24.501 §5.5.1.2.7). It
//! keeps its keys and its temporary identity until the fifth failure. It stops if the
//! network told it to, or did not prove that it is genuine.
//!
//! If the network did not get an answer, the phone answers the same message again. It
//! takes new keys at any time.
//!
//! # What it leaves out
//!
//! - It does not move, leave or send periodic updates.
//! - It has one cell. Where a real phone would look for another one, it stops until it
//!   is told to register. A real one also returns to a cell that it did not trust after
//!   some minutes.
//! - After a reject, it waits for the network to end the connection without a time limit
//!   (T3540).
//! - What arrives over the radio does not say to which connection it belongs. If a phone
//!   connects again, it takes a late message for the old connection as one for the new.
//! - It sends its permanent identity without concealment.
//! - It believes a Registration Reject without protection that has cause 81 or 82,
//!   against TS 24.501 §4.4.4.2, because the codec reads both as an unspecified
//!   error.
//! - It does not send its 5GMM capability, nor ask for slices.
//! - It does not send its IMEISV, although a Security Mode Command can ask for it
//!   (TS 24.501 §5.4.2.3).

#![no_std]

extern crate alloc;

mod authentication;
mod interface;
mod registration;
mod session;
mod sim_card;

pub use interface::{Command, Downlink, Event, Failure, Message, Timer, Uplink};

use alloc::vec::Vec;
use core::fmt;

use rusty_core_codec::{
    nas::{
        self, IdentityRequest, IdentityResponse, IdentityType, MobileIdentity, RegistrationAccept,
    },
    ngap::NasPdu,
};
use rusty_core_crypto::key::{K, Opc};
use rusty_core_node::{Input, Node, NodeId, TimerId};
use rusty_core_types::{Guti, Plmn, RoutingIndicator, SchemeOutput, Suci, Supi};
use serde::{Deserialize, Serialize};

use registration::Registration;
use session::{Outcome, Security, Session};
use sim_card::SimCard;

type Ctx<'a> = rusty_core_node::Ctx<'a, Phone>;

/// What a phone is and where it belongs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// The gNB that it connects to.
    pub gnb: NodeId,
    /// Its permanent identity.
    pub supi: Supi,
    /// Its home network, which is also the one it registers with.
    pub network: Plmn,
    /// The permanent key in its SIM.
    pub k: K,
    /// The operator's part of Milenage in its SIM.
    pub opc: Opc,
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
    /// What it sends instead of the permanent identity.
    suci: Suci,
    network: Plmn,
    sim: SimCard,
    /// How many registrations in a row failed, the registration attempt counter.
    attempts: u8,
    state: State,
}

/// The states of TS 24.501 §5.1.3.2.1 that are implemented.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum State {
    Deregistered(Deregistered),
    Registering(Registration),
    Registered(Registered),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Deregistered {
    known: Known,
    /// T3511 or T3502, after which the phone registers by itself.
    retry: Option<TimerId>,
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
    /// Whether there is a radio connection.
    connected: bool,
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
            k,
            opc,
        } = config;
        Ok(Self {
            gnb,
            supi,
            suci: without_concealment(supi, network).ok_or(WrongNetwork)?,
            network,
            sim: SimCard::new(k, opc),
            attempts: 0,
            state: State::Deregistered(Deregistered::default()),
        })
    }

    /// Whether the phone is registered with the network.
    #[must_use]
    pub const fn is_registered(&self) -> bool {
        matches!(self.state, State::Registered(_))
    }

    /// Takes the state out, handles an input and puts the next state in.
    fn advance(&mut self, next: impl FnOnce(&mut Self, State) -> State) {
        let nothing = State::Deregistered(Deregistered::default());
        let state = core::mem::replace(&mut self.state, nothing);
        self.state = next(self, state);
    }

    fn handle_command(&mut self, command: Command, ctx: &mut Ctx<'_>) {
        match command {
            Command::Register => self.advance(|phone, state| {
                phone.attempts = 0;
                let known = match state {
                    State::Deregistered(Deregistered { known, retry }) => {
                        if let Some(timer) = retry {
                            ctx.cancel_timer(timer);
                        }
                        known
                    }
                    State::Registering(registration) => {
                        phone.drop_connection(ctx);
                        registration.end(ctx)
                    }
                    State::Registered(registered) => {
                        if registered.connected {
                            phone.drop_connection(ctx);
                        }
                        Known {
                            guti: registered.guti,
                            security: registered.session.end(ctx),
                        }
                    }
                };
                State::Registering(phone.register(known, ctx))
            }),
        }
    }

    fn handle_downlink(&mut self, downlink: Downlink, ctx: &mut Ctx<'_>) {
        self.advance(|phone, state| match (state, downlink) {
            (State::Registering(registration), Downlink::Nas(NasPdu(octets))) => {
                phone.continue_registration(registration, &octets, ctx)
            }
            (State::Registering(registration), Downlink::Reject) => {
                phone.fail(registration, Failure::NoConnection, ctx)
            }
            (State::Registering(registration), Downlink::Release) => {
                phone.fail(registration, Failure::ConnectionLost, ctx)
            }
            (State::Registered(registered), Downlink::Nas(NasPdu(octets)))
                if registered.connected =>
            {
                phone.serve(registered, &octets, ctx)
            }
            (State::Registered(registered), Downlink::Release) => {
                State::Registered(registered.disconnected(ctx))
            }
            // The network ends the connection after it rejected the phone.
            (state @ State::Deregistered(_), Downlink::Release) => state,
            (state, Downlink::Nas(_) | Downlink::Reject) => {
                let from = phone.gnb;
                ctx.emit(|| Event::Unexpected { from });
                state
            }
        });
    }

    fn handle_timer(&mut self, timer: Timer, ctx: &mut Ctx<'_>) {
        self.advance(|phone, state| match (state, timer) {
            (State::Deregistered(Deregistered { known, .. }), Timer::ShortPause) => {
                State::Registering(phone.register(known, ctx))
            }
            (State::Deregistered(Deregistered { known, .. }), Timer::LongPause) => {
                phone.attempts = 0;
                State::Registering(phone.register(known, ctx))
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
            (State::Registering(mut registration), Timer::AnswerLifetime) => {
                registration.forget_answer(ctx);
                State::Registering(registration)
            }
            (State::Registered(mut registered), Timer::AnswerLifetime) => {
                registered.session.forget_answer(ctx);
                State::Registered(registered)
            }
            // The phone cancels a timer when it leaves the state that it belongs to.
            (state, _) => state,
        });
    }

    /// Handles a message of the core while the phone is registered.
    fn serve(&mut self, mut registered: Registered, octets: &[u8], ctx: &mut Ctx<'_>) -> State {
        let session = &mut registered.session;
        match self.receive(session, None, octets, ctx) {
            Outcome::Done | Outcome::Answered | Outcome::Refused => {}
            Outcome::NotGenuine => {
                return self.leave(registered, Failure::NetworkNotGenuine, ctx);
            }
            // TS 24.501 §5.4.1.3.5.
            Outcome::Other(nas::Message::AuthenticationReject(_)) => {
                registered.session.end(ctx);
                ctx.emit(|| Event::Deregistered(Failure::AuthenticationRejected));
                return State::Deregistered(Deregistered::default());
            }
            // The network did not get the answer to the first one.
            Outcome::Other(nas::Message::RegistrationAccept(RegistrationAccept {
                guti: Some(guti),
                ..
            })) => {
                self.send(nas::RegistrationComplete, session, ctx);
                if registered.guti.replace(guti) != Some(guti) {
                    ctx.emit(|| Event::Registered { guti: Some(guti) });
                }
            }
            Outcome::Other(message) => {
                self.handle_any_time(&message, registered.guti, session, ctx);
            }
        }
        if registered.session.is_used_up() {
            return self.leave(registered, Failure::ConnectionLost, ctx);
        }
        State::Registered(registered)
    }

    /// Drops the connection of a phone that stays registered.
    fn leave(&self, registered: Registered, reason: Failure, ctx: &mut Ctx<'_>) -> State {
        self.drop_connection(ctx);
        ctx.emit(|| Event::Disconnected(reason));
        State::Registered(registered.disconnected(ctx))
    }

    fn drop_connection(&self, ctx: &mut Ctx<'_>) {
        ctx.send(self.gnb, Message::Uplink(Uplink::Release));
    }

    /// Handles a message that has no special meaning at the moment.
    fn handle_any_time(
        &self,
        message: &nas::Message,
        guti: Option<Guti>,
        session: &mut Session,
        ctx: &mut Ctx<'_>,
    ) {
        match message {
            // The phone must always be able to answer this (TS 24.501 §5.4.3.3).
            nas::Message::IdentityRequest(IdentityRequest { identity }) => {
                let identity = match identity {
                    IdentityType::Suci => Some(MobileIdentity::Suci(self.suci.clone())),
                    IdentityType::Guti => guti.map(MobileIdentity::Guti),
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

    fn send_nas(&self, octets: Vec<u8>, ctx: &mut Ctx<'_>) {
        ctx.send(self.gnb, Message::Uplink(Uplink::Nas(NasPdu(octets))));
    }
}

impl Registered {
    /// Ends all that belongs to the connection. The keys stay.
    fn disconnected(self, ctx: &mut Ctx<'_>) -> Self {
        Self {
            guti: self.guti,
            session: Session::new(self.session.end(ctx)),
            connected: false,
        }
    }
}

/// The identity under the null scheme, or `None` if it is of another network.
///
/// The routing indicator is 0, which means that none is configured
/// (TS 23.003 §2.2B).
fn without_concealment(supi: Supi, network: Plmn) -> Option<Suci> {
    let Supi::Imsi(imsi) = supi else { return None };
    let subscriber = SchemeOutput::Null(imsi.msin(network)?);
    let routing_indicator = RoutingIndicator::from_digits([0]).ok()?;
    Suci::new(network, routing_indicator, subscriber).ok()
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
                Message::Downlink(downlink) if from == self.gnb => {
                    self.handle_downlink(downlink, ctx);
                }
                Message::Downlink(_) | Message::Uplink(_) => {
                    ctx.emit(|| Event::Unexpected { from });
                }
            },
        }
    }
}
