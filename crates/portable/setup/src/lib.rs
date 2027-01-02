//! Builds the initial state of a run from its scenario.
//!
//! [`Simulation::new`] turns a scenario into nodes that are ready to run. All
//! of them are of the type [`AnyNode`], which joins the state machines of the
//! core, the radio and the phones. [`Between`] tells the phones what to do.
//! [`Simulation::change`] adds phones and steps while it runs.
//!
//! A scenario does not contain keys, only the seed from which both sides get
//! them: the simulated phone through [`SimKeys::derive`], and the core through
//! [`subscribers`]. [`home_network_key`] does the same for the key that reveals concealed
//! identities. [`nas_ciphering`] gives the encryption of signaling that the
//! scenario asks for.
//!
//! [`LiveCore::new`] builds the same core for radios outside, from a configuration and a file
//! with keys. Nothing in it follows from a seed.

mod absences;
mod antennas;
mod between;
mod changes;
mod ciphering;
mod core;
mod expected;
mod faults;
mod flows;
mod home_network;
mod keys;
mod limits;
mod live;
mod measurements;
mod memory;
mod names;
mod nodes;
mod outcome;
mod pairs;
mod settling;
mod simulation;
mod subscribers;
mod timeline;
mod user_plane;
mod waiting;

pub use antennas::{Antenna, Places, Reach, places};
pub use between::Between;
pub use ciphering::nas_ciphering;
pub use core::{AMF, INTERNET, UPF};
pub use expected::Expected;
use faults::Faults;
pub use home_network::home_network_key;
pub use keys::SimKeys;
pub use limits::{CellLimits, Limit, LimitEvent, LinkKind, LinkLimits, NetworkLimits};
pub use live::{LiveCore, outside_address, outside_name};
pub use measurements::{Measured, Measurement, Part};
pub use memory::{describe_size, memory, memory_besides, memory_of, named_phones};
pub use nodes::{AnyNode, Event, Message, Repeated, Timer};
pub use outcome::{Totals, cut_short};
pub use simulation::{Network, SetupError, Simulation, phone_supi, signaling_address};
pub use subscribers::subscribers;
pub use timeline::{Change, StepEvent, StepName, TIMELINE, TIMELINE_NAME};
pub use waiting::Missing;
