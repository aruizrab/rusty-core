//! What goes into and comes out of the state machine.

use alloc::vec::Vec;
use core::fmt;

use rusty_core_codec::ngap::{self, Cause, DecodeError, EncodeError, GlobalGnbId};
use rusty_core_node::HideKeys;
use serde::{Deserialize, Serialize};

/// What the AMF and its peers send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// The octets of one NGAP message, to or from a gNB.
    N2(Vec<u8>),
}

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        match self {
            Self::N2(octets) => Self::N2(ngap::without_keys(octets)),
        }
    }
}

/// Shows only the length, because an NGAP message can hold the key of a phone.
impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::N2(octets) => write!(f, "N2({} octets)", octets.len()),
        }
    }
}

/// The AMF sets no timers yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {}

/// What the AMF reports about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// A gNB completed NG Setup.
    GnbAccepted(GlobalGnbId),
    /// A gNB was refused.
    GnbRefused {
        /// The gNB.
        gnb: GlobalGnbId,
        /// Why.
        cause: Cause,
    },
    /// A message could not be accepted as NGAP. It was answered if the
    /// specification asks for that.
    Unreadable(DecodeError),
    /// A message was dropped, because the AMF does not handle its kind.
    Ignored,
    /// The AMF made a message that cannot be encoded, and did not send it.
    NotSent(EncodeError),
}
