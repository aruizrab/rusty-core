//! The events of a run, for whoever reads them later.

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::mem;

use prost::Message as _;
use rusty_core_dataset::{INTERFACES, KINDS, Row, Rows};
use rusty_core_node::{NodeId, Observer, RunEvent};
use rusty_core_playback::Playback;
use rusty_core_setup::{
    AnyNode, Event, Message, Simulation, TIMELINE, TIMELINE_NAME, Timer, antennas,
};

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
    rows: Rows,
    /// How many steps and nodes of the run have a name here.
    known: [usize; 2],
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
        let mut names = simulation.names.clone();
        // It can come later, and it is the first new node to be in an event.
        names.insert(TIMELINE, TIMELINE_NAME.to_owned());
        Self {
            rows: Rows::new(simulation.steps.clone(), antennas(run.scenario())),
            known: sizes(simulation),
            names,
            kept: VecDeque::new(),
            dropped: 0,
            octets: 0,
            max_octets,
            problem: None,
        }
    }

    /// Learns the names of what was added to the run.
    pub(crate) fn learn(&mut self, simulation: &Simulation) {
        let [steps, nodes] = mem::replace(&mut self.known, sizes(simulation));
        let new = simulation.steps.iter().skip(steps).cloned();
        self.rows.add_steps(new.collect());
        // Only for speed: there can be a hundred thousand names, and steps alone add none.
        if simulation.names.len() > nodes {
            self.names.clone_from(&simulation.names);
            self.names.insert(TIMELINE, TIMELINE_NAME.to_owned());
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

fn sizes(simulation: &Simulation) -> [usize; 2] {
    [simulation.steps.len(), simulation.names.len()]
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
            return;
        }
        // Nobody can read any, so they are only counted.
        if events.max_octets == 0 {
            events.dropped += 1;
            return;
        }
        match events.rows.next(event, &events.names) {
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
