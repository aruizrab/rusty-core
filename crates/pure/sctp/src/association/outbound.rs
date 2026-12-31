//! Sending messages: splitting them, repeating what got lost, and no faster than the
//! network and the peer can take (RFC 9260 §6 and §7).

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::net::IpAddr;

use rusty_core_node::Time;
use rusty_core_types::collections::BTreeMap;
use serde::{Deserialize, Serialize};

use super::path::Paths;
use super::{Envelope, Violation};
use crate::config::Config;
use crate::event::{Ctx, Message};
use crate::number::Number;
use crate::packet::{Chunk, Data, Sack};

/// Reports of a gap after which a chunk counts as lost (RFC 9260 §7.2.4).
const MISSES_UNTIL_LOST: u8 = 3;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Outbound {
    /// The number that the next new chunk gets.
    next: Number,
    /// Chunks with a number that the peer has not acknowledged for good. Their numbers have
    /// no gaps and end before `next`.
    sent: VecDeque<Sent>,
    /// Chunks that were never sent.
    waiting: VecDeque<Part>,
    /// The number of the next ordered message of each stream.
    sequences: BTreeMap<u16, u16>,
    /// How many streams the peer lets us use.
    streams: u16,
    /// Octets of messages that the peer has room for, besides those on their way.
    peer_window: usize,
    /// Octets of messages on their way.
    in_flight: usize,
    /// Octets of all chunks in `sent` and `waiting`.
    buffered: usize,
    /// How many of `sent` are [`Fate::Lost`].
    lost: usize,
    /// How many of `sent` are [`Fate::Arrived`].
    arrived: usize,
    /// The last chunk that was sent when a loss was noticed. Until it arrives, further
    /// losses do not count (Fast Recovery, RFC 9260 §7.2.4).
    recovers_at: Option<Number>,
}

/// A message or a part of one.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Part {
    stream: u16,
    sequence: u16,
    protocol: u32,
    unordered: bool,
    begins: bool,
    ends: bool,
    payload: Vec<u8>,
}

