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
//! # What it leaves out
//!
//! - It sets no timers. A phone or function that does not answer leaves the
//!   registration unfinished.
//! - A phone that is already registered can only register from the start again, which
//!   ends its older connection. A sequence number that does not fit is not repaired.
//! - There is no PCF, so the steps with it are skipped (TS 23.502 §4.2.2.2.2, steps
//!   15, 16 and 21b).
//! - It does not subscribe to changes in the UDM (step 14c).
//! - It keeps the temporary identity and the keys of a phone that left until the phone is
//!   authenticated again or rejected, however long that takes. The UDM is not told that a
//!   phone left, and goes on naming this AMF, also for one that is rejected after step
//!   14a.
//! - A phone that did not get its new temporary identity is not known by its old one.
//!   It is authenticated again.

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
mod slices;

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
                Message::Nausf(message) if from == self.config.ausf => {
                    self.receive_nausf(message, ctx);
                }
                Message::Nudm(message) if from == self.config.udm => {
                    self.receive_nudm(message, ctx);
                }
                Message::Nausf(_) | Message::Nudm(_) => ctx.emit(|| Event::Ignored),
            },
            Input::Timer(timer) => match timer {},
        }
    }
}
