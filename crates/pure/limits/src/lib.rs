//! What can get full in a network, and who then waits for how long
//! ([ADR 22](https://github.com/aruizrab/rusty-core/blob/main/docs/adr/0022-limits-and-congestion.md)).
//!
//! This crate only computes. It knows neither messages nor nodes: whoever holds a message says how large
//! it is, and gets it back when its turn is over. All values are integers, and [`delay_at`] computes with `libm`, so every
//! platform gets the same.
//!
//! A [`Cell`] is one direction of a radio cell, which its phones share. [`Signal`] says how much more of it
//! a phone needs that hears the cell badly. A [`Link`] is one direction of a link, which sends one thing after
//! the other. A [`Server`] is a function that handles some messages at the same time.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod cell;
mod delay;
mod link;
mod memory;
mod server;
mod signal;
mod size;

pub use cell::{Cell, Passed, ROUND, Removed};
pub use delay::delay_at;
pub use link::{Arrival, Link, Sent};
pub use server::{Busy, Done, Server};
pub use signal::{Direction, Signal};
pub use size::{PART, Size};
