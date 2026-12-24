//! Builds the initial state of a run from its scenario.
//!
//! [`Simulation::new`] turns a scenario into nodes that are ready to run. All
//! of them are of the type [`AnyNode`], which joins the state machines of the
//! core and the radio.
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

pub use ciphering::nas_ciphering;
pub use keys::SimKeys;
pub use nodes::{AnyNode, Event, Message, Timer};
pub use simulation::{SetupError, Simulation};
pub use subscribers::subscribers;
