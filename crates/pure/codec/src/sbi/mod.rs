//! What core functions ask each other, after the operations of their service
//! based interfaces.
//!
//! - [`namf`]: what the SMF asks the AMF (TS 29.518).
//! - [`nausf`]: what the AMF asks the AUSF (TS 29.509).
//! - [`neir`]: what the AMF asks the equipment identity register (TS 29.511).
//! - [`nnsacf`]: what the AMF and the SMF ask the NSACF about slices with limits (TS 29.536).
//! - [`nnssf`]: what the AMF asks the NSSF, and what the NSSF tells the AMF about the slices of
//!   an area (TS 29.531).
//! - [`npcf`]: what the SMF asks the PCF, and what the PCF tells the SMF when the policy for a
//!   session changes (TS 29.512).
//! - [`nsmf`]: what the AMF asks the SMF, and what the SMF tells the AMF about a session
//!   (TS 29.502).
//! - [`nudm`]: what the AUSF, the AMF and the SMF ask the UDM (TS 29.503).
//!
//! Inside one process these types are the messages themselves, so there are no
//! octets here yet. They leave out what the specifications make optional and
//! nothing here uses, and the instance identifier of the sender, which the
//! runtime delivers with every message.
//!
//! Some messages carry keys. `Debug` hides them, but Serde writes them, because a
//! snapshot has to contain the messages that are under way. [`HideKeys`] gives
//! a copy that can be stored for other purposes.
//!
//! [`HideKeys`]: rusty_core_node::HideKeys

/// Lets a [`Message`](nudm::Message) carry [`OverloadControl`] if it is an answer.
macro_rules! tells_overload {
    (answers: $($answer:ident)*; others: $($other:ident)*;) => {
        impl Message {
            /// What the function that sent this says about how much it has to do.
            #[must_use]
            pub const fn overload(&self) -> Option<$crate::sbi::OverloadControl> {
                match self {
                    $(Self::$answer(response) => response.overload,)*
                    $(Self::$other(_) => None,)*
                }
            }

            /// Lets an answer say how much its sender has to do. Requests say nothing about it here.
            #[must_use]
            pub const fn telling(
                mut self,
                overload: Option<$crate::sbi::OverloadControl>,
            ) -> Self {
                match &mut self {
                    $(Self::$answer(response) => response.overload = overload,)*
                    $(Self::$other(_) => {})*
                }
                self
            }
        }
    };
}

mod answered;
pub mod namf;
pub mod nausf;
pub mod neir;
pub mod nnsacf;
pub mod nnssf;
pub mod npcf;
pub mod nsmf;
pub mod nudm;
mod overload;
mod recovery;
mod slices;

use core::fmt;

pub use answered::{AnsweredRequests, Arrival};
pub use overload::{OverloadControl, OwnOverload, PeerOverload, REDUCTIONS, TELL_OTHERS, VALIDITY};
pub use recovery::{Life, Peers, RecoveryTime};
use rusty_core_types::{Suci, Supi};
use serde::{Deserialize, Serialize};
pub use slices::{InvalidSlices, SubscribedSlices};

/// An operation that one function offers to others. The type that implements it
/// is what the request says.
pub trait Operation {
    /// The answer if all goes well.
    type Output;
    /// Why the operation can be refused.
    type Error;
}

/// Tells the requests of one function apart. The function counts up, also after a restart, so this
/// says which of its requests came first too. It must not use one again, except to repeat the same
/// request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

/// Asks another function for an [`Operation`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request<O> {
    /// Comes back in the response.
    pub id: RequestId,
    /// What is asked for.
    pub operation: O,
}

impl<O: Operation> Request<O> {
    /// The response to this request.
    #[must_use]
    pub fn respond(&self, result: Result<O::Output, O::Error>) -> ResponseTo<O> {
        Response::to(self.id, result)
    }
}

/// Answers a [`Request`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response<T, E> {
    /// The request that this answers.
    pub id: RequestId,
    /// That the function has too much to do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overload: Option<OverloadControl>,
    /// The outcome.
    pub result: Result<T, E>,
}

impl<T, E> Response<T, E> {
    /// Answers the request with this number.
    pub const fn to(id: RequestId, result: Result<T, E>) -> Self {
        Self {
            id,
            overload: None,
            result,
        }
    }
}

/// The response to a request for the operation `O`.
pub type ResponseTo<O> = Response<<O as Operation>::Output, <O as Operation>::Error>;

/// How a function names a subscriber to the home network, `SupiOrSuci` in
/// TS 29.571 §5.3.2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SupiOrSuci {
    /// The permanent identity, which the asking function already knows.
    Supi(Supi),
    /// The identity as the phone sent it.
    Suci(Suci),
}

/// The challenge for a phone: RAND and AUTN (TS 33.102 §6.3.2). It is sent in
/// clear and is no secret.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challenge {
    /// The random number.
    pub rand: [u8; 16],
    /// Proves that the home network made the challenge, and that it is new.
    pub autn: [u8; 16],
}

/// What a phone answers to a challenge whose sequence number does not fit,
/// `ResynchronizationInfo` (TS 29.503 §6.3.6.2.6). It crosses the radio in the clear
/// and is no secret.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resynchronization {
    /// The random number of that challenge.
    pub rand: [u8; 16],
    /// The number that the phone expects, hidden, and a code that proves where it is
    /// from (TS 33.102 §6.3.3).
    pub auts: [u8; 14],
}

impl fmt::Debug for Resynchronization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rand = u128::from_be_bytes(self.rand);
        write!(f, "Resynchronization {{ rand: {rand:032x}, auts: ")?;
        for octet in self.auts {
            write!(f, "{octet:02x}")?;
        }
        f.write_str(" }")
    }
}

impl fmt::Debug for Challenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [rand, autn] = [self.rand, self.autn].map(u128::from_be_bytes);
        write!(f, "Challenge {{ rand: {rand:032x}, autn: {autn:032x} }}")
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
const fn is_false(it: &bool) -> bool {
    !*it
}
