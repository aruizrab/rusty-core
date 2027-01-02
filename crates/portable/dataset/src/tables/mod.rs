//! The event tables: one row for each event of a run.
//!
//! `docs/datasets.md` describes the columns. Each format has the same rows.

mod apparent;
mod flows;
mod held;
mod jsonl;
mod labels;
mod open;
pub(crate) mod parquet;
mod phones;
mod variant;

use std::borrow::Cow;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::mem;
use std::time::Duration;

use rusty_core_codec::{
    gtpu,
    nas::{self, Pdu},
    ngap,
    pfcp::{self, delivery::Datagram},
    rate::Way,
    traffic::{Amount, Example, IpPacket, TunnelDatagram},
    xnap,
};
use rusty_core_gnb::{self as gnb, Downlink, Uplink};
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observed, RunEvent};
use rusty_core_scenario::{Member, NamedStep, TableFormat};
use rusty_core_setup::{Change, Event, Limit, LimitEvent, Measured, Message, Part, Places, Timer};
use rusty_core_types::{
    Qfi, Snssai,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_ue as ue;
use rusty_core_upf as upf;
use serde::Serialize;
use serde_json::{Map, Value, json};

pub use self::apparent::{Apparent, Appearance, apparent_data};
use self::{
    flows::FlowNames,
    held::{Held, Place},
    jsonl::Lines,
    labels::Labels,
    parquet::ParquetTable,
};
use crate::node_name;
use crate::private::{Names, Privacy};
use crate::sctp::Stream;

/// Version of the columns and of what they mean. What is in `name` and `data` follows
/// the types of the program and is not covered.
pub(crate) const SCHEMA: u32 = 2;

/// Everything that [`Row::kind`] can be.
pub const KINDS: [&str; 12] = [
    "started",
    "sent",
    "received",
    "lost",
    "timer_set",
    "timer_cancelled",
    "timer_expired",
    "reported",
    "fault",
    "step",
    "measured",
    "limit",
];

/// Everything that [`Content::interface`] can be.
pub const INTERFACES: [&str; 17] = [
    "n1", "radio", "n2", "n3", "n4", "n6", "n9", "xn", "namf", "nausf", "neir", "nnsacf", "nnssf",
    "npcf", "nsmf", "nudm", "command",
];

/// One event, without keys. A field that does not apply is absent. `docs/datasets.md` says what
/// each one means, under its name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(missing_docs, reason = "they are the columns of the event tables")]
pub struct Row<'a> {
    pub id: u64,
    pub cause: Option<u64>,
    pub label: Option<u64>,
    pub time_ns: u64,
    pub node: Cow<'a, str>,
    pub kind: &'static str,
    pub peer: Option<Cow<'a, str>>,
    pub timer: Option<u64>,
    pub expires_ns: Option<u64>,
    /// What was sent, set or reported.
    pub content: Content,
}

/// What was sent, set or reported.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(missing_docs, reason = "they are the columns of the event tables")]
pub struct Content {
    pub interface: Option<&'static str>,
    /// If borrowed, a word of ours, without anything that JSON escapes.
    pub name: Option<Cow<'static, str>>,
    pub octets: Option<Vec<u8>>,
    /// JSON.
    pub data: Option<String>,
}

/// The table of phones in one format. It stays open, because phones can come during the run.
pub(crate) struct PhoneTable<W: Write + Send> {
    file: PhoneFile<W>,
    rows: u64,
}

enum PhoneFile<W: Write + Send> {
    Jsonl(jsonl::PhoneLines<W>),
    Parquet(parquet::PhoneGroups<W>),
}

impl<W: Write + Send> PhoneTable<W> {
    pub(crate) fn new(format: TableFormat, out: W) -> io::Result<Self> {
        let file = match format {
            TableFormat::Jsonl => PhoneFile::Jsonl(jsonl::PhoneLines::new(out)),
            TableFormat::Parquet => PhoneFile::Parquet(parquet::PhoneGroups::new(out)?),
        };
        Ok(Self { file, rows: 0 })
    }

    pub(crate) fn add<'a>(&mut self, phones: impl Iterator<Item = Member<'a>>) -> io::Result<()> {
        let written = &mut self.rows;
        let rows = phones.map(phones::row).inspect(|_| *written += 1);
        match &mut self.file {
            PhoneFile::Jsonl(file) => file.add(rows),
            PhoneFile::Parquet(file) => file.add(rows),
        }
    }

    /// How many phones it has.
    pub(crate) const fn rows(&self) -> u64 {
        self.rows
    }

    pub(crate) fn finish(self) -> io::Result<W> {
        match self.file {
            PhoneFile::Jsonl(file) => Ok(file.finish()),
            PhoneFile::Parquet(file) => file.finish(),
        }
    }
}

/// What a node sent, without what must not be recorded.
pub(crate) struct Sent {
    pub message: Message,
    /// What it says, if it is on N2 or Xn and can be read.
    says: Option<ngap::Kind>,
}

/// Packets that were dropped because a phone may not use more.
struct AboveRate<'a> {
    way: Way,
    /// The slice of their data session.
    slice: Option<Snssai>,
    /// Their data session, as the node numbers it.
    session: u64,
    /// The phone, if the node knows which one it is.
    phone: Option<NodeId>,
    amount: Amount,
    rate: DroppedBy<'a>,
}

/// What a phone may use, if more than that is dropped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DroppedBy<'a> {
    /// The rate of all its data sessions together.
    Phone,
    /// The rate of one of them.
    Session,
    /// The rate of all its data sessions in the slice.
    Slice,
    /// The rate of their flow alone, which has this number in the data session, and this name if somebody said it.
    Flow(Qfi, Option<&'a str>),
    /// The data that its contract includes.
    IncludedData,
}

impl<'a> AboveRate<'a> {
    fn new(event: &Event, places: &Places, names: &'a FlowNames) -> Option<Self> {
        Some(match *event {
            Event::Upf(upf::Event::AboveRate {
                session,
                phone,
                way,
                flow,
                amount,
            }) => Self {
                way,
                slice: phone.and_then(|phone| places.slice_of(phone)),
                session: session.0,
                phone: None,
                amount,
                rate: flow.map_or(DroppedBy::Session, |flow| {
                    let name = phone.and_then(|phone| names.at(phone, flow));
                    DroppedBy::Flow(flow, name)
                }),
            },
            Event::Upf(upf::Event::Stopped {
                session,
                phone,
                way,
                amount,
            }) => Self {
                way,
                slice: phone.and_then(|phone| places.slice_of(phone)),
                session: session.0,
                phone: None,
                amount,
                rate: DroppedBy::IncludedData,
            },
            Event::Gnb(gnb::Event::AboveRate {
                phone,
                session,
                slice,
                way,
                rate,
                amount,
            }) => Self {
                way,
                slice,
                session: session.get().into(),
                phone: Some(phone),
                amount,
                rate: match rate {
                    gnb::Rate::Phone => DroppedBy::Phone,
                    gnb::Rate::Sessions => DroppedBy::Session,
                    gnb::Rate::Slice => DroppedBy::Slice,
                    gnb::Rate::Flow(flow) => DroppedBy::Flow(flow, names.of(phone, session, flow)),
                },
            },
            Event::Phone(ue::Event::AboveRate {
                session,
                slice,
                amount,
            }) => Self {
                way: Way::Uplink,
                slice,
                session: session.get().into(),
                phone: None,
                amount,
                rate: DroppedBy::Session,
            },
            _ => return None,
        })
    }

    /// The rate, if it is one.
    const fn place(&self) -> Option<Place<'a>> {
        Some(match self.rate {
            DroppedBy::Phone => Place::PhoneRate(self.way),
            DroppedBy::Slice => Place::SliceRate,
            DroppedBy::Session => Place::SessionRate(self.way, self.slice),
            DroppedBy::Flow(_, name) => Place::FlowRate(name, self.slice),
            DroppedBy::IncludedData => return None,
        })
    }
}

