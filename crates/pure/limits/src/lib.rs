//! What can get full in a network, and who then waits for how long
//! ([ADR 22](https://github.com/aruizrab/rusty-core/blob/main/docs/adr/0022-limits-and-congestion.md)).
//!
//! This crate only computes. It knows neither messages nor nodes: whoever holds a message says how large
//! it is, and gets it back when its turn is over. All values are integers, so every platform gets the same.
//!
//! A [`Cell`] is one direction of a radio cell, which its phones share. [`Signal`] says how much more of it
//! a phone needs that hears the cell badly.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod cell;
mod signal;

pub use cell::{Cell, PART, Passed, ROUND, Removed, Size};
pub use signal::{Direction, Signal};
