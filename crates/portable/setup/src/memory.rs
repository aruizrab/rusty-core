//! How much memory a run takes.

use rusty_core_node::{EventId, Input, NodeId, Time};
use rusty_core_scenario::Size;
use rusty_core_sim::Hook as _;

use crate::limits::encoded_octets;
use crate::{AnyNode, Message, Network, Timer};

/// What a phone needs with everything that the core and its gNB remember of it.
const PHONE: usize = 11 << 10;
/// What each stream of its traffic needs, in the phone, in the scenario and in the host.
const STREAM: usize = 1200;
/// What a phone needs for each part of a stream that it remembers because something is missing. Each has
/// 64 packets or more.
const MISSING: usize = 32;
/// What a gNB needs for another one that it knows.
const NEIGHBOR: u64 = 80;
/// What a scenario needs for each gNB in a list, because one name there can stand for a whole group.
const LISTED: u64 = 110;
/// What each octet of a scenario needs once it is read. It is most for many short steps and profiles.
const TEXT: u64 = 185;
/// What a message needs besides its octets, or what it has if nobody encodes it.
const MESSAGE: usize = 64;
/// What a message between core functions holds outside of itself, such as names and what it passes on. Nobody
/// encodes it.
const CALL: usize = 128;
/// What waits at a limit is not looked at one by one. Most of it are user packets.
const AT_A_LIMIT: usize = 2 << 10;

/// What the queue has for each message or timer: a place in its map, whose nodes are only half full, because
/// nearly everything comes after what is there, and memory of its own with the receiver. What is due at
/// once has a place in a list instead, which can be half empty too.
const ENTRY: usize = 2 * (size_of::<(Time, EventId)>() + size_of::<u64>())
    + size_of::<NodeId>()
    + size_of::<Input<Message, Timer>>();

/// How many octets of memory a run takes, roughly: its phones, and what is on its way. It follows from the
/// run alone, so it is the same each time and on each machine.
///
/// This looks at everything on its way, so it takes time.
#[must_use]
pub fn memory(run: &Network) -> u64 {
    let on_their_way: usize = run.inputs().map(size).sum();
    let at_limits = run.hook().keeps().saturating_mul(AT_A_LIMIT);
    let phones = run.nodes().filter_map(|(_, node)| match node {
        AnyNode::Phone(phone) => {
            let [streams, missing] = phone.size_of_traffic();
            Some(PHONE + streams * STREAM + missing * MISSING)
        }
        _ => None,
    });
    let phones: usize = phones.sum();
    let sum = on_their_way
        .saturating_add(at_limits)
        .saturating_add(phones);
    u64::try_from(sum).unwrap_or(u64::MAX)
}

/// The same for a scenario of this size whose phones are registered, without anything on its way, and with
/// what its text needs.
#[must_use]
pub fn memory_of(size: &Size, text: usize) -> u64 {
    let phones = size.phones.saturating_mul(PHONE as u64);
    let streams = size.streams.saturating_mul(STREAM as u64);
    phones
        .saturating_add(streams)
        .saturating_add(memory_besides(size, text))
}

/// Says how large such a scenario is, for the message that it needs too much memory. Nobody has counted the phones
/// and gNBs yet if there are none.
#[must_use]
pub fn describe_size(size: &Size, text: usize) -> String {
    let gnbs = match size.gnbs {
        0 => return format!("{text} octets of text"),
        1 => "1 gNB".to_owned(),
        count => format!("{count} gNBs"),
    };
    // Nobody would think of them. They are only worth a word if they need more than the text.
    let listed = size.listed_gnbs as u64;
    let gnbs = if listed.saturating_mul(LISTED) > memory_of_text(text) {
        format!("{gnbs}, {listed} times a gNB in a list")
    } else {
        gnbs
    };
    format!(
        "{}, {gnbs} and {text} octets of text",
        named_phones(size.phones)
    )
}

/// So many phones in words.
#[must_use]
pub fn named_phones(count: u64) -> String {
    match count {
        1 => "1 phone".to_owned(),
        _ => format!("{count} phones"),
    }
}

/// What a run needs besides what [`memory`] counts, as long as nothing is added to it: what gNBs know of each
/// other, the lists of gNBs, and what became of so many octets of the text of the scenario.
#[must_use]
pub fn memory_besides(size: &Size, text: usize) -> u64 {
    size.neighbors
        .saturating_mul(NEIGHBOR)
        .saturating_add(LISTED.saturating_mul(size.listed_gnbs as u64))
        .saturating_add(memory_of_text(text))
}

/// What the text of a scenario needs with so many octets, also while it is read.
fn memory_of_text(octets: usize) -> u64 {
    u64::try_from(octets)
        .unwrap_or(u64::MAX)
        .saturating_mul(TEXT)
}

fn size(input: &Input<Message, Timer>) -> usize {
    match input {
        Input::Message { message, .. } => {
            ENTRY + MESSAGE + encoded_octets(message) + boxed(message)
        }
        Input::Timer(_) | Input::Start => ENTRY,
    }
}

/// What the kinds of messages need that have memory of their own.
fn boxed(message: &Message) -> usize {
    let itself = match message {
        Message::Namf(message) => size_of_val(&**message),
        Message::Nausf(message) => size_of_val(&**message),
        Message::Nnssf(message) => size_of_val(&**message),
        Message::Npcf(message) => size_of_val(&**message),
        Message::PcfCommand(command) => size_of_val(&**command),
        Message::Nsmf(message) => size_of_val(&**message),
        Message::Nudm(message) => size_of_val(&**message),
        Message::N2(_)
        | Message::N2Lost
        | Message::Overloaded(_)
        | Message::Neir(_)
        | Message::Nnsacf(_)
        | Message::N4(_)
        | Message::N3(_)
        | Message::N9(_)
        | Message::Xn(_)
        | Message::XnU(_)
        | Message::N6(_)
        | Message::Uplink(_)
        | Message::Downlink(_)
        | Message::UplinkNotSent(_)
        | Message::DownlinkNotSent(_)
        | Message::Command(_)
        | Message::AmfCommand(_)
        | Message::SmfCommand(_)
        | Message::NssfCommand(_)
        | Message::GnbCommand(_) => return 0,
    };
    itself + CALL
}
