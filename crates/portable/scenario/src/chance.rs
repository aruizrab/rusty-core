//! What the seed decides for one phone or gNB.
//!
//! It comes from a hash and not from the random stream of a node, because it has to stay the same
//! whatever else is in the scenario.

use std::fmt::Display;
use std::time::Duration;

use sha2::{Digest, Sha256};

/// A random number. `purpose` says what it is for, and `who` whom it is about, such as a SUPI.
#[must_use]
pub fn bits(purpose: &str, seed: u64, who: &impl Display) -> u64 {
    let hash = Sha256::digest(format!("rusty-core random time/{purpose}/{seed}/{who}"));
    u64::from_be_bytes(std::array::from_fn(|i| hash[i]))
}

/// Whether a phone sends and gets every packet, if this share of its group does.
#[must_use]
pub fn sends_real_packets(percent: u8, seed: u64, phone: &impl Display) -> bool {
    is_in_share(percent, bits("real packets", seed, phone))
}

/// A number from zero up to `limit`, but not `limit` itself unless that is zero.
#[must_use]
pub fn below(limit: u64, bits: u64) -> u64 {
    let number = (u128::from(bits) * u128::from(limit)) >> 64;
    u64::try_from(number).unwrap_or(u64::MAX)
}

/// A time from zero up to `limit`, but not `limit` itself unless that is zero.
#[must_use]
pub fn time(purpose: &str, seed: u64, who: &impl Display, limit: Duration) -> Duration {
    let limit = u64::try_from(limit.as_nanos()).unwrap_or(u64::MAX);
    Duration::from_nanos(below(limit, bits(purpose, seed, who)))
}

/// Whether somebody is in a share. Whoever is in one is also in every larger one.
#[must_use]
pub fn is_in_share(percent: u8, bits: u64) -> bool {
    below(100, bits) < percent.into()
}