/// The limit that an event is about, if there is one.
fn place_of<'a>(
    event: &RunEvent<'_, Message, Timer, Event>,
    places: &Places,
    flows: &'a FlowNames,
) -> Option<Place<'a>> {
    match &event.kind {
        EventKind::Reported(Event::Limit(limit)) => {
            Some(Place::Between(limit.limit(), event.node, limit.peer()))
        }
        EventKind::Reported(Event::Gnb(
            gnb::Event::Full | gnb::Event::Refused | gnb::Event::Free,
        )) => Some(Place::Phones(event.node)),
        EventKind::Reported(report) => {
            AboveRate::new(report, places, flows).and_then(|dropped| dropped.place())
        }
        _ => None,
    }
}

/// The interface and the name of a message.
type Called = (Option<&'static str>, Option<Cow<'static, str>>);

/// Turns the events of a run into rows. It has to see all of them, from the start and in order,
/// because rows say what earlier events led to them.
#[derive(Clone)]
pub struct Rows {
    /// The steps of the scenario. Events have the place in this list.
    steps: Vec<NamedStep>,
    places: Places,
    flows: FlowNames,
    labels: Labels,
    /// What messages under way are called, by the event of sending them. To find out again
    /// when they arrive takes longer than all the rest of that row.
    under_way: BTreeMap<EventId, Called>,
    /// How long messages waited at limits, in nanoseconds, and which part of a burst it was, by the event
    /// that causes their arrival. In the order of these events, and the parts of each limit in the order in which they
    /// arrive.
    limited: VecDeque<(EventId, Turn)>,
    /// The steps that change limits now.
    held: Held,
}

/// What a limit did to something that waited there, or to a part of it.
#[derive(Clone)]
struct Turn {
    limit: Limit,
    /// How long it waited, in nanoseconds.
    waited: u64,
    /// What it is if it is a part.
    part: Option<Example>,
    /// Whether more parts are to come.
    more: bool,
    /// The numbers of the steps that held for the limit.
    steps: Vec<usize>,
}

/// What limits did to a message that arrives.
#[derive(Default)]
struct Limited {
    /// How long it waited, in nanoseconds.
    waited: Map<String, Value>,
    /// What arrives, if it is only a part.
    part: Option<Example>,
    /// The numbers of the steps that held for limits where it waited.
    steps: BTreeSet<usize>,
}

impl Rows {
    /// `steps` has those of the scenario, each at the place of its number, and `places` what else
    /// the scenario says.
    #[must_use]
    pub fn new(steps: Vec<NamedStep>, places: Places) -> Self {
        let mut rows = Self {
            steps: Vec::new(),
            places,
            flows: FlowNames::default(),
            labels: Labels::default(),
            under_way: BTreeMap::new(),
            limited: VecDeque::new(),
            held: Held::default(),
        };
        rows.add_steps(steps);
        rows
    }

    /// Steps that were added to the run, whose numbers come after those of the others.
    pub fn add_steps(&mut self, steps: Vec<NamedStep>) {
        self.labels.learn(&steps);
        self.held.learn(&steps, self.steps.len());
        self.steps.extend(steps);
    }

    /// Follows the next event without its row. What of it arrives later has to be read again then.
    /// `names` says what the nodes are called.
    pub(crate) fn follow(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        names: &BTreeMap<NodeId, String>,
    ) {
        if self.has_waited(event, names) {
            self.labels.next(event, &self.steps, None);
        } else {
            self.limited(event);
            self.label(event, names);
        }
    }

    /// Forgets the names of what is under way, which are found out again when it arrives.
    pub(crate) fn forget_names(&mut self) {
        self.under_way.clear();
    }

