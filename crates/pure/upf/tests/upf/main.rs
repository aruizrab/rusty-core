//! What the UPF does with rules and with packets.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

mod bench;
mod buffering;
mod early;
mod end_markers;
mod forwarding;
mod n4;
mod n9;
mod rates;
mod relays;
mod usage;
