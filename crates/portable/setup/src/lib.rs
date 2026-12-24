//! Builds the initial state of a run from its scenario.
//!
//! So far this covers the subscribers and the encryption of signaling. A scenario
//! does not contain keys, only the seed from which both sides get them: the
//! simulated phone through [`SimKeys::derive`], and the core through
//! [`subscribers`].

mod ciphering;
mod keys;
mod subscribers;

pub use ciphering::nas_ciphering;
pub use keys::SimKeys;
pub use subscribers::subscribers;