    /// The row of the next event, or `None` if it is told in the row of a later one. `names` says
    /// what to call the nodes.
    ///
    /// # Errors
    ///
    /// If something in the event has no form in JSON, which is a mistake in this program.
    pub fn next<'a>(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        names: &'a BTreeMap<NodeId, String>,
    ) -> io::Result<Option<Row<'a>>> {
        let mut row = Row::default();
        let is_told = self.fill(&mut row, event, None, names)?;
        Ok(is_told.then_some(row))
    }

    /// Fills an empty row, or returns `false` if the event is told in the row of a later one. A row is
    /// large, and to hand it on by value would take a good part of the time that it takes.
    ///
    /// `sent` is what a node sent, without what must not be recorded, if the event is that and
    /// somebody has it already.
    fn fill<'a>(
        &mut self,
        row: &mut Row<'a>,
        event: &RunEvent<'_, Message, Timer, Event>,
        sent: Option<&mut Sent>,
        names: &'a BTreeMap<NodeId, String>,
    ) -> io::Result<bool> {
        if self.has_waited(event, names) {
            // They count the parts that are under way.
            self.labels.next(event, &self.steps, None);
            return Ok(false);
        }
        let known = self.called(event);
        row.fill(event, sent, known, names, self)?;
        if let Some(Limited {
            waited,
            part,
            steps,
        }) = self.limited(event)
        {
            let waited = (!waited.is_empty()).then_some(waited);
            let waited = waited.map_or(Value::Null, Value::Object);
            row.content.data = present([
                ("waited", waited),
                ("steps", self.names_of(steps)),
                ("stands_for", json!(part)),
            ])?;
        }
        let (label, is_of_limit) = self.label(event, names);
        row.label = label.filter(|_| row.cause.is_some() || is_of_limit);
        if matches!(event.kind, EventKind::Sent { .. }) {
            let called = (row.content.interface, row.content.name.clone());
            self.under_way.insert(event.id, called);
        }
        Ok(true)
    }

    /// Remembers that a message waited at a limit, if the event says that, for the row of its arrival.
    fn has_waited(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        names: &BTreeMap<NodeId, String>,
    ) -> bool {
        let EventKind::Reported(Event::Limit(LimitEvent::Waited {
            limit,
            nanos,
            part,
            more,
            ..
        })) = event.kind
        else {
            return false;
        };
        let Some(cause) = event.cause else {
            return false;
        };
        let steps = place_of(event, &self.places, &self.flows)
            .map(|place| self.held.at(place, &self.steps, names));
        let turn = Turn {
            limit: *limit,
            waited: *nanos,
            part: *part,
            more: *more,
            steps: steps.unwrap_or_default(),
        };
        self.add_turn(cause, turn);
        true
    }

    /// The label of an event, and whether it comes from a step that holds for its limit.
    fn label(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        names: &BTreeMap<NodeId, String>,
    ) -> (Option<u64>, bool) {
        self.held.follow(event);
        self.flows.follow(event);
        let returned = matches!(
            event.kind,
            EventKind::Reported(Event::Limit(LimitEvent::Returned { .. }))
        );
        let place = place_of(event, &self.places, &self.flows).filter(|_| !returned);
        let of_limit = place.and_then(|place| self.held.label(place, &self.steps, names));
        let label = self.labels.next(event, &self.steps, of_limit);
        (label, of_limit.is_some())
    }

    /// The names of these steps, or null if there are none.
    fn names_of(&self, steps: impl IntoIterator<Item = usize>) -> Value {
        let steps = steps.into_iter().filter_map(|step| self.steps.get(step));
        let names: Vec<_> = steps.map(|step| &step.name).collect();
        if names.is_empty() {
            Value::Null
        } else {
            json!(names)
        }
    }

    /// The names of the steps that hold for the limit of this event.
    fn steps_at(
        &self,
        event: &RunEvent<'_, Message, Timer, Event>,
        names: &BTreeMap<NodeId, String>,
    ) -> Value {
        let place = place_of(event, &self.places, &self.flows)
            .map(|place| self.held.at(place, &self.steps, names));
        self.names_of(place.unwrap_or_default())
    }

    /// What limits did to a message, if it arrives with this event.
    fn limited(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> Option<Limited> {
        match &event.kind {
            EventKind::Input(Input::Message { message, .. })
            | EventKind::Lost(Input::Message { message, .. }) => {
                let mut limited = self.limited_by(event.cause?)?;
                // A function may have sent a part of a link on as a whole, but faster or slower.
                if let (Some(part), Some(now)) =
                    (&mut limited.part, stands_for(message.with_keys()))
                {
                    part.over_ns = now.over_ns;
                }
                Some(limited)
            }
            EventKind::Fault {
                effect:
                    FaultEffect::LostUnderWay {
                        message, request, ..
                    },
                ..
            } => {
                // What still waited at the first limit has no such entry, but parts before it can have some.
                self.lose(*request, stands_for(message.with_keys()));
                None
            }
            // What comes from a link may find no room in a UPF.
            EventKind::Reported(Event::Limit(LimitEvent::Dropped {
                amount,
                before,
                rest,
                ..
            })) => {
                let packets = amount.packets;
                let lost = Example {
                    before: u32::try_from(*before).unwrap_or(u32::MAX),
                    ..Example::from(*amount)
                };
                let lost = (rest.is_some() || *before > 0 || packets > 1).then_some(lost);
                for mut turn in self.lose(event.cause?, lost) {
                    let Some(rest) = rest else { continue };
                    // The rest goes on with this event as its cause.
                    if let Some(part) = &mut turn.part {
                        part.amount = *rest;
                    }
                    self.add_turn(event.id, turn);
                }
                None
            }
            _ => None,
        }
    }

    /// Remembers what a limit did until the message arrives that has this cause.
    fn add_turn(&mut self, cause: EventId, turn: Turn) {
        let end = self.limited.partition_point(|(other, _)| *other <= cause);
        self.limited.insert(end, (cause, turn));
    }

    /// Forgets what limits did to something that never arrives, and returns it.
    fn lose(&mut self, cause: EventId, lost: Option<Example>) -> Vec<Turn> {
        let next = self.next_turns(cause, lost);
        let turns = next.into_iter().rev();
        turns
            .filter_map(|at| Some(self.limited.remove(at)?.1))
            .collect()
    }

    /// Takes what limits did to the next message with this cause. Parts arrive in their order.
    fn limited_by(&mut self, cause: EventId) -> Option<Limited> {
        let next = self.next_turns(cause, None);
        if next.is_empty() {
            return None;
        }
        // What a function does comes right before this. If it had only a part of what came to it, the others need the
        // rest of what is known.
        let is_in_function = |limit| matches!(limit, Limit::Function | Limit::UserPlane);
        let has_more = next.iter().any(|&at| {
            let (_, turn) = &self.limited[at];
            is_in_function(turn.limit) && turn.more
        });
        let mut limited = Limited::default();
        for at in next.into_iter().rev() {
            let turn = if has_more && !is_in_function(self.limited[at].1.limit) {
                self.limited[at].1.clone()
            } else {
                self.limited.remove(at)?.1
            };
            limited.part = limited.part.or(turn.part);
            // The first part of a burst does not wait.
            if turn.waited > 0 {
                let limit = format!("{:?}", turn.limit);
                limited.waited.insert(limit, turn.waited.into());
                limited.steps.extend(turn.steps);
            }
        }
        Some(limited)
    }

    /// Where the first turn at each limit is that a message with this cause had, or this part of it if there is one.
    fn next_turns(&self, cause: EventId, part: Option<Example>) -> Vec<usize> {
        let first = self.limited.partition_point(|(other, _)| *other < cause);
        let turns = self.limited.range(first..).zip(first..);
        let mut next = Vec::<usize>::new();
        for ((_, turn), at) in turns.take_while(|((other, _), _)| *other == cause) {
            let is_new = |&other: &usize| self.limited[other].1.limit != turn.limit;
            if overlap(turn.part, part) && next.iter().all(is_new) {
                next.push(at);
            }
        }
        next
    }

    /// What the message is called that ends its way with this event.
    ///
    /// A message that a fault struck counts as unknown from then on, because it may have
    /// changed.
    fn called(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> Option<Called> {
        let sent = match &event.kind {
            EventKind::Input(Input::Message { .. })
            | EventKind::Lost(Input::Message { .. })
            | EventKind::Fault {
                effect:
                    FaultEffect::Dropped
                    | FaultEffect::Delayed { .. }
                    | FaultEffect::Changed(_)
                    | FaultEffect::Duplicated { .. },
                ..
            }
            | EventKind::Reported(Event::Limit(
                LimitEvent::Dropped { .. } | LimitEvent::SentAgain { .. },
            )) => event.cause?,
            EventKind::Fault {
                effect: FaultEffect::LostUnderWay { request, .. },
                ..
            } => *request,
            _ => return None,
        };
        self.under_way.remove(&sent)
    }
}

/// Knows which messages a [`Recorder`](crate::Recorder) reads, for somebody who copies events to give
/// them to it later. Has to see all events that it gets, in their order.
///
/// A message is in the row of its sending. The row of its arrival only has its name, which [`Rows`]
/// remembers, so nobody has to copy it twice.
#[derive(Default)]
pub struct Needed {
    /// The last event that is missing.
    missing: Option<EventId>,
    /// Whether a fault struck, which can change a message on its way.
    has_faults: bool,
    /// The events that cause arrivals although limits did something to the message, and how many more parts of it are
    /// under way than one. Only the first part of a message finds the name that was remembered.
    limited: BTreeMap<EventId, u32>,
}

impl Needed {
    /// Whether the recorder reads the message of this event. If not, any other can take its place.
    pub fn message(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> bool {
        match event.kind {
            // Nobody sends it, so there is no row that has its name.
            EventKind::Input(Input::Message { message, .. })
                if matches!(message.with_keys(), Message::Overloaded(_)) =>
            {
                true
            }
            EventKind::Input(Input::Message { .. }) | EventKind::Lost(Input::Message { .. }) => {
                let was_limited = event.cause.is_some_and(|cause| self.has_come(cause));
                self.has_faults || event.cause <= self.missing || was_limited
            }
            EventKind::Reported(Event::Limit(limit)) => {
                self.learn(event.id, event.cause, limit);
                true
            }
            EventKind::Fault { .. } => {
                self.has_faults = true;
                true
            }
            _ => true,
        }
    }

    fn learn(&mut self, id: EventId, cause: Option<EventId>, limit: &LimitEvent) {
        match limit {
            LimitEvent::Waited { more: true, .. } => {
                if let Some(cause) = cause {
                    *self.limited.entry(cause).or_default() += 1;
                }
            }
            LimitEvent::Dropped { rest: Some(_), .. }
            | LimitEvent::SentAgain { .. }
            | LimitEvent::Returned { .. } => _ = self.limited.insert(id, 0),
            LimitEvent::Dropped { rest: None, .. }
            | LimitEvent::Waited { .. }
            | LimitEvent::Full { .. }
            | LimitEvent::Free { .. } => {}
        }
    }

    /// A message with this cause arrives, or a part of it. The answer is whether a limit did something to it.
    fn has_come(&mut self, cause: EventId) -> bool {
        match self.limited.get_mut(&cause) {
            Some(0) => _ = self.limited.remove(&cause),
            Some(parts) => *parts -= 1,
            None => return false,
        }
        true
    }

    /// Events up to this one are missing, so nobody knows what was sent in them.
    pub const fn missed(&mut self, last: EventId) {
        self.missing = Some(last);
    }
}

/// Whether two parts of a burst have a packet in common. What is no part is all of it.
fn overlap(one: Option<Example>, other: Option<Example>) -> bool {
    let (Some(one), Some(other)) = (one, other) else {
        return true;
    };
    let end = |part: Example| u64::from(part.before).saturating_add(part.amount.packets);
    u64::from(one.before) < end(other) && u64::from(other.before) < end(one)
}

/// The packets that a message stands for.
const fn stands_for(message: &Message) -> Option<Example> {
    match message {
        Message::Uplink(Uplink::Data { packet, .. })
        | Message::Downlink(Downlink::Data { packet, .. })
        | Message::N6(packet) => packet.stands_for,
        Message::N3(datagram) | Message::N9(datagram) | Message::XnU(datagram) => {
            datagram.stands_for
        }
        _ => None,
    }
}

/// The files with the events, in each format that is wanted.
pub(crate) struct Tables<W: Write + Send> {
    rows: Rows,
    jsonl: Option<Lines<W>>,
    parquet: Option<ParquetTable<W>>,
}

impl<W: Write + Send> Tables<W> {
    pub(crate) fn new(rows: Rows, jsonl: Option<W>, parquet: Option<W>) -> io::Result<Self> {
        let parquet = parquet.map(ParquetTable::new).transpose()?;
        Ok(Self {
            rows,
            jsonl: jsonl.map(Lines::new),
            parquet,
        })
    }

    /// Goes on with what somebody else has followed. Nothing may be in the files yet.
    pub(crate) fn go_on_from(&mut self, rows: Rows) {
        self.rows = rows;
        self.missed();
    }

    /// As [`Rows::add_steps`].
    pub(crate) fn add_steps(&mut self, steps: Vec<NamedStep>) {
        self.rows.add_steps(steps);
    }

    /// `sent` is what a node sent, without what must not be recorded, if the event is that.
    /// `identities` replaces those outside of octets.
    pub(crate) fn add(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        sent: Option<&mut Sent>,
        names: &BTreeMap<NodeId, String>,
        identities: Option<&mut Names>,
    ) -> io::Result<Option<&'static str>> {
        let mut row = Row::default();
        if !self.rows.fill(&mut row, event, sent, names)? {
            return Ok(None);
        }
        if let (Some(identities), Some(data)) = (identities, &mut row.content.data) {
            *data = identities.replace_in(data);
        }
        if let Some(jsonl) = &mut self.jsonl {
            jsonl.add(&row)?;
        }
        if let Some(parquet) = &mut self.parquet {
            parquet.add(&row)?;
        }
        Ok(row.content.interface)
    }

    /// Events are missing. Messages under way may have arrived in them, and must not be remembered
    /// forever. The names of the others are found out again when they arrive.
    pub(crate) fn missed(&mut self) {
        self.rows.forget_names();
    }

    /// How many octets the files get only at the end, besides rows that wait.
    pub(crate) fn waiting(&self) -> u64 {
        self.parquet.as_ref().map_or(0, ParquetTable::end)
    }

    /// Completes the files, and returns the one with JSONL first.
    pub(crate) fn finish(self) -> io::Result<(Option<W>, Option<W>)> {
        let jsonl = self.jsonl.map(Lines::finish).transpose()?;
        let parquet = self.parquet.map(ParquetTable::finish).transpose()?;
        Ok((jsonl, parquet))
    }
}

impl<'a> Row<'a> {
    /// Fills an empty row, but for its label.
    fn fill(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        sent: Option<&mut Sent>,
        known: Option<Called>,
        names: &'a BTreeMap<NodeId, String>,
        run: &Rows,
    ) -> io::Result<()> {
        self.id = event.id.as_u64();
        self.cause = event.cause.map(EventId::as_u64);
        self.time_ns = event.time.as_nanos();
        self.node = node_name(names, event.node);
        match &event.kind {
            EventKind::Input(input) => {
                self.kind = match input {
                    Input::Start => "started",
                    Input::Message { .. } => "received",
                    Input::Timer(_) => "timer_expired",
                };
                self.input(input, known, names)?;
                if matches!(input, Input::Start) {
                    // `data` in other rows has numbers of nodes. This says whose they are.
                    self.content.data = present([
                        ("number", json!(event.node)),
                        ("antenna", json!(run.places.antennas.get(&event.node))),
                    ])?;
                }
            }
            EventKind::Lost(input) => {
                self.kind = "lost";
                self.input(input, known, names)?;
            }
            EventKind::Sent { to, message } => {
                self.kind = "sent";
                self.peer = Some(node_name(names, *to));
                self.content = match sent {
                    Some(sent) => sent.content()?,
                    None => Sent::new(message.without_keys()).content()?,
                };
            }
            EventKind::TimerSet { at, timer } => {
                self.kind = "timer_set";
                self.timer = Some(self.id);
                self.expires_ns = Some(at.as_nanos());
                self.content = timer_content(timer)?;
            }
            EventKind::TimerCancelled { set } => {
                self.kind = "timer_cancelled";
                self.timer = Some(set.as_u64());
            }
            EventKind::Reported(report) => {
                self.kind = match report {
                    Event::Measured(measured) => {
                        if let Part::Limit(_, Some(peer)) = measured.part {
                            self.peer = Some(node_name(names, peer));
                        }
                        "measured"
                    }
                    Event::Step(_) => "step",
                    Event::Limit(limit) => {
                        self.peer = limit.peer().map(|peer| node_name(names, peer));
                        "limit"
                    }
                    Event::Gnb(gnb::Event::Refused) => "limit",
                    Event::Gnb(gnb::Event::Full | gnb::Event::Free) => {
                        // As for other limits, not only the last phone is behind it.
                        self.cause = None;
                        "limit"
                    }
                    _ if report.is_above_rate() => "limit",
                    _ => "reported",
                };
                let steps = run.steps_at(event, names);
                self.content =
                    if let Some(dropped) = AboveRate::new(report, &run.places, &run.flows) {
                        self.peer = dropped.phone.map(|phone| node_name(names, phone));
                        dropped_content(&dropped, &steps)?
                    } else {
                        report_content(report, &steps)?
                    };
            }
            EventKind::Fault { fault, effect } => {
                let number = usize::try_from(*fault).ok();
                let step = number.and_then(|number| run.steps.get(number));
                self.kind = if step.is_none_or(|step| step.fault) {
                    "fault"
                } else {
                    "step"
                };
                self.fault(json!(step.map(|step| &step.name)), effect, names)?;
            }
        }
        Ok(())
    }

    /// Says what arrived. All of its content is in the row of its cause already.
    fn input(
        &mut self,
        input: &Input<Observed<'_, Message>, &Timer>,
        known: Option<Called>,
        names: &'a BTreeMap<NodeId, String>,
    ) -> io::Result<()> {
        let content = match input {
            Input::Start => return Ok(()),
            Input::Message { from, message } => {
                self.peer = Some(node_name(names, *from));
                match known {
                    Some((interface, name)) => Content {
                        interface,
                        name,
                        ..Content::default()
                    },
                    None => Sent::new(message.without_keys()).content()?,
                }
            }
            Input::Timer(timer) => {
                self.timer = self.cause;
                timer_content(timer)?
            }
        };
        self.content = Content {
            octets: None,
            data: None,
            ..content
        };
        Ok(())
    }

    /// Says what a fault did. `fault` is its name in the scenario.
    fn fault(
        &mut self,
        fault: Value,
        effect: &FaultEffect<'_, Message>,
        names: &'a BTreeMap<NodeId, String>,
    ) -> io::Result<()> {
        let mut more = ("", Value::Null);
        let mut also = Vec::new();
        let name = match effect {
            FaultEffect::Dropped => "Dropped",
            FaultEffect::Delayed { by } => {
                more = ("by_ns", nanoseconds(*by));
                "Delayed"
            }
            FaultEffect::Changed(message) => {
                self.content = Sent::new(message.without_keys()).content()?;
                "Changed"
            }
            FaultEffect::Duplicated { after } => {
                more = ("after_ns", nanoseconds(*after));
                "Duplicated"
            }
            FaultEffect::Restarted => "Restarted",
            FaultEffect::Failed => "Failed",
            FaultEffect::Started => "Started",
            FaultEffect::Weakened { by, over } => {
                also = [("by", json!(by)), ("over_ns", nanoseconds(*over))].into();
                "Weakened"
            }
            FaultEffect::Disconnected { from } => {
                self.peer = Some(node_name(names, *from));
                "Disconnected"
            }
            // The message itself is in the row that `request` leads to.
            FaultEffect::LostUnderWay {
                to,
                message: _,
                request,
            } => {
                self.peer = Some(node_name(names, *to));
                more = ("request", json!(request));
                "LostUnderWay"
            }
        };
        self.content.name = Some(name.into());
        // What a changed message has apart from its octets stays.
        let mut data: Map<String, Value> = match &self.content.data {
            Some(message) => serde_json::from_str(message)?,
            None => Map::new(),
        };
        let (name, value) = more;
        let all = [("fault", fault), (name, value)].into_iter().chain(also);
        for (name, value) in all {
            if !value.is_null() {
                data.insert(name.to_owned(), value);
            }
        }
        self.content.data = Some(serde_json::to_string(&data)?);
        Ok(())
    }

    /// Roughly how much memory the parts of any length take.
    fn size(&self) -> usize {
        let data = self.content.data.as_ref().map(String::len);
        self.content.octets.as_ref().map_or(0, Vec::len) + data.unwrap_or(0)
    }
}

impl Sent {
    /// Leaves out what must not be recorded.
    pub(crate) fn hidden(message: Observed<'_, Message>, privacy: &mut Privacy) -> Self {
        // Whoever hides the keys has to decode the message, so this does not have to. Other
        // identities can make it unreadable.
        if let Message::N2(octets) = message.with_keys()
            && privacy.names.is_none()
            && let Some((octets, kind)) = ngap::readable_without_keys(octets)
        {
            return Self {
                message: Message::N2(octets),
                says: Some(kind),
            };
        }
        Self::new(privacy.apply(message.without_keys()))
    }

    /// `message` is already without what must not be recorded.
    pub(crate) fn new(message: Message) -> Self {
        let says = match &message {
            Message::N2(octets) => {
                let received = ngap::Message::decode(octets).ok();
                received.map(|ngap::Received { message, .. }| ngap::Kind {
                    name: message.name(),
                    is_ue_associated: message.is_ue_associated(),
                })
            }
            Message::Xn(octets) => {
                let received = xnap::Message::decode(octets).ok();
                received.map(|xnap::Received { message, .. }| ngap::Kind {
                    name: message.name(),
                    is_ue_associated: message.is_ue_associated(),
                })
            }
            _ => None,
        };
        Self { message, says }
    }

    /// Where the message belongs in its association. One that cannot be read may be about anything.
    pub(crate) fn stream(&self) -> Stream {
        if self.says.is_some_and(|says| says.is_ue_associated) {
            Stream::Phones
        } else {
            Stream::Common
        }
    }

    /// Takes the octets out of the message.
    fn content(&mut self) -> io::Result<Content> {
        let Self { message, says } = self;
        let name = says.map(|says| says.name);
        Ok(match message {
            Message::N2(octets) => on_wire("n2", name, mem::take(octets)),
            Message::Xn(octets) => on_wire("xn", name, mem::take(octets)),
            // There is no such message. It tells both ends that the association is lost.
            Message::N2Lost => in_words("n2", tagged(&Message::N2Lost)?),
            Message::N3(datagram) => in_tunnel("n3", datagram)?,
            Message::N9(datagram) => in_tunnel("n9", datagram)?,
            Message::XnU(datagram) => in_tunnel("xn", datagram)?,
            Message::N4(Datagram(octets)) => {
                let name =
                    pfcp::Message::decode(octets).map(|received| received.message.body.name());
                on_wire("n4", name.ok(), mem::take(octets))
            }
            Message::N6(IpPacket {
                octets, stands_for, ..
            }) => {
                let mut content = on_wire("n6", None, mem::take(octets));
                content.data = present([("stands_for", json!(stands_for))])?;
                content
            }
            Message::Namf(message) => in_words("namf", tagged(message)?),
            Message::Nausf(message) => in_words("nausf", tagged(message)?),
            Message::Neir(message) => in_words("neir", tagged(message)?),
            Message::Nnsacf(message) => in_words("nnsacf", tagged(message)?),
            Message::Nnssf(message) => in_words("nnssf", tagged(message)?),
            Message::Npcf(message) => in_words("npcf", tagged(message)?),
            Message::Nsmf(message) => in_words("nsmf", tagged(message)?),
            Message::Nudm(message) => in_words("nudm", tagged(message)?),
            Message::Command(command) => in_words("command", tagged(command)?),
            // There is no such message either. It tells a function how much waits for it.
            message @ Message::Overloaded(_) => in_words("command", tagged(&*message)?),
            Message::AmfCommand(command) => in_words("command", tagged(command)?),
            Message::SmfCommand(command) => in_words("command", tagged(command)?),
            Message::NssfCommand(command) => in_words("command", tagged(command)?),
            Message::PcfCommand(command) => in_words("command", tagged(command)?),
            Message::GnbCommand(command) => in_words("command", tagged(command)?),
            Message::Uplink(uplink) => uplink_content(uplink)?,
            Message::Downlink(downlink) => match downlink {
                Downlink::Nas(nas) => on_n1(mem::take(&mut nas.0)),
                Downlink::Data {
                    session,
                    flow: _,
                    packet:
                        IpPacket {
                            octets, stands_for, ..
                        },
                } => {
                    let mut content = on_wire("radio", Some("Data"), mem::take(octets));
                    content.data = present([
                        ("session", json!(session)),
                        ("stands_for", json!(stands_for)),
                    ])?;
                    content
                }
                Downlink::Reject { wait } => Content {
                    interface: Some("radio"),
                    name: Some("Reject".into()),
                    data: present([("wait", json!(wait))])?,
                    ..Content::default()
                },
                downlink @ (Downlink::Heard(_)
                | Downlink::SessionReady { .. }
                | Downlink::SessionReleased { .. }
                | Downlink::HandOver { .. }
                | Downlink::NewKey(_)
                | Downlink::Arrived
                | Downlink::UseSecond { .. }
                | Downlink::SecondServes(_)
                | Downlink::LeaveSecond
                | Downlink::Silence
                | Downlink::Signal
                | Downlink::Page(_)
                | Downlink::Rest { .. }
                | Downlink::CallResting(_)
                | Downlink::Resumed
                | Downlink::CannotResume
                | Downlink::Release
                | Downlink::NoConnection) => in_words("radio", tagged(downlink)?),
            },
            // There is no such message. It is what waits in a gNB or a phone.
            Message::UplinkNotSent(_) | Message::DownlinkNotSent(_) => Content {
                interface: Some("radio"),
                name: Some(Cow::Borrowed("NotSent")),
                octets: None,
                data: None,
            },
        })
    }
}

/// What a phone tells its gNB. It takes the octets out of the message, because it is the last to read them.
fn uplink_content(uplink: &mut Uplink) -> io::Result<Content> {
    Ok(match uplink {
        Uplink::Connect {
            cause,
            s_tmsi,
            nas,
            can_use_two,
            attempt,
        } => {
            let mut content = on_n1(mem::take(&mut nas.0));
            content.data = present([
                ("cause", json!(cause)),
                ("s_tmsi", json!(s_tmsi)),
                ("can_use_two", json!(can_use_two.then_some(true))),
                ("attempt", json!(attempt)),
            ])?;
            content
        }
        Uplink::Nas(nas) => on_n1(mem::take(&mut nas.0)),
        Uplink::Data {
            session,
            flow,
            packet: IpPacket {
                octets, stands_for, ..
            },
        } => {
            let mut content = on_wire("radio", Some("Data"), mem::take(octets));
            content.data = present([
                ("session", json!(session)),
                ("flow", json!(flow)),
                ("stands_for", json!(stands_for)),
            ])?;
            content
        }
        uplink @ (Uplink::HearsBetter(_)
        | Uplink::HearsSecond { .. }
        | Uplink::Arrive { .. }
        | Uplink::UsesSecond { .. }
        | Uplink::LostSecond { .. }
        | Uplink::Listen(_)
        | Uplink::Resume { .. }
        | Uplink::ListenForCall(_)
        | Uplink::StopListeningForCall(_)
        | Uplink::StopListening(_)
        | Uplink::Silence
        | Uplink::Release) => in_words("radio", tagged(uplink)?),
    })
}

fn nanoseconds(duration: Duration) -> Value {
    json!(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX))
}

