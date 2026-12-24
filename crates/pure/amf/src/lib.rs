//! Access and mobility management function (AMF).
//!
//! [`Amf`] is the state machine. It speaks NGAP with the gNBs over N2
//! (TS 38.413) and knows each by the [`NodeId`] that its messages come from. Inside
//! NGAP it speaks NAS with the phones (TS 24.501), and registers them:
//!
//! ```text
//! phone                      AMF                       AUSF, UDM
//!  │── Registration Request ──>│                            │
//!  │<─ Identity Request ───────│ only if the phone sent a   │
//!  │── Identity Response ─────>│ temporary identity         │
//!  │                           │── Authenticate ───────────>│
//!  │<─ Authentication Request ─│<── challenge ──────────────│
//!  │── Authentication Response>│── Confirm ────────────────>│
//!  │<─ Security Mode Command ──│<── K_SEAF, SUPI ───────────│
//!  │── Security Mode Complete >│── RegisterAmf ────────────>│
//!  │                           │── GetAccessData ──────────>│
//!  │<─ Registration Accept ────│<── subscribed slices ──────│
//!  │── Registration Complete ─>│                            │
//! ```
//!
//! A phone that was registered before can protect its request with the keys from then.
//! If that is in order, the AMF goes on with `RegisterAmf` at once (TS 24.501 §4.4.2.5).
//!
//! For a phone that is registered, it passes on what an SMF has for the phone and its gNB
//! (TS 23.502 §4.3.2.2.1, steps 11 and 12):
//!
//! ```text
//! phone            gNB                    AMF                      SMF
//!  │                │                      │<─ N1N2MessageTransfer ─│
//!  │                │<─ session request ───│── what became of it ──>│
//!  │<─ NAS message ─│                      │                        │
//! ```
//!
//! # When something goes wrong
//!
//! The AMF sends a message again if the phone does not answer, and gives up after a
//! while. Until a phone confirms its new temporary identity, it is also known by the old
//! one (TS 24.501 §5.5.1.2.8).
//!
//! If a phone says that the sequence number of its challenge does not fit, the UDM
//! corrects the number and the phone gets a new challenge (TS 33.501 §6.1.3.3.2).
//!
//! Each phone has one connection at most. A request on a new connection ends the older
//! one as soon as the phone has proved who it is. A request on the same connection
//! replaces the one in progress, unless both say the same.
//!
//! When the counters of the messages of a phone get close to their end, the AMF
//! authenticates it again, which gives new keys (TS 24.501 §4.4.3.5).
//!
//! While a registered phone switches to new keys, it cannot read messages with the old ones.
//! What an SMF has for it waits until that is over.
//!
//! # What it leaves out
//!
//! - There is no paging. A phone without a connection counts as not reachable.
//! - It does not know which SMF serves which session, so it passes nothing on to an SMF, and
//!   does not refuse a message from the wrong one (issue #31).
//! - A registered phone can only register from the start again. There are no periodic
//!   registrations, so the AMF does not notice that a phone is gone unless the gNB says
//!   so.
//! - When a connected phone gets new keys, the gNB does not get a new one for the radio
//!   (TS 33.501 §6.9.4.4, issue #141).
//! - There is no PCF, so the steps with it are skipped (TS 23.502 §4.2.2.2.2, steps
//!   15, 16 and 21b).
//! - It does not subscribe to changes in the UDM (step 14c).
//! - It keeps the temporary identity and the keys of a phone that left, also if the AMF
//!   ended the connection itself. They go when the phone is authenticated again or
//!   rejected, or when its message counters are used up, however long that takes. That is
//!   one entry at most for each subscriber.
//! - The UDM is not told that a phone left, and goes on naming this AMF, also for one that
//!   is rejected after step 14a.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod authentication;
mod interface;
mod n2;
mod nas_transport;
mod ng_setup;
mod phones;
mod refusal;
mod registration;
mod sessions;
mod slices;
mod waiting;

use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};

use rusty_core_codec::ngap::{self, EncodeError, NodeName};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_node::{Ctx, Input, Node, NodeId};
use rusty_core_types::{GnbId, Guami, Plmn, Snssai, Supi, Tac};
use serde::{Deserialize, Serialize};

pub use interface::{Event, Failure, Message, Timer};
use phones::Phones;
pub use phones::Registration;

/// What an operator decides about an AMF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Its name, for people.
    pub name: NodeName,
    /// Its identity. The network in it is the one that the AMF serves.
    pub guami: Guami,
    /// The slices of that network, 1 to 1024.
    pub slices: Vec<Snssai>,
    /// How NAS messages are encrypted. A phone that does not support this is refused.
    pub ciphering: NasAlgorithm,
    /// The AUSF to ask.
    pub ausf: NodeId,
    /// The UDM to ask.
    pub udm: NodeId,
}

/// A gNB that completed NG Setup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gnb {
    /// The network in the identity of the gNB.
    pub plmn: Plmn,
    /// The gNB within that network.
    pub id: GnbId,
    /// Its tracking areas in the network of the AMF, with the slices that it supports
    /// there.
    pub tracking_areas: BTreeMap<Tac, BTreeSet<Snssai>>,
}

/// The state of an AMF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amf {
    config: Config,
    gnbs: BTreeMap<NodeId, Gnb>,
    phones: Phones,
}

impl Amf {
    /// Creates an AMF that knows no gNB and no phone yet.
    ///
    /// # Errors
    ///
    /// If no gNB could be told about the configuration, because it has no slices
    /// or too many.
    pub fn new(config: Config) -> Result<Self, EncodeError> {
        ngap::Message::from(ng_setup::response(&config, None)).encode()?;
        Ok(Self {
            config,
            gnbs: BTreeMap::new(),
            phones: Phones::default(),
        })
    }

    /// The gNB at `node`, if it completed NG Setup.
    #[must_use]
    pub fn gnb(&self, node: NodeId) -> Option<&Gnb> {
        self.gnbs.get(&node)
    }

    /// What a phone got, if it completed its registration and is connected.
    #[must_use]
    pub fn registration(&self, supi: Supi) -> Option<&Registration> {
        self.phones.registration(supi)
    }

    /// How many phones are connected, whether they are registered or not.
    #[must_use]
    pub fn connected_phones(&self) -> usize {
        self.phones.connected()
    }
}

impl Node for Amf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            // The gNB speaks first (TS 38.413 §8.7.1.1).
            Input::Start => {}
            Input::Message { from, message } => match message {
                Message::N2(octets) => self.receive_ngap(from, &octets, ctx),
                Message::Namf(message) => self.receive_namf(from, message, ctx),
                Message::Nsmf(message) => self.receive_nsmf(from, message, ctx),
                Message::Nausf(message) if from == self.config.ausf => {
                    self.receive_nausf(message, ctx);
                }
                Message::Nudm(message) if from == self.config.udm => {
                    self.receive_nudm(message, ctx);
                }
                Message::Nausf(_) | Message::Nudm(_) => ctx.emit(|| Event::Ignored),
            },
            Input::Timer(timer) => self.expired(timer, ctx),
        }
    }
}
