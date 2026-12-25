//! Builds the initial state of a run from its scenario.
//!
//! [`Simulation::new`] turns a scenario into nodes that are ready to run. All
//! of them are of the type [`AnyNode`], which joins the state machines of the
//! core, the radio and the phones. A [`Timeline`] tells the phones what to do.
//!
//! A scenario does not contain keys, only the seed from which both sides get
//! them: the simulated phone through [`SimKeys::derive`], and the core through
//! [`subscribers`]. [`nas_ciphering`] gives the encryption of signaling that the
//! scenario asks for.

mod ciphering;
mod keys;
mod nodes;
mod simulation;
mod subscribers;
mod timeline;
mod user_plane;

pub use ciphering::nas_ciphering;
pub use keys::SimKeys;
pub use nodes::{AnyNode, Event, Message, Timer};
pub use simulation::{SetupError, Simulation};
pub use subscribers::subscribers;
pub use timeline::{NoEvent, StepDue, Timeline};