/// The fields that have a value, or nothing if none has.
fn present<const N: usize>(mut fields: [(&str, Value); N]) -> io::Result<Option<String>> {
    fields.sort_unstable_by_key(|&(name, _)| name);
    let mut text = Vec::new();
    for (name, value) in fields.iter().filter(|(_, value)| !value.is_null()) {
        let before = if text.is_empty() { b'{' } else { b',' };
        text.extend([before, b'"']);
        // Our names have nothing to escape.
        text.extend(name.as_bytes());
        text.extend(b"\":");
        serde_json::to_writer(&mut text, value)?;
    }
    if text.is_empty() {
        return Ok(None);
    }
    text.push(b'}');
    String::from_utf8(text).map(Some).map_err(io::Error::other)
}

/// What is new in the run, by name.
fn change_content(change: &Change) -> io::Result<Content> {
    let named = |names: &[String]| json!((!names.is_empty()).then_some(names));
    Ok(Content {
        name: Some("Changed".into()),
        data: present([
            ("phones", named(&change.phones)),
            ("groups", named(&change.groups)),
            ("steps", named(&change.steps)),
        ])?,
        ..Content::default()
    })
}

/// A NAS message. Its name is unknown if it is encrypted, or marked as such.
fn on_n1(octets: Vec<u8>) -> Content {
    let plain = match Pdu::decode(&octets) {
        Ok(Pdu::Plain(plain)) => Some(plain),
        Ok(Pdu::Protected(message)) if !message.header().is_ciphered() => Some(message.payload()),
        Ok(Pdu::Protected(_)) | Err(_) => None,
    };
    let message = plain.and_then(|plain| nas::Message::decode(plain).ok());
    let name = message.map(|message| message.name());
    on_wire("n1", name, octets)
}

