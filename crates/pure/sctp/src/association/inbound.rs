//! Receiving messages: putting them together, in order, and acknowledging them
//! (RFC 9260 §6.2 and §6.5 to §6.9).

use alloc::vec::Vec;

use rusty_core_node::Time;
use rusty_core_types::collections::BTreeMap;
use serde::{Deserialize, Serialize};

use super::Violation;
use crate::config::Config;
use crate::event::Message;
use crate::number::Number;
use crate::packet::{COMMON_HEADER_LEN, Data, Sack};

/// How far a chunk may be ahead of the first one that is missing. That limits the work for
/// one packet. RFC 9260 §3.3.4 has room for 65,535.
const MAX_AHEAD: usize = 4096;
/// Octets that storing a chunk takes besides its payload, roughly. Without it, many tiny
/// chunks would take far more memory than the window says.
const OVERHEAD: usize = 64;
/// How many chunks that arrived twice to report at once.
const MAX_DUPLICATES: usize = 16;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Inbound {
    /// The last chunk that arrived without a gap before it.
    cumulative: Number,
    /// What arrived after a gap. A message in one chunk was already passed on, so only
    /// parts of longer ones are kept.
    later: BTreeMap<Number, Option<Part>>,
    /// The message whose first parts have arrived without a gap. Parts of different
    /// messages never mix (RFC 9260 §6.9).
    unfinished: Option<Part>,
    /// By number. Holds only streams with ordered messages.
    streams: BTreeMap<u16, Stream>,
    /// Octets in `later`, `unfinished` and `streams`, with overhead.
    buffered: usize,
    due: Due,
    /// Whether the current packet brought data, and whether to acknowledge that at once.
    packet: Option<Urgency>,
    /// Chunks that arrived twice since the last acknowledgement.
    duplicates: Vec<u32>,
    /// Whether no data has arrived yet.
    is_first: bool,
}

/// When to acknowledge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Due {
    /// There is nothing to acknowledge.
    Never,
    /// Then at the latest, or with the next data that we send.
    At(Time),
    Now,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Urgency {
    CanWait,
    AtOnce,
}

/// The ordered messages of a stream.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Stream {
    /// The number of the message that comes next.
    next: u16,
    /// Messages that arrived too early.
    early: BTreeMap<u16, Message>,
}

/// A part of a message, or several in a row.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Part {
    begins: bool,
    ends: bool,
    sequence: u16,
    message: Message,
    /// How much of `buffered` it takes.
    cost: usize,
}

/// What came of a chunk.
pub(crate) enum Taken {
    /// It was stored, passed on or ignored.
    Normally,
    /// Its stream does not exist.
    WrongStream,
}

impl Inbound {
    /// `first` is the number of the peer's first chunk.
    pub(crate) fn new(first: u32) -> Self {
        Self {
            cumulative: Number::first(first).previous(),
            later: BTreeMap::new(),
            unfinished: None,
            streams: BTreeMap::new(),
            buffered: 0,
            due: Due::Never,
            packet: None,
            duplicates: Vec::new(),
            is_first: true,
        }
    }

    /// The last chunk that arrived without a gap before it.
    pub(crate) fn cumulative(&self) -> u32 {
        self.cumulative.on_wire()
    }

    /// Takes a chunk and adds what can be passed on to `out`.
    pub(crate) fn receive(
        &mut self,
        data: &Data<'_>,
        config: &Config,
        out: &mut Vec<Message>,
    ) -> Result<Taken, Violation> {
        if data.payload.is_empty() {
            return Err(Violation::NoUserData(data.number));
        }
        if data.payload.len() > config.max_message {
            return Err(Violation::TooLong);
        }
        self.require(if data.immediate {
            Urgency::AtOnce
        } else {
            Urgency::CanWait
        });
        let number = self.cumulative.nearest(data.number);
        if number <= self.cumulative || self.later.contains_key(&number) {
            self.require(Urgency::AtOnce);
            if self.duplicates.len() < MAX_DUPLICATES {
                self.duplicates.push(data.number);
            }
            return Ok(Taken::Normally);
        }
        // What fills the first gap is always taken, because it makes room. RFC 9260 §6.2
        // would also throw away what came later, which we never do.
        let is_next = number == self.cumulative.next();
        let cost = data.payload.len() + OVERHEAD;
        let has_room = self.buffered + cost <= config.receive_window as usize;
        if !is_next && (number.since(self.cumulative) > MAX_AHEAD || !has_room) {
            self.require(Urgency::AtOnce);
            return Ok(Taken::Normally);
        }

        let had_gap = !self.later.is_empty();
        let is_known = data.stream < config.streams;
        let part = Part {
            begins: data.begins,
            ends: data.ends,
            sequence: data.sequence,
            message: Message {
                stream: data.stream,
                protocol: data.protocol,
                unordered: data.unordered,
                payload: data.payload.into(),
            },
            cost,
        };
        self.buffered += cost;
        let part = if !is_known {
            self.buffered -= cost;
            None
        } else if part.begins && part.ends {
            self.order(part, is_next, out)?;
            None
        } else {
            Some(part)
        };
        self.later.insert(number, part);
        while let Some(entry) = self.later.first_entry()
            && *entry.key() == self.cumulative.next()
        {
            let part = entry.remove();
            self.cumulative = self.cumulative.next();
            self.join(part, config, out)?;
        }
        if had_gap || !self.later.is_empty() || self.is_first {
            self.require(Urgency::AtOnce); // RFC 9260 §6.7 and §5.1.
        }
        self.is_first = false;
        Ok(if is_known {
            Taken::Normally
        } else {
            Taken::WrongStream
        })
    }

