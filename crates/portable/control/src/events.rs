//! The events of a run, for whoever reads them later.

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::io;

use prost::Message as _;
use rusty_core_dataset::{INTERFACES, KINDS, Row, Rows};
use rusty_core_node::{NodeId, Observer, RunEvent};
use rusty_core_setup::{AnyNode, Event, Message, Timer};

use crate::{Code, Error, v1alpha1 as api};

/// The most events that one answer looks at, so that a filter that fits nothing does not keep
/// others waiting.
const MAX_SEEN: usize = 4096;
/// An answer is complete once its events have this many octets. Clients of gRPC refuse messages
/// of more than 4 MiB unless told otherwise, and no event is nearly as long.
const MAX_OCTETS: usize = 256 << 10;

/// The newest events of a run.
pub(crate) struct Events {
    rows: Rows,
    kept: VecDeque<api::Event>,
    /// How many there were before the first one that is kept.
    dropped: u64,
    /// The memory for those that are kept, roughly.
    octets: usize,
    max_octets: usize,
    /// An event that could not be turned into a row. Nothing is kept after it.
    problem: Option<String>,
}

impl Events {
    pub(crate) const fn new(faults: Vec<String>, max_octets: usize) -> Self {
        Self {
            rows: Rows::new(faults),
            kept: VecDeque::new(),
            dropped: 0,
            octets: 0,
            max_octets,
            problem: None,
        }
    }

    /// How many events there were so far.
    pub(crate) fn count(&self) -> u64 {
        self.dropped + self.kept.len() as u64
    }

    /// What there is after a cursor, or nothing if there is no newer event.
    pub(crate) fn read(
        &self,
        cursor: u64,
        filter: &Filter,
    ) -> Result<Option<api::StreamEventsResponse>, Error> {
        let dropped = self.dropped.saturating_sub(cursor);
        let mut answer = api::StreamEventsResponse {
            events: Vec::new(),
            cursor: cursor + dropped,
            dropped,
        };
        let start = usize::try_from(answer.cursor - self.dropped).unwrap_or(usize::MAX);
        let mut octets = 0;
        for event in self.kept.iter().skip(start).take(MAX_SEEN) {
            answer.cursor += 1;
            if filter.fits(event) {
                octets += event.encoded_len();
                answer.events.push(event.clone());
                if octets >= MAX_OCTETS {
                    break;
                }
            }
        }
        if answer.cursor > cursor {
            return Ok(Some(answer));
        }
        match &self.problem {
            Some(problem) => Err(Error::new(Code::Internal, problem.clone())),
            None => Ok(None),
        }
    }

    /// Watches a run whose nodes have these names.
    pub(crate) const fn watch<'a>(&'a mut self, names: &'a BTreeMap<NodeId, String>) -> Watch<'a> {
        Watch {
            events: self,
            names,
        }
    }

    fn keep(&mut self, event: api::Event) {
        self.octets += size(&event);
        self.kept.push_back(event);
        while self.octets > self.max_octets
            && let Some(oldest) = self.kept.pop_front()
        {
            self.octets -= size(&oldest);
            self.dropped += 1;
        }
    }
}

fn size(event: &api::Event) -> usize {
    size_of::<api::Event>() + event.encoded_len()
}

/// Keeps what happens in a run.
pub(crate) struct Watch<'a> {
    events: &'a mut Events,
    names: &'a BTreeMap<NodeId, String>,
}

impl Observer<AnyNode> for Watch<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if self.events.problem.is_some() {
            return;
        }
        match self.events.rows.next(event, self.names) {
            Ok(row) => self.events.keep(row.into()),
            Err(error) => self.events.problem = Some(cannot_show(event, &error)),
        }
    }
}

fn cannot_show(event: &RunEvent<'_, Message, Timer, Event>, error: &io::Error) -> String {
    let number = event.id.as_u64();
    format!("event {number} cannot be shown, and none after it: {error}")
}

impl From<Row<'_>> for api::Event {
    fn from(row: Row<'_>) -> Self {
        Self {
            id: row.id,
            cause: row.cause,
            label: row.label,
            time_ns: row.time_ns,
            node: row.node.into_owned(),
            kind: row.kind.to_owned(),
            peer: row.peer.map(Cow::into_owned),
            timer: row.timer,
            expires_ns: row.expires_ns,
            interface: row.content.interface.map(ToOwned::to_owned),
            name: row.content.name.map(Cow::into_owned),
            octets: row.content.octets,
            data: row.content.data,
        }
    }
}

/// Which events somebody wants.
#[derive(Clone, Debug)]
pub(crate) struct Filter(api::EventFilter);

impl Filter {
    /// Refuses what no event can have, which is a mistake that would otherwise look like silence.
    pub(crate) fn new(filter: api::EventFilter) -> Result<Self, Error> {
        check("kind", &filter.kinds, &KINDS)?;
        check("interface", &filter.interfaces, &INTERFACES)?;
        Ok(Self(filter))
    }

    fn fits(&self, event: &api::Event) -> bool {
        let Self(api::EventFilter {
            kinds,
            nodes,
            interfaces,
            names,
        }) = self;
        let has = |wanted: &[String], value: Option<&String>| {
            wanted.is_empty() || value.is_some_and(|value| wanted.contains(value))
        };
        has(kinds, Some(&event.kind))
            && (has(nodes, Some(&event.node)) || has(nodes, event.peer.as_ref()))
            && has(interfaces, event.interface.as_ref())
            && has(names, event.name.as_ref())
    }
}

fn check(what: &str, wanted: &[String], known: &[&str]) -> Result<(), Error> {
    let unknown = wanted.iter().find(|value| !known.contains(&value.as_str()));
    match unknown {
        Some(value) => {
            let known = known.join(", ");
            let message = format!("there is no {what} {value:?}, only {known}");
            Err(Error::invalid(message))
        }
        None => Ok(()),
    }
}
