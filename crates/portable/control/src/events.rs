//! The events of a run, for whoever reads them later.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io;

use prost::Message as _;
use rusty_core_dataset::{History, INTERFACES, KINDS, Known, News, Row, with_timeline};
use rusty_core_node::{NodeId, Observer, RunEvent};
use rusty_core_playback::Playback;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer};
use rusty_core_types::collections::BTreeMap;

use crate::words::Words;
use crate::{Code, Error, v1alpha1 as api};

/// The most events that one answer looks at, so that a filter that fits nothing does not keep
/// others waiting.
pub(crate) const MAX_SEEN: usize = 4096;
/// An answer is complete once its events have this many octets. Clients of gRPC refuse messages
/// of more than 4 MiB unless told otherwise, and no event is nearly as long.
const MAX_OCTETS: usize = 256 << 10;

/// The newest events of a run.
#[derive(Clone)]
pub(crate) struct Events {
    history: History,
    /// What of the run has a name here.
    known: Known,
    /// The names of the nodes of the run.
    names: BTreeMap<NodeId, String>,
    kept: VecDeque<api::Event>,
    /// How many there were before the first one that is kept.
    dropped: u64,
    /// The memory for those that are kept, roughly. In fact, it can be up to twice as much.
    octets: usize,
    max_octets: usize,
    /// An event that could not be turned into a row. Nothing is kept after it.
    problem: Option<String>,
}

impl Events {
    pub(crate) fn new(run: &Playback, max_octets: usize) -> Self {
        let simulation = run.simulation();
        Self {
            history: History::new(run.scenario(), simulation),
            known: Known::new(simulation),
            names: with_timeline(simulation.names.clone()),
            kept: VecDeque::new(),
            dropped: 0,
            octets: 0,
            max_octets,
            problem: None,
        }
    }

    /// Learns the names of what was added to the run, and tells what is new.
    pub(crate) fn learn(&mut self, simulation: &Simulation) -> Option<News> {
        let news = self.known.learn(simulation)?;
        self.history.learn(news.clone());
        self.names.extend(news.names.clone());
        Some(news)
    }

    /// What a recording has to know if it starts now.
    pub(crate) const fn history(&self) -> &History {
        &self.history
    }

    /// How much memory the events take that are kept. It counts them with the most that they can
    /// need, which is twice their octets.
    pub(crate) const fn memory(&self) -> u64 {
        2 * self.octets as u64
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

    /// Watches the run.
    pub(crate) const fn watch(&mut self) -> Watch<'_> {
        Watch(self)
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
pub(crate) struct Watch<'a>(&'a mut Events);

impl Observer<AnyNode> for Watch<'_> {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let Self(events) = self;
        if events.problem.is_some() {
            events.history.follow(event);
            return;
        }
        // Nobody can read any, so they are only counted.
        if events.max_octets == 0 {
            events.history.follow(event);
            events.dropped += 1;
            return;
        }
        match events.history.next(event, &events.names) {
            Ok(Some(row)) => {
                let row = row.into();
                events.keep(row);
            }
            Ok(None) => {}
            Err(error) => events.problem = Some(cannot_show(event, &error)),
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
pub(crate) struct Filter {
    kinds: Words,
    nodes: Words,
    interfaces: Words,
    names: Words,
}

impl Filter {
    pub(crate) fn new(filter: api::EventFilter) -> Result<Self, Error> {
        Ok(Self {
            kinds: Words::of("kind", filter.kinds, &KINDS)?,
            nodes: Words::new("name of a node", filter.nodes)?,
            interfaces: Words::of("interface", filter.interfaces, &INTERFACES)?,
            names: Words::new("name", filter.names)?,
        })
    }

    fn fits(&self, event: &api::Event) -> bool {
        self.kinds.have(Some(&event.kind))
            && (self.nodes.have(Some(&event.node)) || self.nodes.have(event.peer.as_deref()))
            && self.interfaces.have(event.interface.as_deref())
            && self.names.have(event.name.as_deref())
    }
}
