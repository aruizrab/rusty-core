//! Builds the initial state of a run from its scenario.
//!
//! So far this covers the subscribers. A scenario does not contain keys, only
//! the seed from which both sides get them: the simulated phone through
//! [`SimKeys::derive`], and the core through [`subscribers`].

mod keys;
mod subscribers;

pub use keys::SimKeys;
pub use subscribers::subscribers;
