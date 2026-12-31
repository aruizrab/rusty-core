//! Where phones are, and what they receive from each cell there, in the style of TR 38.901.
//!
//! A [`RadioMap`] holds the cells. It says how strong each one is at a [`Position`]
//! ([`RadioMap::rsrp`]) and how well it stands out from the others and the noise
//! ([`RadioMap::sinr`]). [`A3Monitor`] watches these values as a phone does, and notices when
//! a neighbor has become better than the serving cell. A [`Route`] says where a phone is at any
//! time.
//!
//! # The same on every platform
//!
//! `f64::ln` and similar functions of the standard library can differ between platforms. This
//! crate uses only the basic operations, which IEEE 754 defines to the last bit, and `libm`, which
//! computes everything else from them. What leaves the crate is a whole number: [`Level`] counts
//! hundredths of a decibel.
//!
//! # Random parts
//!
//! Obstacles are random, but a map has no state that changes. Whether a cell is in line of sight and how
//! deep its shadow is follow from the seed, the cell and the position. So a phone that comes back to a place
//! finds what was there before, two phones side by side receive nearly the same, and neither
//! depends on other phones.
//!
//! # What is simplified
//!
//! - Every cell has one antenna that sends equally in all directions, without gain. TR 38.901
//!   §7.3 has sectors and beams.
//! - Phones are outdoors at a height of 1.5 m, so nothing is lost in walls and cars (§7.4.3), and the
//!   ground is flat.
//! - Fast fading (§7.5) is left out, as in the large scale calibration of §7.8.1. It averages
//!   out in measurements that last long enough.
//! - The step between line of sight and none is hard. §7.6.3.3 has a soft one as an option.
//! - Shadows are correlated through a grid. After one correlation distance along an axis, 0.29 of the
//!   correlation is left, against 0.37 in the exponential function of §7.4.4. It is higher before
//!   that, and zero after two distances. The shadows of two cells are independent.
//! - All cells of a frequency send at full power all the time, so [`RadioMap::sinr`] is that of a
//!   busy network.
//! - Cells of different channels do not disturb each other, also if their channels overlap.
//! - Every antenna can be 10 to 150 m high. Table 7.4.1-1 gives this range only for `RMa` without
//!   line of sight. Its other formulas are for the usual height (35, 25 or 10 m), and are used here
//!   at every height.
//! - The levels are not filtered (TS 38.331 §5.5.3.2). They have no noise that a filter would
//!   have to take out.
//! - Closer than 10 m to a cell, the path loss is that of 10 m. Beyond the distances for which
//!   Table 7.4.1-1 is valid, its formulas go on.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod a3;
mod field;
mod map;
mod propagation;
mod route;
mod second;

pub use a3::{A3Change, A3Event, A3Monitor};
pub use map::{Cell, InvalidCell, Level, Position, RadioMap};
pub use propagation::Environment;
pub use route::{Area, Mobility, Route};
pub use second::{SecondCellEvents, SecondCellMonitor, SecondCellReport};