    /// Takes the next chunk in the order of sending. There is no part if it was a whole
    /// message.
    fn join(
        &mut self,
        part: Option<Part>,
        config: &Config,
        out: &mut Vec<Message>,
    ) -> Result<(), Violation> {
        let whole = match (self.unfinished.take(), part) {
            (None, None) => return Ok(()),
            (None, Some(part)) if part.begins => part,
            (Some(mut whole), Some(part)) if part.continues(&whole) => {
                whole.message.payload.extend(part.message.payload);
                whole.ends = part.ends;
                whole.cost += part.cost;
                whole
            }
            _ => return Err(Violation::Protocol("parts of messages that do not fit")),
        };
        if whole.message.payload.len() > config.max_message {
            return Err(Violation::TooLong);
        }
        if whole.ends {
            self.order(whole, true, out)?;
        } else {
            self.unfinished = Some(whole);
        }
        Ok(())
    }

    /// Passes on a whole message once those before it in its stream were.
    /// `has_all_before` says that every chunk sent before it has arrived.
    fn order(
        &mut self,
        part: Part,
        has_all_before: bool,
        out: &mut Vec<Message>,
    ) -> Result<(), Violation> {
        if part.message.unordered {
            self.buffered -= part.cost;
            out.push(part.message);
            return Ok(());
        }
        let stream = self.streams.entry(part.message.stream).or_default();
        let ahead = part.sequence.wrapping_sub(stream.next).cast_signed();
        // A message gets its number when it is sent, so none can arrive after all.
        if ahead < 0 || (ahead > 0 && has_all_before) {
            return Err(Violation::Protocol("a message with a wrong number"));
        }
        if ahead > 0 {
            if stream.early.insert(part.sequence, part.message).is_some() {
                return Err(Violation::Protocol("two messages with one number"));
            }
            return Ok(());
        }
        self.buffered -= part.cost;
        out.push(part.message);
        stream.next = stream.next.wrapping_add(1);
        while let Some(message) = stream.early.remove(&stream.next) {
            // It was one chunk, because longer messages are put together in order.
            self.buffered -= message.payload.len() + OVERHEAD;
            out.push(message);
            stream.next = stream.next.wrapping_add(1);
        }
        Ok(())
    }

    fn require(&mut self, urgency: Urgency) {
        self.packet = self.packet.max(Some(urgency));
    }

    /// Notes the end of a packet, and so whether to acknowledge it (RFC 9260 §6.2). Returns
    /// whether it brought data.
    pub(crate) fn end_packet(&mut self, config: &Config, now: Time) -> bool {
        let Some(urgency) = self.packet.take() else {
            return false;
        };
        self.due = if urgency == Urgency::AtOnce || self.due != Due::Never {
            Due::Now
        } else {
            Due::At(now.after(config.acknowledgement_delay))
        };
        true
    }

    /// When an acknowledgement has to be sent.
    pub(crate) fn due(&self) -> Option<Time> {
        match self.due {
            Due::Never => None,
            Due::At(at) => Some(at),
            Due::Now => Some(Time::ZERO),
        }
    }

    /// Whether SHUTDOWN, which only has the last chunk before the first gap, would not say
    /// everything.
    pub(crate) fn has_more_to_say(&self) -> bool {
        !self.later.is_empty() || !self.duplicates.is_empty()
    }

    /// The acknowledgement of everything so far, if there is anything new.
    pub(crate) fn sack(&self, config: &Config) -> Option<Sack> {
        if self.due == Due::Never {
            return None;
        }
        let window = (config.receive_window as usize).saturating_sub(self.buffered);
        // A little room would make the peer send tiny chunks (RFC 9260 §6.2). Half of a small
        // window is not little (RFC 1122 §4.2.3.3), and holds the longest message.
        let little = config.max_payload().min(config.receive_window as usize / 2);
        let window = if window < little { 0 } else { window };
        let room = usize::from(config.max_packet) - COMMON_HEADER_LEN - Sack::encoded_len(0);
        let max_runs = room / 4 - self.duplicates.len();
        Some(Sack {
            cumulative: self.cumulative(),
            window: u32::try_from(window).expect("at most what is configured"),
            runs: self.runs(max_runs),
            duplicates: self.duplicates.clone(),
        })
    }

    /// Notes that [`sack`](Self::sack) was sent.
    pub(crate) fn acknowledged(&mut self) {
        self.due = Due::Never;
        self.duplicates.clear();
    }

    fn runs(&self, max: usize) -> Vec<(u16, u16)> {
        let mut runs: Vec<(u16, u16)> = Vec::new();
        for number in self.later.keys() {
            let ahead = number.since(self.cumulative);
            let ahead = u16::try_from(ahead).expect("at most MAX_AHEAD");
            if let Some((_, last)) = runs.last_mut()
                && *last + 1 == ahead
            {
                *last = ahead;
            } else if runs.len() < max {
                runs.push((ahead, ahead));
            } else {
                break;
            }
        }
        runs
    }
}

impl Part {
    /// Whether this goes on where `earlier` stops.
    fn continues(&self, earlier: &Self) -> bool {
        // The protocol of the first part counts.
        !self.begins
            && self.message.stream == earlier.message.stream
            && self.message.unordered == earlier.message.unordered
            && (self.message.unordered || self.sequence == earlier.sequence)
    }
}
