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
//! # What it leaves out
//!
//! - It registers again only when it is told to, and only without a connection. It then
//!   starts from the beginning, as if it had been switched off and on.
//! - It forgets its keys and its temporary identity when a registration fails, whatever
//!   the reason. A real phone keeps them after some failures.
//! - It tries once. A real phone tries again after most failures. It also repeats
//!   its answer if a challenge arrives twice (T3516), which this one refuses as old.
//! - Once registered, it answers an Identity Request and nothing else. It does not
//!   authenticate again, move, leave or send periodic updates.
//! - It sends its permanent identity without concealment.
//! - It does not tell the gNB when it gives up, so the gNB keeps the connection.
//! - It believes a Registration Reject without protection that has cause 81 or 82,
//!   against TS 24.501 §4.4.4.2, because the codec reads both as an unspecified
//!   error.
//! - It does not send its 5GMM capability, nor ask for slices.

#![no_std]

extern crate alloc;

mod authentication;
mod interface;
mod registration;
mod sim_card;

pub use interface::{Command, Downlink, Event, Failure, Message, Timer, Uplink};

use core::fmt;

use rusty_core_codec::{
    nas::{self, IdentityRequest, IdentityResponse, IdentityType, MobileIdentity, SecurityContext},
    ngap::NasPdu,
};
use rusty_core_crypto::key::{K, Opc};
use rusty_core_node::{Input, Node, NodeId};
use rusty_core_types::{Guti, Plmn, RoutingIndicator, SchemeOutput, Suci, Supi};
use serde::{Deserialize, Serialize};

use registration::{Registration, Security};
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
    state: State,
}

/// The states of TS 24.501 §5.1.3.2.1 that are implemented.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum State {
    Deregistered,
    Registering(Registration),
    Registered(Registered),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Registered {
    guti: Option<Guti>,
    security: Security,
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
            state: State::Deregistered,
        })
    }

    /// Whether the phone is registered with the network.
    #[must_use]
    pub const fn is_registered(&self) -> bool {
        matches!(self.state, State::Registered(_))
    }

    /// Takes the state out, handles an input and puts the next state in.
    fn advance(&mut self, next: impl FnOnce(&mut Self, State) -> State) {
        let state = core::mem::replace(&mut self.state, State::Deregistered);
        self.state = next(self, state);
    }

    fn handle_command(&mut self, from: NodeId, command: Command, ctx: &mut Ctx<'_>) {
        match command {
            Command::Register => self.advance(|phone, state| match state {
                State::Deregistered => State::Registering(phone.register(None, ctx)),
                State::Registered(registered) if !registered.connected => {
                    State::Registering(phone.register(Some(registered), ctx))
                }
                busy => {
                    ctx.emit(|| Event::Unexpected { from });
                    busy
                }
            }),
        }
    }

    fn handle_downlink(&mut self, downlink: Downlink, ctx: &mut Ctx<'_>) {
        self.advance(|phone, state| match (state, downlink) {
            (State::Registering(registration), Downlink::Nas(NasPdu(octets))) => {
                phone.continue_registration(registration, &octets, ctx)
            }
            (State::Registering(registration), Downlink::Reject) => {
                registration.fail(Failure::NoConnection, ctx)
            }
            (State::Registering(registration), Downlink::Release) => {
                registration.fail(Failure::ConnectionLost, ctx)
            }
            (State::Registered(mut registered), Downlink::Nas(NasPdu(octets)))
                if registered.connected =>
            {
                phone.serve(&mut registered, &octets, ctx);
                State::Registered(registered)
            }
            (State::Registered(registered), Downlink::Release) => State::Registered(Registered {
                connected: false,
                ..registered
            }),
            // The network ends the connection after it rejected the phone.
            (State::Deregistered, Downlink::Release) => State::Deregistered,
            (state, Downlink::Nas(_) | Downlink::Reject) => {
                let from = phone.gnb;
                ctx.emit(|| Event::Unexpected { from });
                state
            }
        });
    }

    /// Handles a message of the core while the phone is registered.
    fn serve(&self, registered: &mut Registered, octets: &[u8], ctx: &mut Ctx<'_>) {
        let Registered { guti, security, .. } = registered;
        let security = &mut security.context;
        match security.open(octets) {
            Ok(message) => self.handle_any_time(&message, *guti, Some(security), ctx),
            Err(error) => self.refuse_unreadable(error, security, ctx),
        }
    }

    /// Handles a message that has no special meaning at the moment.
    fn handle_any_time(
        &self,
        message: &nas::Message,
        guti: Option<Guti>,
        security: Option<&mut SecurityContext>,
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
                self.send(IdentityResponse { identity }, security, ctx);
            }
            nas::Message::GmmStatus(status) => ctx.emit(|| Event::ReportedByCore(status.cause)),
            _ => {
                // TS 24.501 §7.4.
                let cause = nas::GmmCause::MessageTypeNotCompatible;
                self.send(nas::GmmStatus { cause }, security, ctx);
                let from = self.gnb;
                ctx.emit(|| Event::Unexpected { from });
            }
        }
    }

    /// Drops a message that a protected connection does not accept.
    fn refuse_unreadable(
        &self,
        error: nas::OpenError,
        security: &mut SecurityContext,
        ctx: &mut Ctx<'_>,
    ) {
        if let Some(answer) = error.answer() {
            self.send(answer, Some(security), ctx);
        }
        ctx.emit(|| match error {
            nas::OpenError::Decode(error) => Event::Undecodable(error),
            _ => Event::Untrusted,
        });
    }

    /// Sends a message to the core, protected if there are keys for that.
    fn send(
        &self,
        message: impl Into<nas::Message>,
        security: Option<&mut SecurityContext>,
        ctx: &mut Ctx<'_>,
    ) {
        let message = message.into();
        let octets = match security {
            Some(security) => security.protect(&message),
            None => message.encode().map_err(nas::ProtectError::Encode),
        };
        match octets {
            Ok(octets) => ctx.send(self.gnb, Message::Uplink(Uplink::Nas(NasPdu(octets)))),
            Err(error) => ctx.emit(|| Event::NotSent(error)),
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
            Input::Timer(timer) => self.advance(|_, state| match state {
                State::Registering(registration) => registration.expired(timer, ctx),
                // Its timers are cancelled when a registration ends.
                other => other,
            }),
            Input::Message { from, message } => match message {
                Message::Command(command) => self.handle_command(from, command, ctx),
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