fn on_wire(interface: &'static str, name: Option<&'static str>, octets: Vec<u8>) -> Content {
    Content {
        interface: Some(interface),
        name: name.map(Cow::Borrowed),
        octets: Some(octets),
        data: None,
    }
}

fn in_tunnel(interface: &'static str, datagram: &mut TunnelDatagram) -> io::Result<Content> {
    let TunnelDatagram {
        octets,
        marking,
        stands_for,
        ..
    } = datagram;
    let name = gtpu::Packet::decode(octets).map(|packet| packet.message.name());
    let mut content = on_wire(interface, name.ok(), mem::take(octets));
    content.data = present([
        ("marking", json!(marking)),
        ("stands_for", json!(stands_for)),
    ])?;
    Ok(content)
}

fn in_words(interface: &'static str, content: Content) -> Content {
    Content {
        interface: Some(interface),
        ..content
    }
}

fn timer_content(timer: &Timer) -> io::Result<Content> {
    match timer {
        Timer::Amf(timer) => tagged(timer),
        Timer::Ausf(timer) => tagged(timer),
        Timer::Pcf(timer) => tagged(timer),
        Timer::Smf(timer) => tagged(timer),
        Timer::Upf(timer) => tagged(timer),
        Timer::DataNetwork(timer) => tagged(timer),
        Timer::Gnb(timer) => tagged(timer),
        Timer::Phone(timer) => tagged(timer),
    }
}

