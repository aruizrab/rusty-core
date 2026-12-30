//! How much memory a run takes.

use rusty_core_node::{EventId, Input, Time};
use rusty_core_sim::Hook as _;

use crate::limits::encoded_octets;
use crate::{AnyNode, Message, Network, Timer};

/// What a phone needs with everything that the core and its gNB remember of it.
const PHONE: usize = 11 << 10;
/// What a message needs besides its octets, or what it has if nobody encodes it.
const MESSAGE: usize = 64;
/// What waits at a limit is not looked at one by one. Most of it are user packets.
const AT_A_LIMIT: usize = 2 << 10;

/// What the queue has for each message or timer. Its nodes are only half full, because nearly
/// everything comes after what is there.
const ENTRY: usize =
    2 * (size_of::<(Time, EventId)>() + size_of::<u64>() + size_of::<Input<Message, Timer>>());

/// How many octets of memory a run takes, roughly: its phones, and what is on its way. It follows from the
/// run alone, so it is the same each time and on each machine.
///
/// This looks at everything on its way, so it takes time.
#[must_use]
pub fn memory(run: &Network) -> u64 {
    let on_their_way: usize = run.inputs().map(size).sum();
    let at_limits = run.hook().keeps().saturating_mul(AT_A_LIMIT);
    let phones = run
        .nodes()
        .filter(|(_, node)| matches!(node, AnyNode::Phone(_)));
    let phones = phones.count().saturating_mul(PHONE);
    let sum = on_their_way
        .saturating_add(at_limits)
        .saturating_add(phones);
    u64::try_from(sum).unwrap_or(u64::MAX)
}

/// The same for so many phones that are registered, without anything on its way.
#[must_use]
pub const fn memory_of_phones(count: u64) -> u64 {
    count.saturating_mul(PHONE as u64)
}

fn size(input: &Input<Message, Timer>) -> usize {
    match input {
        Input::Message { message, .. } => ENTRY + MESSAGE + encoded_octets(message),
        Input::Timer(_) | Input::Start => ENTRY,
    }
}