impl Part {
    /// Octets of the whole chunk with padding.
    fn len(&self) -> usize {
        Data::encoded_len(self.payload.len())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Sent {
    part: Part,
    /// Where it was sent last, or where it has to be repeated.
    path: usize,
    /// Our address that it went out from last. None once the peer said that it has no room for it,
    /// because then that address works.
    source: Option<IpAddr>,
    fate: Fate,
    /// How often the peer reported later chunks, but not this one.
    misses: u8,
    /// Whether it was already repeated because of `misses`. That happens only once.
    repeated_fast: bool,
    /// Whether it had to be repeated for any reason.
    repeated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Fate {
    InFlight,
    /// Has to be repeated.
    Lost,
    /// The peer has it, but could still throw it away (RFC 9260 §6.2).
    Arrived,
}

/// What an acknowledgement says about each path.
#[derive(Clone, Copy, Default)]
struct Gain {
    /// Octets on their way before it.
    before: usize,
    /// Octets of them that arrived.
    arrived: usize,
    /// Whether that shows that the path works.
    works: bool,
    /// Whether the earliest chunk that was on its way arrived.
    restart: bool,
    /// Whether a chunk there has to be repeated.
    lost: bool,
}

impl Outbound {
    pub(crate) fn new(first: u32, streams: u16, peer_window: u32) -> Self {
        Self {
            next: Number::first(first),
            sent: VecDeque::new(),
            waiting: VecDeque::new(),
            sequences: BTreeMap::new(),
            streams,
            peer_window: peer_window as usize,
            in_flight: 0,
            buffered: 0,
            lost: 0,
            arrived: 0,
            recovers_at: None,
        }
    }

    /// The number that the next new chunk gets.
    pub(crate) fn next(&self) -> u32 {
        self.next.on_wire()
    }

    pub(crate) fn streams(&self) -> u16 {
        self.streams
    }

    /// Whether the peer has everything.
    pub(crate) fn is_empty(&self) -> bool {
        self.sent.is_empty() && self.waiting.is_empty()
    }

    /// The last chunk that the peer has acknowledged for good.
    fn acknowledged(&self) -> Number {
        self.next.minus(self.sent.len() + 1)
    }

    /// Whether another message of this length fits in the buffer.
    pub(crate) fn has_room(&self, payload: usize, config: &Config) -> bool {
        self.buffered + config.buffer_for(payload) <= config.send_buffer
    }

    /// Takes a message to send (RFC 9260 §6.9).
    pub(crate) fn push(&mut self, message: Message, config: &Config) {
        let sequence = if message.unordered {
            0
        } else {
            let next = self.sequences.entry(message.stream).or_default();
            let sequence = *next;
            *next = next.wrapping_add(1);
            sequence
        };
        let max = config.max_payload();
        let count = message.payload.len().div_ceil(max);
        // Most messages are one chunk, which does not have to be copied.
        let payloads = if count == 1 {
            vec![message.payload]
        } else {
            message.payload.chunks(max).map(Vec::from).collect()
        };
        for (i, payload) in payloads.into_iter().enumerate() {
            let part = Part {
                stream: message.stream,
                sequence,
                protocol: message.protocol,
                unordered: message.unordered,
                begins: i == 0,
                ends: i + 1 == count,
                payload,
            };
            self.buffered += part.len();
            self.waiting.push_back(part);
        }
    }

    /// Takes the acknowledgement of everything up to `cumulative`, which SHUTDOWN has too.
    /// Returns whether anything new arrived.
    pub(crate) fn acknowledge(
        &mut self,
        cumulative: u32,
        paths: &mut Paths,
        config: &Config,
        now: Time,
    ) -> Result<bool, Violation> {
        self.process(cumulative, None, paths, config, now)
    }

    /// Takes a SACK (RFC 9260 §6.2.1). Returns whether anything new arrived.
    pub(crate) fn acknowledge_selectively(
        &mut self,
        sack: &Sack,
        paths: &mut Paths,
        config: &Config,
        now: Time,
    ) -> Result<bool, Violation> {
        self.process(sack.cumulative, Some(sack), paths, config, now)
    }

    fn process(
        &mut self,
        cumulative: u32,
        sack: Option<&Sack>,
        paths: &mut Paths,
        config: &Config,
        now: Time,
    ) -> Result<bool, Violation> {
        let earlier = self.acknowledged();
        let cumulative = earlier.nearest(cumulative);
        if cumulative < earlier {
            return Ok(false); // It was overtaken by a newer one.
        }
        if cumulative >= self.next {
            return Err(Violation::Protocol("acknowledged what was never sent"));
        }
        let mut is_news = false;
        let mut gains: Vec<Gain> = paths
            .iter()
            .map(|path| Gain {
                before: path.window.in_flight(),
                ..Gain::default()
            })
            .collect();

        for number in 0..cumulative.since(earlier) {
            let sent = self
                .sent
                .pop_front()
                .expect("`cumulative` is before `next`");
            self.buffered -= sent.part.len();
            // What is on its way arrives in order here, so this is the earliest of its path.
            gains[sent.path].restart |= sent.fate == Fate::InFlight;
            if sent.fate == Fate::Arrived {
                self.arrived -= 1;
            } else {
                is_news = true;
                self.arrive(
                    &sent,
                    earlier.plus(number + 1),
                    &mut gains,
                    paths,
                    config,
                    now,
                );
            }
        }
        let advanced = cumulative > earlier;
        if self.recovers_at.is_some_and(|end| cumulative >= end) {
            self.recovers_at = None;
        }

        if let Some(sack) = sack {
            if !sack.runs.is_empty() || self.arrived > 0 {
                is_news |=
                    self.process_runs(&sack.runs, advanced, &mut gains, paths, config, now)?;
            }
            let window = sack.window as usize;
            self.peer_window = window.saturating_sub(self.in_flight);
            let has_room = window >= self.in_flight;
            for path in paths.iter_mut() {
                path.window.refused = !has_room;
            }
            if !has_room {
                for sent in &mut self.sent {
                    sent.source = None;
                }
            }
        }

        let recovering = self.recovers_at.is_some();
        for (path, gain) in paths.iter_mut().zip(&gains) {
            if gain.works {
                path.succeeded();
            }
            if gain.arrived > 0 && !recovering {
                path.window.grow(gain.arrived, gain.before, config);
            }
            if gain.lost {
                if !recovering {
                    path.window.shrink(config);
                    self.recovers_at = Some(self.next.previous());
                }
                path.measuring = None;
            }
            // RFC 9260 §6.3.2.
            if path.window.in_flight() == 0 {
                path.retransmit_at = None;
            } else if gain.restart || path.retransmit_at.is_none() {
                path.retransmit_at = Some(now.after(path.timeout()));
            }
        }
        Ok(is_news)
    }

    /// Notes that the peer has a chunk that it did not acknowledge before.
    fn arrive(
        &mut self,
        sent: &Sent,
        number: Number,
        gains: &mut [Gain],
        paths: &mut Paths,
        config: &Config,
        now: Time,
    ) {
        let len = sent.part.len();
        let path = &mut paths[sent.path];
        if sent.fate == Fate::Lost {
            self.lost -= 1;
        } else {
            gains[sent.path].arrived += len;
            // Of a repeated chunk nobody knows on which path it arrived (RFC 9260 §8.2).
            gains[sent.path].works |= !sent.repeated;
            path.window.remove(len);
            self.in_flight -= sent.part.payload.len();
        }
        if let Some((_, since)) = path.measuring.take_if(|(measured, _)| *measured == number) {
            path.measured(now.since(since), config);
        }
    }

    /// Compares `sent` with the runs of a SACK, which start after its first gap. Returns
    /// whether anything new arrived.
    fn process_runs(
        &mut self,
        runs: &[(u16, u16)],
        advanced: bool,
        gains: &mut [Gain],
        paths: &mut Paths,
        config: &Config,
        now: Time,
    ) -> Result<bool, Violation> {
        // Runs in order also limit the work to the length of `sent`.
        let mut end = 0;
        for &(first, last) in runs {
            if first <= end || last < first {
                return Err(Violation::Protocol(
                    "acknowledged runs that are not in order",
                ));
            }
            end = last;
        }
        if usize::from(end) > self.sent.len() {
            return Err(Violation::Protocol("acknowledged what was never sent"));
        }

        let acknowledged = self.acknowledged();
        let mut sent = core::mem::take(&mut self.sent);
        let mut runs = runs.iter().peekable();
        // The last position that arrived just now, counted from 1.
        let mut newest = 0;
        // Whether a path still has something on its way before the current position.
        let mut has_earlier = vec![false; gains.len()];
        // How many that arrived before are still to come.
        let mut arrived_before = self.arrived;
        for (position, sent) in (1..).zip(sent.iter_mut()) {
            if position > usize::from(end) && arrived_before == 0 {
                break;
            }
            if sent.fate == Fate::Arrived {
                arrived_before -= 1;
            }
            while runs.next_if(|run| usize::from(run.1) < position).is_some() {}
            let is_there = runs
                .peek()
                .is_some_and(|run| usize::from(run.0) <= position);
            match (is_there, sent.fate) {
                (true, Fate::Arrived) | (false, Fate::Lost) => {}
                (true, Fate::InFlight | Fate::Lost) => {
                    newest = position;
                    gains[sent.path].restart |=
                        sent.fate == Fate::InFlight && !has_earlier[sent.path];
                    let number = acknowledged.plus(position);
                    self.arrive(sent, number, gains, paths, config, now);
                    self.arrived += 1;
                    sent.fate = Fate::Arrived;
                }
                (false, Fate::InFlight) => has_earlier[sent.path] = true,
                // The peer threw it away (RFC 9260 §6.2.1, step D iii).
                (false, Fate::Arrived) => {
                    has_earlier[sent.path] = true;
                    self.arrived -= 1;
                    sent.fate = Fate::InFlight;
                    sent.misses = sent.misses.saturating_add(1);
                    paths[sent.path].window.add(sent.part.len());
                    self.in_flight += sent.part.payload.len();
                }
            }
        }

        // RFC 9260 §7.2.4: only what is before the newest arrival counts as missing.
        let limit = if self.recovers_at.is_some() && advanced {
            usize::from(end)
        } else {
            newest
        };
        for sent in sent.iter_mut().take(limit) {
            if sent.fate != Fate::InFlight {
                continue;
            }
            sent.misses = sent.misses.saturating_add(1);
            if sent.misses >= MISSES_UNTIL_LOST && !sent.repeated_fast {
                sent.repeated_fast = true;
                gains[sent.path].lost = true;
                paths[sent.path].window.remove(sent.part.len());
                self.lose(sent);
            }
        }
        self.sent = sent;
        Ok(newest > 0)
    }

    /// Notes that a chunk has to be repeated. The path must not count it any more.
    fn lose(&mut self, sent: &mut Sent) {
        sent.fate = Fate::Lost;
        sent.repeated = true;
        sent.misses = 0;
        self.lost += 1;
        self.in_flight -= sent.part.payload.len();
        // The peer names a window of up to 32 bits, which can be all that a `usize` has.
        self.peer_window = self.peer_window.saturating_add(sent.part.payload.len());
    }

    /// Our address that the chunk came from for which a path waits longest.
    pub(crate) fn earliest_source(&self, path: usize) -> Option<IpAddr> {
        let mut in_flight = self.sent.iter().filter(|sent| sent.fate == Fate::InFlight);
        in_flight.find(|sent| sent.path == path)?.source
    }

    /// Nothing that was sent on a path was acknowledged in time, so everything on it has to
    /// be repeated on `other` (RFC 9260 §6.3.3).
    pub(crate) fn time_out(
        &mut self,
        path: usize,
        other: usize,
        paths: &mut Paths,
        config: &Config,
    ) {
        let mut all = core::mem::take(&mut self.sent);
        for sent in all.iter_mut().filter(|sent| sent.path == path) {
            match sent.fate {
                Fate::InFlight => {
                    self.lose(sent);
                    sent.path = other;
                }
                Fate::Lost => sent.path = other,
                Fate::Arrived => {}
            }
        }
        self.sent = all;
        paths[path].collapse(config);
    }

    /// Sends what the windows allow (RFC 9260 §6.1). Lost chunks go first. Takes `sack` if
    /// it goes along with data to the path `sack_path`.
    pub(crate) fn transmit(
        &mut self,
        envelope: &Envelope<'_>,
        paths: &mut Paths,
        (sack, sack_path): (&mut Option<Sack>, usize),
        immediate: bool,
        ctx: &mut Ctx<'_>,
    ) {
        let config = envelope.config;
        let current = paths.current();
        for path in 0..paths.len() {
            if self.lost == 0 && (path != current || self.waiting.is_empty()) {
                continue;
            }
            let mut cursor = Cursor::default();
            for _ in 0..config.max_burst {
                let mut packet = envelope.packet();
                // A packet that starts within the window is filled up.
                let allowed = Allowed {
                    lost: paths[path].window.has_room_for_lost(),
                    new: paths[path].window.has_room() && path == current,
                };
                while let Some(next) = self.next_chunk(path, allowed, &mut cursor) {
                    let room = usize::from(config.max_packet) - packet.len();
                    let len = match next {
                        Next::Lost(position) => self.sent[position].part.len(),
                        Next::New => self.waiting[0].len(),
                    };
                    if packet.is_empty()
                        && path == sack_path
                        && let Some(first) = sack.take_if(|sack| {
                            Sack::encoded_len(sack.runs.len() + sack.duplicates.len()) + len <= room
                        })
                    {
                        packet.push(&Chunk::Sack(first));
                        continue; // Now there is less room.
                    }
                    if len > room {
                        break;
                    }
                    let is_earliest = next == Next::Lost(cursor.position) && !cursor.has_earlier;
                    let position = self.dispatch(next, path, paths, config, ctx);
                    let number = self.acknowledged().plus(position + 1).on_wire();
                    let part = &self.sent[position].part;
                    packet.push(&Chunk::Data(part.chunk(number, immediate)));

                    // RFC 9260 §6.3.2.
                    let path = &mut paths[path];
                    if path.retransmit_at.is_none() || is_earliest {
                        path.retransmit_at = Some(ctx.now.after(path.timeout()));
                    }
                }
                if packet.is_empty() {
                    break;
                }
                paths[path].window.end_packet();
                envelope.send(packet, &paths[path], ctx);
            }
        }
    }

    /// The next chunk that may go to a path now.
    fn next_chunk(&self, path: usize, allowed: Allowed, cursor: &mut Cursor) -> Option<Next> {
        if self.lost > 0 && allowed.lost {
            while let Some(sent) = self.sent.get(cursor.position) {
                if sent.path == path {
                    match sent.fate {
                        Fate::Lost => return Some(Next::Lost(cursor.position)),
                        Fate::InFlight => cursor.has_earlier = true,
                        Fate::Arrived => {}
                    }
                }
                cursor.position += 1;
            }
        }
        let first = self.waiting.front().filter(|_| allowed.new)?;
        // Without room at the peer, one chunk tests whether that is still so.
        let fits = first.payload.len() <= self.peer_window || self.in_flight == 0;
        fits.then_some(Next::New)
    }

    /// Notes that a chunk is sent now. Returns its position in `sent`.
    fn dispatch(
        &mut self,
        next: Next,
        path: usize,
        paths: &mut Paths,
        config: &Config,
        ctx: &mut Ctx<'_>,
    ) -> usize {
        let position = match next {
            Next::Lost(position) => {
                self.lost -= 1;
                self.sent[position].fate = Fate::InFlight;
                self.sent[position].source = paths[path].source;
                position
            }
            Next::New => {
                let part = self.waiting.pop_front().expect("there is a next one");
                self.sent.push_back(Sent {
                    part,
                    path,
                    source: paths[path].source,
                    fate: Fate::InFlight,
                    misses: 0,
                    repeated_fast: false,
                    repeated: false,
                });
                let timeout = paths[path].timeout();
                paths[path].window.wake(timeout, config, ctx.now);
                // One at a time, and never one that was repeated (RFC 9260 §6.3.1).
                let number = self.next;
                paths[path].measuring.get_or_insert((number, ctx.now));
                paths[path].postpone_heartbeat(config, ctx);
                self.next = number.next();
                self.sent.len() - 1
            }
        };
        let part = &self.sent[position].part;
        paths[path].window.add(part.len());
        self.in_flight += part.payload.len();
        self.peer_window = self.peer_window.saturating_sub(part.payload.len());
        position
    }
}

/// A chunk to send.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    /// The chunk at this position of `sent`.
    Lost(usize),
    /// The first of `waiting`.
    New,
}

/// What the window of a path lets out.
#[derive(Clone, Copy)]
struct Allowed {
    lost: bool,
    new: bool,
}

/// How far the search for lost chunks of a path came.
#[derive(Default)]
struct Cursor {
    position: usize,
    /// Whether the path has something on its way from before `position`.
    has_earlier: bool,
}

impl Part {
    fn chunk(&self, number: u32, immediate: bool) -> Data<'_> {
        Data {
            immediate,
            unordered: self.unordered,
            begins: self.begins,
            ends: self.ends,
            number,
            stream: self.stream,
            sequence: self.sequence,
            protocol: self.protocol,
            payload: &self.payload,
        }
    }
}