/// `steps` are those that hold for the limit that it is about.
fn report_content(report: &Event, steps: &Value) -> io::Result<Content> {
    match report {
        Event::Amf(event) => tagged(event),
        Event::Ausf(event) => tagged(event),
        Event::Udm(event) => tagged(event),
        Event::Nssf(event) => tagged(event),
        Event::Pcf(event) => tagged(event),
        Event::Eir(event) => tagged(event),
        Event::Nsacf(event) => tagged(event),
        Event::Smf(event) => tagged(event),
        Event::Upf(event) => tagged(event),
        Event::DataNetwork(event) => tagged(event),
        Event::Gnb(event @ (gnb::Event::Full | gnb::Event::Refused | gnb::Event::Free)) => {
            let mut content = tagged(event)?;
            content.data = present([("limit", json!("Phones")), ("steps", steps.clone())])?;
            Ok(content)
        }
        Event::Gnb(event) => tagged(event),
        Event::Phone(event) => tagged(event),
        Event::Step(event) => tagged(event),
        Event::Changed(change) => change_content(change),
        Event::Misdirected { .. } => tagged(report),
        Event::Measured(measured) => measured_content(measured),
        Event::Limit(event) => limit_content(event, steps),
    }
}

fn limit_content(event: &LimitEvent, steps: &Value) -> io::Result<Content> {
    let mut at_ns = None;
    let (name, limit, amount, rest) = match event {
        LimitEvent::Dropped {
            limit,
            peer: _,
            amount,
            before: _,
            rest,
        } => ("Dropped", limit, Some(amount), rest.as_ref()),
        LimitEvent::SentAgain { limit, peer: _, at } => {
            at_ns = Some(at.as_nanos());
            ("SentAgain", limit, None, None)
        }
        LimitEvent::Full { limit, .. } => ("Full", limit, None, None),
        LimitEvent::Free { limit, .. } => ("Free", limit, None, None),
        LimitEvent::Returned {
            limit,
            peer: _,
            amount,
        } => ("Returned", limit, amount.as_ref(), None),
        LimitEvent::Waited { limit, .. } => ("Waited", limit, None, None),
    };
    Ok(Content {
        name: Some(name.into()),
        data: present([
            ("limit", json!(limit)),
            ("steps", steps.clone()),
            ("amount", json!(amount)),
            ("rest", json!(rest)),
            ("at_ns", json!(at_ns)),
        ])?,
        ..Content::default()
    })
}

fn dropped_content(dropped: &AboveRate, steps: &Value) -> io::Result<Content> {
    let (limit, flow) = match dropped.rate {
        DroppedBy::Phone => ("PhoneRate", None),
        DroppedBy::Slice => ("SliceRate", None),
        DroppedBy::Session => ("SessionRate", None),
        DroppedBy::Flow(flow, name) => ("FlowRate", Some((flow, name))),
        DroppedBy::IncludedData => ("IncludedData", None),
    };
    Ok(Content {
        name: Some("Dropped".into()),
        data: present([
            ("limit", json!(limit)),
            ("steps", steps.clone()),
            ("way", json!(dropped.way)),
            ("slice", json!(dropped.slice)),
            ("session", json!(dropped.session)),
            ("flow", json!(flow.and_then(|(_, name)| name))),
            ("qfi", json!(flow.map(|(flow, _)| flow))),
            ("amount", json!(dropped.amount)),
        ])?,
        ..Content::default()
    })
}

