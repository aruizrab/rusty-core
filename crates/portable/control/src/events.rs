//! The events of a run, for whoever reads them later.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io;

use prost::Message as _;
use rusty_core_dataset::{
    Apparent, Appearance, History, INTERFACES, KINDS, Known, News, Row, apparent_data,
    with_timeline,
};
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

/// Kinds and interfaces of events in which only the scenario acts.
const ONLY_LABELED: [&str; 3] = ["fault", "step", "command"];

/// The newest events of a run.
#[derive(Clone)]
pub(crate) struct Events {
    history: History,
    /// What of the run has a name here.
    known: Known,
    /// The names of the nodes of the run.
    names: BTreeMap<NodeId, String>,
    kept: VecDeque<Kept>,
    /// Tells what the scenario does from what anybody can see.
    apparent: Apparent,
    /// How many there were before the first one that is kept.
    dropped: u64,
    /// The memory for those that are kept, roughly. In fact, it can be up to twice as much.
    octets: usize,
    max_octets: usize,
    /// An event that could not be turned into a row. Nothing is kept after it.
    problem: Option<String>,
}

/// Which events somebody gets to see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shows {
    /// Those that happen in the network, without a word on faults and misbehavior.
    Apparent,
    /// Also what the scenario does, and what goes back to its faults.
    Everything,
}

#[derive(Clone)]
struct Kept {
    event: api::Event,
    appearance: Appearance,
}

impl Kept {
    fn size(&self) -> usize {
        size_of::<Self>() + self.event.encoded_len()
    }
}

impl Events {
    pub(crate) fn new(run: &Playback, max_octets: usize) -> Self {
        let simulation = run.simulation();
        Self {
            history: History::new(run.scenario(), simulation),
            known: Known::new(simulation),
            names: with_timeline(simulation.names.clone()),
            kept: VecDeque::new(),
            apparent: Apparent::default(),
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
        for kept in self.kept.iter().skip(start).take(MAX_SEEN) {
            answer.cursor += 1;
            if let Some(event) = filter.show(kept) {
                octets += event.encoded_len();
                answer.events.push(event);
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

    fn keep(&mut self, kept: Kept) {
        self.octets += kept.size();
        self.kept.push_back(kept);
        while self.octets > self.max_octets
            && let Some(oldest) = self.kept.pop_front()
        {
            self.octets -= oldest.size();
            self.dropped += 1;
        }
    }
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
        let appearance = events.apparent.next(event);
        match events.history.next(event, &events.names) {
            Ok(Some(row)) => {
                let event = row.into();
                events.keep(Kept { event, appearance });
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
    shows: Shows,
    kinds: Words,
    nodes: Words,
    interfaces: Words,
    names: Words,
}

impl Filter {
    pub(crate) fn new(shows: Shows, filter: api::EventFilter) -> Result<Self, Error> {
        if shows == Shows::Apparent {
            for word in filter.kinds.iter().chain(&filter.interfaces) {
                if ONLY_LABELED.contains(&word.as_str()) {
                    let message = format!("only StreamLabeledEvents has events with `{word}`");
                    return Err(Error::invalid(message));
                }
            }
        }
        Ok(Self {
            shows,
            kinds: Words::of("kind", filter.kinds, &KINDS)?,
            nodes: Words::new("name of a node", filter.nodes)?,
            interfaces: Words::of("interface", filter.interfaces, &INTERFACES)?,
            names: Words::new("name", filter.names)?,
        })
    }

    /// The event as whoever has this filter sees it, if it fits.
    fn show(&self, Kept { event, appearance }: &Kept) -> Option<api::Event> {
        let cause = match (self.shows, *appearance) {
            (Shows::Everything, _) => return self.fits(event).then(|| event.clone()),
            (Shows::Apparent, Appearance::Hidden) => return None,
            (Shows::Apparent, Appearance::Visible { cause }) => cause,
        };
        let data = event.data.as_deref();
        self.fits(event).then(|| api::Event {
            cause,
            label: None,
            data: data.and_then(|data| apparent_data(&event.kind, data)),
            ..event.clone()
        })
    }

    fn fits(&self, event: &api::Event) -> bool {
        self.kinds.have(Some(&event.kind))
            && (self.nodes.have(Some(&event.node)) || self.nodes.have(event.peer.as_deref()))
            && self.interfaces.have(event.interface.as_deref())
            && self.names.have(event.name.as_deref())
    }
}
