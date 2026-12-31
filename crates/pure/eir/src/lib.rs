//! 5G equipment identity register (5G-EIR).
//!
//! [`Eir`] is the state machine. It holds a list of devices that may not use the network, such as
//! stolen ones, and tells the AMF whether a device is on it (TS 23.502 §4.7 and §5.2.4.2.2,
//! TS 29.511 §5.2). It goes by the IMEI, so that an update of the software of a device changes
//! nothing.
//!
//! # What it leaves out
//!
//! - It has no list of devices that are only watched, and knows none as unknown: every device
//!   that is not prohibited is permitted.
//! - The list does not change while it runs.

#![no_std]

extern crate alloc;

use alloc::collections::BTreeSet;
use core::fmt;

use rusty_core_codec::sbi::{
    OwnOverload,
    neir::{self, EquipmentStatus},
};
use rusty_core_node::{Ctx, HideKeys, Input, Node};
use rusty_core_types::{Imei, Supi};
use serde::{Deserialize, Serialize};

/// What an operator decides about a register.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The devices that may not use the network.
    pub prohibited: BTreeSet<Imei>,
}

/// What the register and its peers send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To or from an AMF.
    Neir(neir::Message),
}

impl HideKeys for Message {
    /// None of them carries a key.
    fn without_keys(&self) -> Self {
        match self {
            Self::Neir(message) => Self::Neir(message.without_keys()),
        }
    }
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Neir(message) => message.fmt(f),
        }
    }
}

/// The register sets no timers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {}

/// What the register reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// It said whether a subscriber may use a device.
    Checked {
        /// The subscriber.
        supi: Supi,
        /// What it said.
        status: EquipmentStatus,
    },
    /// It dropped a message that a register does not expect.
    Ignored,
}

/// The state of a register.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eir {
    config: Config,
    /// What it tells others while it gets more messages than it can handle.
    overload: OwnOverload,
}

impl Eir {
    /// Creates a register.
    #[must_use]
    pub const fn new(config: Config) -> Self {
        Self {
            config,
            overload: OwnOverload::new(None),
        }
    }

    /// What it adds to its answers while it gets more messages than it can handle (TS 29.500 §6.4.3). Whoever runs it
    /// says whether it does, because it cannot know that by itself. Usually it says nothing.
    #[must_use]
    pub const fn overload(&mut self) -> &mut OwnOverload {
        &mut self.overload
    }

    /// Whether a device may use the network.
    #[must_use]
    pub fn status(&self, device: Imei) -> EquipmentStatus {
        if self.config.prohibited.contains(&device) {
            EquipmentStatus::Prohibited
        } else {
            EquipmentStatus::Permitted
        }
    }
}

impl Node for Eir {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => {}
            Input::Message {
                from,
                message: Message::Neir(neir::Message::CheckEquipmentIdentity(request)),
            } => {
                let supi = request.operation.supi;
                let status = self.status(request.operation.pei.imei());
                ctx.emit(|| Event::Checked { supi, status });
                let response = request.respond(Ok(status));
                let answer = neir::Message::CheckEquipmentIdentityResponse(response);
                let answer = answer.telling(self.overload.tell(ctx.now()));
                ctx.send(from, Message::Neir(answer));
            }
            Input::Message {
                message: Message::Neir(neir::Message::CheckEquipmentIdentityResponse(_)),
                ..
            } => ctx.emit(|| Event::Ignored),
            Input::Timer(timer) => match timer {},
        }
    }
}