/// A measurement has the name that it has in TS 28.552, if it is there.
fn measured_content(
    Measured {
        what,
        part,
        value,
        interval_ns,
    }: &Measured,
) -> io::Result<Content> {
    let mut slice = Value::Null;
    let mut cause = Value::Null;
    let mut limit = Value::Null;
    match part {
        Part::Whole => {}
        Part::Slice(only) => slice = json!(only),
        Part::Cause(only) => cause = json!(only),
        Part::NotPrepared(only) => cause = json!(only),
        Part::NotSetUp(only) => cause = json!(only),
        Part::Ended(only) => cause = json!(only),
        Part::Limit(only, _) => limit = json!(only),
    }
    Ok(Content {
        name: Some(what.name().into()),
        data: present([
            ("value", json!(value)),
            ("interval_ns", json!(interval_ns)),
            ("slice", slice),
            ("cause", cause),
            ("limit", limit),
        ])?,
        ..Content::default()
    })
}

/// Takes the value of an enum apart into the name of its variant and what is in it.
fn tagged(value: &impl Serialize) -> io::Result<Content> {
    let name = variant::name(value).ok_or_else(|| io::Error::other("only an enum has a name"))?;
    // `"name"` alone, or `{"name":data}`.
    let mut data = serde_json::to_string(value)?;
    if data.starts_with('{') {
        data.pop();
        data.drain(..name.len() + 4);
    } else {
        data.clear();
    }
    Ok(Content {
        name: Some(name.into()),
        data: (!matches!(&*data, "" | "null")).then_some(data),
        ..Content::default()
    })
}

/// Events that a run of the tests in `tests/dataset.rs` does not have.
#[cfg(test)]
mod tests {
    use rusty_core_codec::{pfcp::Dscp, traffic::Amount};
    use rusty_core_node::{Observer, Time};
    use rusty_core_scenario::Scenario;
    use rusty_core_setup::{AnyNode, Simulation};
    use rusty_core_types::{PduSessionId, Qfi};

    use super::*;
    use crate::{Missing, Recorder};

    const NODE: NodeId = NodeId::new(0, 0);
    const PEER: NodeId = NodeId::new(1, 0);

    /// The steps `cut`, which is a fault, and `quiet`, which is none.
    fn steps() -> Vec<NamedStep> {
        let empty = include_str!("../../../../../scenarios/one-gnb.yaml");
        let steps = "timeline:
  cut: {at: 0s, who: {interface: n2}, do: drop}
  quiet: {at: 0s, who: {interface: n2}, do: drop, fault: false}";
        let scenario = Scenario::parse(&empty.replace("timeline: {}", steps));
        scenario.expect("a valid scenario").named_steps()
    }

    /// Compares what rows say about parts of bursts with what arrives.
    struct Parts {
        rows: Rows,
        names: BTreeMap<NodeId, String>,
        /// What each burst was when it was sent.
        sent: BTreeMap<EventId, Example>,
        /// How many parts waited on a link and then in a function.
        in_both: usize,
        split_again: usize,
    }

