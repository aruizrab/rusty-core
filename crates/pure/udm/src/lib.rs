//! Unified data management and its repository (UDM and UDR).
//!
//! For now this is only the data: what the home network stores about each
//! [`Subscriber`]. All of it serializes, keys included, so that a snapshot is
//! complete. Never put a [`Subscriber`] in an event or an API response.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod sequence;
mod slices;
mod subscriber;

pub use sequence::{InvalidSequenceNumber, SequenceNumber};
pub use slices::{InvalidSlices, SubscribedSlices};
pub use subscriber::{Authentication, Subscriber};
