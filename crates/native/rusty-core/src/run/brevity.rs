//! Prints what happens, but only so much in a second. What others send too much of could fill the
//! disk otherwise, if the output goes to a file or a journal.

use std::io::{self, Write};

use rusty_core_node::{NodeId, RunEvent, Time};
use rusty_core_setup::{Event, LiveCore, Message, Timer};
use rusty_core_types::collections::BTreeMap;

use super::randomness::System;
use crate::describe::{describe, is_described};
use crate::sim::{Printer, name};

/// How many lines in a second can be from each [`Source`].
const MOST: u64 = 100;
const SECOND: u64 = 1_000_000_000;

/// What a line is about.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    /// A function of the core.
    Function(NodeId),
    /// All connections of gNBs together.
    Gnbs,
    /// All who send packets of phones together. A stranger can use many addresses, and each is a
    /// node of its own.
    Senders,
    /// The connections of an interface.
    Interface(&'static str),
}

/// A [`Printer`] with a limit.
pub(super) struct Brief<'a, W> {
    printer: Printer<'a, W>,
    names: &'a BTreeMap<NodeId, String>,
    /// The current second.
    second: u64,
    /// The last time that anything was said about.
    now: Time,
    /// How many lines were printed in it, and how many were left out.
    counts: BTreeMap<Source, (u64, u64)>,
}

impl<'a, W: Write> Brief<'a, W> {
    pub(super) fn new(names: &'a BTreeMap<NodeId, String>, out: W) -> Self {
        Self {
            printer: Printer::new(names, &[], out),
            names,
            second: 0,
            now: Time::ZERO,
            counts: BTreeMap::new(),
        }
    }

    pub(super) fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.pass(event.time);
        if !is_described(&event.kind) {
            return;
        }
        let source = if self.names.contains_key(&event.node) {
            Source::Function(event.node)
        } else if LiveCore::<System>::n2_connection(event.node).is_some() {
            Source::Gnbs
        } else {
            Source::Senders
        };
        // With much traffic, most lines are not printed, and finding the words takes longer than
        // forwarding the packet.
        if self.has_room(source)
            && let Some(text) = describe(&event.kind, self.names, &[])
        {
            let name = name(self.names, event.node);
            self.printer.note(&name, &text, event.time);
        }
    }

    pub(super) fn note(&mut self, name: &'static str, text: &str, time: Time) {
        self.pass(time);
        if self.has_room(Source::Interface(name)) {
            self.printer.note(name, text, time);
        }
    }

    /// Counts a line, and says whether it may be printed.
    fn has_room(&mut self, source: Source) -> bool {
        let (printed, left_out) = self.counts.entry(source).or_default();
        let has_room = *printed < MOST;
        *(if has_room { printed } else { left_out }) += 1;
        has_room
    }

    /// Says how much was left out, once the second is over.
    pub(super) fn pass(&mut self, now: Time) {
        self.now = now;
        let second = now.as_nanos() / SECOND;
        if second != self.second {
            self.second = second;
            self.say_what_is_missing();
        }
    }

    fn say_what_is_missing(&mut self) {
        for (source, (_, left_out)) in std::mem::take(&mut self.counts) {
            if left_out > 0 {
                let name = match source {
                    Source::Function(node) => name(self.names, node),
                    Source::Gnbs => "gNBs on N2".to_owned(),
                    Source::Senders => "senders on N3".to_owned(),
                    Source::Interface(name) => name.to_owned(),
                };
                let text = format!("{left_out} more lines in one second, which are not printed");
                self.printer.note(&name, &text, self.now);
            }
        }
    }

    /// Prints what is left to say, because nothing follows.
    pub(super) fn finish(mut self) -> io::Result<()> {
        self.say_what_is_missing();
        self.flush()
    }

    pub(super) fn flush(&mut self) -> io::Result<()> {
        self.printer.flush()
    }
}