    impl Observer<AnyNode> for Parts {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            let row = self.rows.next(event, &self.names).unwrap();
            if let EventKind::Reported(Event::Limit(LimitEvent::Waited {
                limit: Limit::UserPlane,
                more: true,
                ..
            })) = event.kind
            {
                self.split_again += 1;
            }
            let (EventKind::Sent { message, .. }
            | EventKind::Input(Input::Message { message, .. })) = &event.kind
            else {
                return;
            };
            let part = stands_for(message.with_keys());
            if let EventKind::Sent { .. } = event.kind {
                self.sent.extend(part.map(|part| (event.id, part)));
                return;
            }
            let data = row.unwrap().content.data;
            let data: Value = serde_json::from_str(data.as_deref().unwrap_or("{}")).unwrap();
            let said = &data["stands_for"];
            if let Some(part) = part.filter(|_| !said.is_null()) {
                assert_eq!(*said, json!(part), "{event:?}");
            } else if let Some(sent) = event.cause.and_then(|cause| self.sent.get(&cause)) {
                let part = part.unwrap();
                assert_eq!((part.amount, part.before), (sent.amount, sent.before));
            }
            let waited = |limit: &str| data["waited"][limit].is_number();
            if waited("UserPlane") && (waited("N3") || waited("N6")) {
                self.in_both += 1;
            }
        }
    }

    #[test]
    fn a_upf_can_split_again_what_a_link_has_split() {
        let limits = "limits:
  links: {n3: {rate: 8Mbps, delay: 3ms}, n6: {rate: 30Mbps, delay: 25ms}}
  functions: {upf: {user_plane: {rate: 12Mbps, queue: 200kB}}}
gnbs:";
        let steps = "timeline:
  crash: {at: 9s, do: restart, who: upf, every: 1100ms, times: 5}
  late: {at: 15s, for: 1s, do: delay, by: 40ms, who: {interface: n6}, chance: \"20%\"}
  slow: {at: 20s, for: 2s, do: change_limits, who: upf, user_plane: {rate: 5Mbps, queue: 50kB}}";
        let yaml = include_str!("../../../../../scenarios/traffic.yaml");
        let yaml = (yaml.replacen("gnbs:", limits, 1)).replacen("timeline:", steps, 1);
        let scenario = Scenario::parse(&yaml).unwrap();
        let mut simulation = Simulation::new(&scenario).unwrap();
        let mut parts = Parts {
            rows: Rows::new(scenario.named_steps(), Places::default()),
            names: simulation.names.clone(),
            sent: BTreeMap::new(),
            in_both: 0,
            split_again: 0,
        };
        let end = Time::from_nanos(60_000_000_000);
        simulation.sim.run_until(end, &mut parts);
        assert!(parts.in_both > 30, "{}", parts.in_both);
        assert!(parts.split_again > 10, "{}", parts.split_again);
        // Nothing is remembered for longer than it is needed.
        assert_eq!(parts.rows.limited.len(), 0);
    }

    /// The row of an event with number 1 that event 0 led to, as JSON.
    fn row(kind: EventKind<'_, Message, Timer, Event>) -> Value {
        let mut next = EventId::default();
        let cause = next.take_next();
        let event = RunEvent {
            id: next,
            cause: Some(cause),
            time: Time::ZERO,
            node: NODE,
            kind,
            is_excused: false,
        };
        let names = BTreeMap::from([(NODE, "node".to_owned()), (PEER, "peer".to_owned())]);
        let run = Rows::new(steps(), Places::default());
        let mut row = Row::default();
        row.fill(&event, None, None, &names, &run).unwrap();
        assert!(KINDS.contains(&row.kind), "{} is not in KINDS", row.kind);
        if let Some(interface) = row.content.interface {
            assert!(
                INTERFACES.contains(&interface),
                "{interface} is not in INTERFACES"
            );
        }
        let mut lines = Lines::new(Vec::new());
        lines.add(&row).unwrap();
        serde_json::from_slice(&lines.finish().unwrap()).unwrap()
    }

    fn sent(message: &Message) -> Value {
        let message = Observed::new(message);
        row(EventKind::Sent { to: PEER, message })
    }

    #[test]
    fn a_lost_input_says_what_did_not_arrive() {
        let common = json!({ "id": 1, "cause": 0, "time_ns": 0, "node": "node", "kind": "lost" });
        let with = |more: Value| {
            let mut row = common.clone();
            let fields = more.as_object().unwrap().clone();
            row.as_object_mut().unwrap().extend(fields);
            row
        };

        let message = Message::Downlink(Downlink::Release);
        let input = Input::Message {
            from: PEER,
            message: Observed::new(&message),
        };
        assert_eq!(
            row(EventKind::Lost(input)),
            with(json!({ "peer": "peer", "interface": "radio", "name": "Release" }))
        );

        let timer = Timer::Gnb(rusty_core_gnb::Timer::RetrySetup);
        assert_eq!(
            row(EventKind::Lost(Input::Timer(&timer))),
            with(json!({ "timer": 0, "name": "RetrySetup" }))
        );

        assert_eq!(row(EventKind::Lost(Input::Start)), common);
    }

    /// Whoever searches for faults does not find it.
    #[test]
    fn a_step_that_is_no_fault_has_another_kind() {
        let effect = FaultEffect::Dropped;
        let row = row(EventKind::Fault { fault: 1, effect });
        assert_eq!(
            (&row["kind"], &row["name"]),
            (&json!("step"), &json!("Dropped"))
        );
        assert_eq!(row["data"]["fault"], "quiet");
    }

    #[test]
    fn a_fault_says_which_one_it_is_and_what_it_did() {
        let fault = |effect: FaultEffect<'_, Message>| {
            let row = row(EventKind::Fault { fault: 0, effect });
            assert_eq!(row["kind"], "fault");
            let mut row = row.as_object().unwrap().clone();
            row.retain(|name, _| {
                ["name", "peer", "interface", "octets", "data"].contains(&&**name)
            });
            Value::Object(row)
        };
        let by = Duration::from_millis(2);
        let changed = |message: &Message| fault(FaultEffect::Changed(Observed::new(message)));
        // Nobody can tell where a key is in such a message, so all of it is hidden.
        let n2 = Message::N2(vec![0xFF; 3]);
        let radio = Message::Downlink(Downlink::Data {
            session: PduSessionId::new(1).unwrap(),
            flow: Qfi::new(1).unwrap(),
            packet: IpPacket {
                octets: vec![0x45],
                stands_for: None,
                departure: None,
            },
        });
        let lost = FaultEffect::LostUnderWay {
            to: PEER,
            message: Observed::new(&n2),
            request: EventId::default(),
        };

        for (row, expected) in [
            (
                fault(FaultEffect::Dropped),
                json!({ "name": "Dropped", "data": { "fault": "cut" } }),
            ),
            (
                fault(FaultEffect::Delayed { by }),
                json!({ "name": "Delayed", "data": { "fault": "cut", "by_ns": 2_000_000 } }),
            ),
            (
                fault(FaultEffect::Duplicated { after: by }),
                json!({ "name": "Duplicated", "data": { "fault": "cut", "after_ns": 2_000_000 } }),
            ),
            (
                changed(&n2),
                json!({ "name": "Changed", "interface": "n2", "octets": "000000",
                    "data": { "fault": "cut" } }),
            ),
            (
                changed(&radio),
                json!({ "name": "Changed", "interface": "radio", "octets": "45",
                    "data": { "fault": "cut", "session": 1 } }),
            ),
            (
                fault(FaultEffect::Failed),
                json!({ "name": "Failed", "data": { "fault": "cut" } }),
            ),
            (
                fault(FaultEffect::Started),
                json!({ "name": "Started", "data": { "fault": "cut" } }),
            ),
            (
                fault(FaultEffect::Weakened { by: 2000, over: by }),
                json!({ "name": "Weakened",
                    "data": { "fault": "cut", "by": 2000, "over_ns": 2_000_000 } }),
            ),
            (
                fault(FaultEffect::Restarted),
                json!({ "name": "Restarted", "data": { "fault": "cut" } }),
            ),
            (
                fault(FaultEffect::Disconnected { from: PEER }),
                json!({ "name": "Disconnected", "peer": "peer", "data": { "fault": "cut" } }),
            ),
            (
                fault(lost),
                json!({ "name": "LostUnderWay", "peer": "peer",
                    "data": { "fault": "cut", "request": 0 } }),
            ),
        ] {
            assert_eq!(row, expected);
        }
    }

    #[test]
    fn a_message_that_cannot_be_read_has_no_name() {
        let octets = vec![0xFF; 3];
        let nas = ngap::NasPdu(octets.clone());
        let messages = [
            ("n1", Message::Uplink(Uplink::Nas(nas))),
            ("n2", Message::N2(octets.clone())),
            ("n3", Message::N3(TunnelDatagram::new(octets.clone()))),
            ("n4", Message::N4(Datagram(octets.clone()))),
            ("xn", Message::Xn(octets.clone())),
        ];
        for (interface, message) in messages {
            let row = sent(&message);
            assert_eq!(row["interface"], interface);
            assert_eq!(row.get("name"), None, "{interface}");
            // Nobody knows where a key would be in these, so all of it is hidden.
            let shown = if ["n2", "xn"].contains(&interface) {
                "000000"
            } else {
                "ffffff"
            };
            assert_eq!(row["octets"], shown, "{interface}");
        }
    }

    #[test]
    fn a_tunnel_datagram_says_how_it_is_marked_and_what_it_stands_for() {
        let amount = Amount {
            packets: 10,
            octets: 840,
        };
        let row = sent(&Message::N3(TunnelDatagram {
            octets: vec![0xFF],
            marking: Some(Dscp(46)),
            stands_for: Some(amount.into()),
            departure: None,
        }));
        assert_eq!(
            row["data"],
            json!({ "marking": 46, "stands_for": { "packets": 10, "octets": 840 } })
        );
    }

    #[test]
    fn a_packet_that_stands_for_itself_does_not_say_so() {
        let packet = || IpPacket {
            octets: vec![0x45],
            stands_for: None,
            departure: None,
        };
        let session = PduSessionId::new(1).unwrap();
        for (message, data) in [
            (Message::N3(TunnelDatagram::new(vec![0xFF])), None),
            (Message::N6(packet()), None),
            (
                Message::Uplink(Uplink::Data {
                    session,
                    flow: Qfi::new(1).unwrap(),
                    packet: packet(),
                }),
                Some(json!({ "session": 1, "flow": 1 })),
            ),
            (
                Message::Downlink(Downlink::Data {
                    session,
                    flow: Qfi::new(1).unwrap(),
                    packet: packet(),
                }),
                Some(json!({ "session": 1 })),
            ),
        ] {
            assert_eq!(sent(&message).get("data"), data.as_ref());
        }
    }

    #[test]
    fn a_radio_message_without_content_has_its_name() {
        for (message, name) in [
            (Message::Uplink(Uplink::Release), "Release"),
            (Message::Downlink(Downlink::Reject { wait: None }), "Reject"),
            (Message::Downlink(Downlink::Release), "Release"),
        ] {
            let row = sent(&message);
            assert_eq!(row["interface"], "radio");
            assert_eq!(row["name"], name);
            assert_eq!(row.get("octets"), None);
            assert_eq!(row.get("data"), None);
        }
    }

    /// Otherwise a recording with many gaps would need more and more memory.
    #[test]
    fn messages_under_way_are_forgotten_in_a_gap() {
        let yaml = include_str!("../../../../../scenarios/one-gnb.yaml");
        let scenario = Scenario::parse(yaml).unwrap();
        let names = BTreeMap::from([(NODE, "node".to_owned()), (PEER, "peer".to_owned())]);
        let create = |_: &str| Ok(Vec::new());
        let mut recorder = Recorder::new(&scenario, yaml, names, BTreeMap::new(), create).unwrap();
        let message = Message::Uplink(Uplink::Release);
        let event = RunEvent {
            id: EventId::default(),
            cause: None,
            time: Time::ZERO,
            node: NODE,
            kind: EventKind::Sent {
                to: PEER,
                message: Observed::new(&message),
            },
            is_excused: false,
        };
        recorder.event(&event);
        let under_way = |recorder: &Recorder<_, _>| {
            let tables = recorder.tables.as_ref().unwrap();
            tables.rows.under_way.len()
        };
        assert_eq!(under_way(&recorder), 1);
        recorder.missed(Missing::new(&event));
        assert_eq!(under_way(&recorder), 0);
    }
}
