//! Prints what happens, but only so much in a second. What others send too much of could fill the
//! disk otherwise, if the output goes to a file or a journal.

use std::collections::BTreeMap;
use std::io::{self, Write};

use rusty_core_node::{NodeId, RunEvent, Time};
use rusty_core_setup::{Event, Message, Timer};

use crate::sim::{Printer, name};

/// How many lines in a second can be from each [`Source`].
const MOST: u64 = 100;
const SECOND: u64 = 1_000_000_000;

/// What a line is about.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source {
    /// A function of the core.
    Function(NodeId),
    /// All others together. A stranger can use many addresses, and each is a node of its own.
    Outside,
    /// The connections of an interface.
    Interface(&'static str),
}

/// A [`Printer`] with a limit.
pub(super) struct Brief<'a, W> {
    printer: Printer<'a, W>,
    names: &'a BTreeMap<NodeId, String>,
    /// The current second.
    second: u64,
    /// How many lines were printed in it, and how many events came after the last one.
    counts: BTreeMap<Source, (u64, u64)>,
}

impl<'a, W: Write> Brief<'a, W> {
    pub(super) fn new(names: &'a BTreeMap<NodeId, String>, out: W) -> Self {
        Self {
            printer: Printer::new(names, &[], out),
            names,
            second: 0,
            counts: BTreeMap::new(),
        }
    }

    pub(super) fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.pass(event.time);
        let source = if self.names.contains_key(&event.node) {
            Source::Function(event.node)
        } else {
            Source::Outside
        };
        self.count(source, |printer| printer.print(event));
    }

    pub(super) fn note(&mut self, name: &'static str, text: &str, time: Time) {
        self.pass(time);
        self.count(Source::Interface(name), |printer| {
            printer.note(name, text, time);
            true
        });
    }

    /// `print` says whether it printed something.
    fn count(&mut self, source: Source, print: impl FnOnce(&mut Printer<'a, W>) -> bool) {
        let (printed, left_out) = self.counts.entry(source).or_default();
        if *printed == MOST {
            *left_out += 1;
        } else if print(&mut self.printer) {
            *printed += 1;
        }
    }

    /// Says how much was left out, once the second is over.
    pub(super) fn pass(&mut self, now: Time) {
        let second = now.as_nanos() / SECOND;
        if second == self.second {
            return;
        }
        self.second = second;
        for (source, (_, left_out)) in std::mem::take(&mut self.counts) {
            if left_out > 0 {
                let name = match source {
                    Source::Function(node) => name(self.names, node),
                    Source::Outside => "outside".to_owned(),
                    Source::Interface(name) => name.to_owned(),
                };
                let text = format!("{left_out} more events in one second, which are not printed");
                self.printer.note(&name, &text, now);
            }
        }
    }

    pub(super) fn flush(&mut self) -> io::Result<()> {
        self.printer.flush()
    }
}
