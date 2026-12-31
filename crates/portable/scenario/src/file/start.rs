//! When a step begins, as written.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::Location;

use super::functions::MakesWait;
use super::limits::Place;
use super::timeline::{ActionWord, StepFile};
use super::{File, Problems, Time, Word, present, without_default};
use crate::{
    Anchor, CellLimits, EventInterface, EventLimit, EventPattern, FaultInterface, LimitChange,
    Name, NewLimit, SeenKind, Span, Start, When,
    events::{
        ENCRYPTED, EXCHANGES, Exchange, Kind, LimitRows, NOT_SENT, REPORTS, TIMELINE, limit_rows,
    },
    spanned::Spanned,
    start::in_order,
};

/// A time, or a range from which the seed draws one, such as `{from: 1min, to: 5min}`.
#[derive(Clone, Copy, JsonSchema)]
#[schemars(untagged, rename = "TimeOrRange")]
pub(super) enum SpanFile {
    /// Always the same.
    Fixed(Time),
    /// Drawn once for the step.
    Range(RangeFile),
}

/// Two times, of which the first is shorter.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "TimeRange")]
pub(super) struct RangeFile {
    /// The shortest time.
    from: Time,
    /// What is drawn is shorter than this.
    to: Time,
}

/// An untagged enum of Serde would not say what is wrong.
impl<'de> Deserialize<'de> for SpanFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TimeOrRange;

        impl<'de> Visitor<'de> for TimeOrRange {
            type Value = SpanFile;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a time such as 250ms, or a range such as {from: 1s, to: 5s}")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<SpanFile, E> {
                let time = Time::try_from(text.to_owned()).map_err(E::custom)?;
                Ok(SpanFile::Fixed(time))
            }

            // A number without a unit gets the message of any other wrong time.
            fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<SpanFile, E> {
                self.visit_str(&number.to_string())
            }

            fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<SpanFile, E> {
                self.visit_str(&number.to_string())
            }

            fn visit_f64<E: serde::de::Error>(self, number: f64) -> Result<SpanFile, E> {
                self.visit_str(&number.to_string())
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<SpanFile, A::Error> {
                RangeFile::deserialize(MapAccessDeserializer::new(map)).map(SpanFile::Range)
            }
        }

        deserializer.deserialize_any(TimeOrRange)
    }
}

/// An event, as a row of the event tables shows it. What is absent can be anything.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Event")]
pub(super) struct WhenFile {
    /// What happens.
    #[schemars(with = "SeenKind")]
    kind: Spanned<Word<SeenKind>>,
    /// What the message or report is called, such as `HandoverRequest` or `Registered`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "String", transform = without_default)]
    name: Option<Spanned<String>>,
    /// The node that it happens to, or a group of phones for any of them.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    node: Option<Spanned<Name>>,
    /// The other node of a message, or a group.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    peer: Option<Spanned<Name>>,
    /// Where the message is.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "EventInterface", transform = without_default)]
    interface: Option<Spanned<Word<EventInterface>>>,
    /// Which limit it is, for a row of the kind `limit`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "EventLimit", transform = without_default)]
    limit: Option<Spanned<Word<EventLimit>>>,
    /// How often it has to happen before the step begins. Once if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), extend("default" = 1))]
    nth: Option<Spanned<u32>>,
}

impl SpanFile {
    pub(super) const fn span(self) -> Span {
        match self {
            Self::Fixed(time) => Span::fixed(time.0),
            Self::Range(RangeFile { from, to }) => Span {
                from: from.0,
                to: to.0,
            },
        }
    }

    fn later(self, by: Duration) -> Self {
        let later = |Time(time): Time| Time(time.saturating_add(by));
        match self {
            Self::Fixed(time) => Self::Fixed(later(time)),
            Self::Range(RangeFile { from, to }) => Self::Range(RangeFile {
                from: later(from),
                to: later(to),
            }),
        }
    }

    /// Reports a range in which there is nothing to choose.
    pub(super) fn check(found: Option<&Spanned<Self>>, problems: &mut Problems) {
        if let Some(found) = found
            && let Self::Range(RangeFile { from, to }) = found.value
            && from.0 >= to.0
        {
            let message = "`from` has to be less than `to`".to_owned();
            problems.add(found.referenced, message);
        }
    }
}

/// When a step can begin and be over, as far as the file says it.
#[derive(Clone, Copy)]
pub(super) struct Window {
    /// The earliest moment at which it can begin.
    pub(super) first: Duration,
    /// The latest one, if everything that it waits for happens at once.
    pub(super) last: Duration,
    /// Whether only the run decides it, by an event or by how many are in a queue, so that it can
    /// also begin later.
    pub(super) is_open: bool,
    /// Whether everybody begins at a moment of their own.
    pub(super) is_each: bool,
    /// Which of the steps at the same moment goes first.
    pub(super) rank: usize,
    /// The latest moment at which somebody does it, in the last round if there is one.
    pub(super) done: Duration,
    /// The same for when it is over.
    over: [Duration; 2],
    /// Whether only the run decides how long it takes.
    is_over_open: bool,
    /// See [`StepFile::rest`], also that of steps that this one follows for each one.
    rest: Duration,
}

/// When each step can begin.
pub(super) type Windows<'a> = BTreeMap<&'a Name, Window>;

impl Window {
    /// Whether the file alone says when it begins.
    pub(super) fn is_certain(&self) -> bool {
        self.first == self.last && !self.is_open
    }

    /// What to say if the run can stop before it begins.
    pub(super) fn misses(&self, stop: Duration) -> Option<&'static str> {
        if self.first >= stop {
            Some("this step never happens, because the run stops first")
        } else if self.last >= stop {
            Some(
                "the run can stop before this step begins, so make the range shorter or stop later",
            )
        } else {
            None
        }
    }
}

impl StepFile {
    /// What a message about its beginning is about.
    pub(super) fn start_place(&self) -> Location {
        let names = [&self.after, &self.with, &self.each_after];
        let names = names.into_iter().flatten().map(|name| name.referenced);
        let at = self.at.as_ref().map(|at| at.referenced);
        let when = self.when.as_ref().map(|when| when.referenced);
        let mut places = at.into_iter().chain(names).chain(when);
        places.next().unwrap_or(self.action.referenced)
    }

    /// The step that has to begin before this one.
    pub(super) fn named(&self) -> Option<&Spanned<Name>> {
        let names = [&self.after, &self.with, &self.each_after];
        names.into_iter().flatten().next()
    }

    /// Makes its times those of a run to which it is added now.
    pub(super) fn move_to(&mut self, now: Duration) {
        self.not_before = now;
        if let Some(at) = &mut self.at {
            at.value = at.value.later(now);
        } else if self.named().is_none()
            && let Some(when) = &self.when
        {
            let now = SpanFile::Fixed(Time(now));
            self.at = Some(Spanned::new(now, when.referenced));
        }
    }

    /// The earliest moment at which it can begin, as far as this step alone says it.
    pub(super) fn earliest(&self) -> Duration {
        let at = self.at.as_ref();
        at.map_or_default(|at| at.value.span().from)
    }

    pub(super) fn start(&self) -> Start {
        let span = |found: Option<&Spanned<SpanFile>>| {
            found.map_or_else(Span::default, |found| found.value.span())
        };
        let name = |name: &Spanned<Name>| name.value.clone();
        let from = if let Some(step) = &self.after {
            Anchor::After(name(step))
        } else if let Some(step) = &self.with {
            Anchor::With(name(step))
        } else if let Some(step) = &self.each_after {
            Anchor::EachAfter(name(step))
        } else {
            Anchor::At(span(self.at.as_ref()))
        };
        let when = self.when.as_ref().map(|when| When {
            event: when.value.event(),
            nth: when.value.nth.as_ref().map_or(1, |nth| nth.value),
            within: self.within.as_ref().map(|within| within.value.0),
        });
        Start {
            from,
            when,
            wait: span(self.wait.as_ref()),
        }
    }

    /// Reports keys that say nothing about its beginning, or too much.
    pub(super) fn check_start(&self, problems: &mut Problems) {
        let anchors = [
            ("at", self.at.as_ref().map(|at| at.referenced)),
            ("after", self.after.as_ref().map(|step| step.referenced)),
            ("with", self.with.as_ref().map(|step| step.referenced)),
            (
                "each_after",
                self.each_after.as_ref().map(|step| step.referenced),
            ),
        ];
        let mut found = anchors.into_iter().filter_map(|(key, at)| Some((key, at?)));
        match (found.next(), found.next()) {
            (Some((one, _)), Some((other, at))) => {
                problems.add(at, format!("`{one}` and `{other}` exclude each other"));
            }
            (None, _) if self.when.is_none() => {
                let message = "this step needs `at`, `after`, `with`, `each_after` or `when` to \
                               say when it begins";
                problems.add(self.action.referenced, message.to_owned());
            }
            (Some(("each_after", _)), None) => {
                if let Some(when) = &self.when {
                    let message = "`when` waits for everybody together, so it does not go with \
                                   `each_after`";
                    problems.add(when.referenced, message.to_owned());
                }
            }
            _ => {}
        }
        if let (Some(_), None, Some(wait)) = (&self.at, &self.when, &self.wait) {
            let message = "add this to `at` instead, because nothing else decides when it begins";
            problems.add(wait.referenced, message.to_owned());
        }
        if let (None, Some(within)) = (&self.when, &self.within) {
            let message = "`within` only belongs to `when`".to_owned();
            problems.add(within.referenced, message);
        }
        if let Some(within) = self.within.as_ref().filter(|time| time.value.0.is_zero()) {
            let message = "`within` has to be more than zero".to_owned();
            problems.add(within.referenced, message);
        }
        for span in [&self.at, &self.wait, &self.lasts] {
            SpanFile::check(span.as_ref(), problems);
        }
    }
}

fn is_of_limit(name: &str) -> bool {
    limit_rows().any(|rows| rows.names.contains(&name))
}

/// Where a link with this limit is.
const fn on_interface(limit: EventLimit) -> Option<FaultInterface> {
    match limit {
        EventLimit::N2 => Some(FaultInterface::N2),
        EventLimit::N3 => Some(FaultInterface::N3),
        EventLimit::N4 => Some(FaultInterface::N4),
        EventLimit::N6 => Some(FaultInterface::N6),
        EventLimit::Xn => Some(FaultInterface::Xn),
        _ => None,
    }
}

impl WhenFile {
    /// Reports keys that this kind of event does not have.
    fn check_keys(&self, problems: &mut Problems) {
        let kind = self.kind.value.0;
        let peer = self.peer.as_ref().map(|peer| peer.referenced);
        let interface = self
            .interface
            .as_ref()
            .map(|interface| interface.referenced);
        let limit = self.limit.as_ref().map(|limit| limit.referenced);
        let no_report = |key| format!("a report has no `{key}`, only a message has one");
        let wrong = match kind {
            SeenKind::Reported => [
                peer.map(|at| (at, no_report("peer"))),
                interface.map(|at| (at, no_report("interface"))),
            ],
            SeenKind::Limit => {
                let message = "a limit has no `interface`, use `limit` instead";
                [None, interface.map(|at| (at, message.to_owned()))]
            }
            SeenKind::Sent | SeenKind::Received => [None, None],
        };
        let limit = limit.filter(|_| kind != SeenKind::Limit);
        let limit = limit.map(|at| (at, "only `kind: limit` has a `limit`".to_owned()));
        for (at, message) in wrong.into_iter().chain([limit]).flatten() {
            problems.add(at, message);
        }
    }

    fn event(&self) -> EventPattern {
        let name = |name: &Option<Spanned<Name>>| name.as_ref().map(|name| name.value.clone());
        EventPattern {
            kind: self.kind.value.0,
            name: self.name.as_ref().map(|name| name.value.clone()),
            node: name(&self.node),
            peer: name(&self.peer),
            interface: self.interface.as_ref().map(|found| found.value.0),
            limit: self.limit.as_ref().map(|limit| limit.value.0),
        }
    }
}

impl File {
    /// When each step can begin. A step is missing if it waits for one that does not exist, or in a
    /// circle, or for one that does.
    pub(super) fn windows(&self) -> Windows<'_> {
        let mut windows = BTreeMap::<_, Window>::new();
        let steps: Vec<_> = self.timeline.iter().collect();
        for number in in_order(&self.named_steps()) {
            let (name, step) = steps[number];
            let other = step.named();
            let before = other.and_then(|other| windows.get(&other.value).copied());
            if other.is_some() && before.is_none() {
                continue;
            }
            let Start { from, when, wait } = step.start();
            let ([first, last], over) = match (from, before) {
                (Anchor::At(at), _) => ([at.from, at.longest()], None),
                (Anchor::After(_), Some(before)) => (before.over, None),
                (Anchor::EachAfter(_), Some(before)) => {
                    ([before.first, before.last], Some(before.over))
                }
                (_, Some(before)) => ([before.first, before.last], None),
                (_, None) => continue,
            };
            let wait = [wait.from, wait.longest()];
            // What it counts from can be long over if it was added to a run.
            let begins = |times: [Duration; 2]| {
                [0, 1].map(|end| times[end].saturating_add(wait[end]).max(step.not_before))
            };
            let [first, last] = begins([first, last]);
            let over = over.map_or([first, last], begins);
            let own = Self::length(step);
            let [shortest, longest] = own.unwrap_or_else(|| {
                let of_one = step.length(Some(1)).unwrap_or_default();
                [of_one.saturating_sub(step.slack()), of_one]
            });
            let before_it = before.filter(|_| step.each_after.is_some());
            let rest = before_it.map_or_default(|before| before.rest);
            // A phone that misbehaves does its rounds by itself, and can do so until the run ends.
            let rounds = step.repeat().map_or_default(|_| step.last_round());
            let lasts = step.lasts.as_ref();
            let lasts = lasts.map_or_else(Span::default, |lasts| lasts.value.span());
            let length =
                [(shortest, lasts.from), (longest, lasts.longest())].map(|(own, lasts)| {
                    own.saturating_add(step.rest())
                        .saturating_add(step.last_round())
                        .saturating_add(lasts)
                });
            let window = Window {
                first,
                last,
                is_open: when.is_some()
                    || before.is_some_and(|before| {
                        before.is_open || (before.is_over_open && step.with.is_none())
                    }),
                is_over_open: own.is_none(),
                is_each: step.each_after.is_some(),
                rank: 0,
                done: over[1]
                    .saturating_sub(rest)
                    .saturating_add(rounds)
                    .saturating_add(longest),
                rest: rest.saturating_add(step.rest()),
                over: [0, 1].map(|end| over[end].saturating_add(length[end])),
            };
            windows.insert(name, window);
        }
        for (rank, number) in self.in_order().into_iter().enumerate() {
            if let Some(window) = windows.get_mut(steps[number].0) {
                window.rank = rank;
            }
        }
        windows
    }

    /// The number of the step that each step names.
    fn named_steps(&self) -> Vec<Option<usize>> {
        let numbers: BTreeMap<_, _> = self.timeline.keys().zip(0..).collect();
        let named = self.timeline.values().map(|step| {
            let named = step.named()?;
            numbers.get(&named.value).copied()
        });
        named.collect()
    }

    /// The numbers of the steps, in the order of those at the same moment. What a run has already
    /// comes before what is added to it.
    fn in_order(&self) -> Vec<usize> {
        let steps: Vec<_> = self.timeline.iter().collect();
        let mut by_age: Vec<_> = (0..steps.len()).collect();
        by_age.sort_by_key(|number| {
            let age = self.numbers.get(steps[*number].0).copied();
            (age.unwrap_or(u32::MAX), *number)
        });
        let mut ages = vec![0; steps.len()];
        for (age, number) in by_age.iter().enumerate() {
            ages[*number] = age;
        }
        let all_named = self.named_steps();
        let named = by_age.iter().map(|number| {
            let named = all_named[*number]?;
            let can_meet = (steps[*number].1.start()).can_meet(steps[named].1.is_together());
            can_meet.then(|| ages[named])
        });
        let order = in_order(&named.collect::<Vec<_>>());
        order.into_iter().map(|age| by_age[age]).collect()
    }

    /// Reports steps that wait for something that never comes.
    pub(super) fn check_starts(&self, problems: &mut Problems) {
        let named = self.named_steps();
        let steps: Vec<_> = self.timeline.iter().collect();
        for (_, step) in &steps {
            step.check_start(problems);
            if let Some(other) = step.named()
                && !self.timeline.contains_key(&other.value)
            {
                let message = format!("there is no step named {}", other.value);
                problems.add(other.referenced, message);
            }
            if let Some(when) = &step.when {
                self.check_event(&when.value, problems);
            }
            if let Some(other) = &step.each_after
                && let Some(before) = self.timeline.get(&other.value)
                && !self.can_share_members(step, before)
            {
                let message = format!(
                    "nobody who does this step does {} too, so use `after` instead",
                    other.value
                );
                problems.add(other.referenced, message);
            }
            if let Some(other) = step.each_after.as_ref().or(step.after.as_ref())
                && let Some(before) = self.timeline.get(&other.value)
                && before.goes_on()
            {
                let message = format!(
                    "{} goes on until the run ends, so give it `times` or use `with`",
                    other.value
                );
                problems.add(other.referenced, message);
            }
        }
        let mut is_told = vec![false; steps.len()];
        for number in in_order(&named) {
            is_told[number] = true;
        }
        for start in 0..steps.len() {
            if is_told[start] {
                continue;
            }
            // Goes on until it comes back to somewhere. What came before that only waits for the
            // circle.
            let mut path = Vec::new();
            let mut next = Some(start);
            while let Some(number) = next.filter(|number| !is_told[*number]) {
                is_told[number] = true;
                path.push(number);
                next = named[number];
            }
            let Some(begin) = path.iter().position(|number| Some(*number) == next) else {
                continue;
            };
            let circle = &path[begin..];
            let members: Vec<_> = circle
                .iter()
                .map(|number| steps[*number].0.as_str())
                .collect();
            let message = match members[..] {
                [_] => "a step cannot wait for itself".to_owned(),
                _ => format!(
                    "these steps wait for each other, so none begins: {}",
                    members.join(", ")
                ),
            };
            let (_, step) = steps[circle[0]];
            problems.add(step.start_place(), message);
        }
    }

    /// Whether a run of this file has such a node.
    fn has(&self, kind: Kind) -> bool {
        match kind {
            Kind::Phone => !self.phones.is_empty() || !self.groups.is_empty(),
            Kind::Gnb => !self.gnbs.is_empty(),
            Kind::Other(name) => {
                let is_function = self.functions().any(|function| function == name);
                is_function || name == TIMELINE
            }
            Kind::Upf | Kind::Server => true,
        }
    }

    /// Whether two gNBs talk over Xn, which only those of moving phones do.
    fn has_xn(&self) -> bool {
        let mut groups = self.groups.values();
        self.radio.is_some()
            && groups.any(|group| group.place().is_some() && group.gnbs.value.len() > 1)
    }

    /// Whether a cell has a limit, from the start or because of a step.
    fn can_limit_cells(&self) -> bool {
        let usual = self.usual_limits().all;
        let mut gnbs = self.gnbs.values();
        let mut steps = self.timeline.values();
        gnbs.any(|gnb| gnb.limits(&usual).cell != CellLimits::default())
            || steps.any(|step| step.word() == ActionWord::ChangeLimits)
    }

    /// Whether a step gives something the limit of these rows. A share is only of a limit that there is without the
    /// step.
    fn sets(
        &self,
        change: &LimitChange,
        rows: &LimitRows,
        [node, peer]: [Option<&Name>; 2],
    ) -> bool {
        const fn is_new<T: Copy>(change: Option<NewLimit<T>>) -> bool {
            matches!(change, Some(NewLimit::Is(_)))
        }
        let LimitRows { limit, .. } = *rows;
        match change {
            LimitChange::Cell { gnb, change } => {
                node.is_none_or(|node| node == gnb)
                    && match limit {
                        EventLimit::Downlink => is_new(change.downlink),
                        EventLimit::Uplink => is_new(change.uplink),
                        EventLimit::Phones => is_new(change.phones),
                        _ => false,
                    }
            }
            LimitChange::Links {
                interface,
                from,
                to,
                change,
            } => {
                let is_end = |end: &Option<Name>, wanted: Option<&Name>, kind| {
                    end.as_ref().is_none_or(|end| {
                        wanted.is_none_or(|wanted| wanted == end)
                            // A name that nothing has is a mistake of that step.
                            && self.kind_of_event(end).is_none_or(|found| found == kind)
                    })
                };
                on_interface(limit) == Some(*interface)
                    && is_new(change.rate)
                    && is_end(from, node, rows.node)
                    && rows.peer.is_none_or(|kind| is_end(to, peer, kind))
            }
            // Other steps and the file have a part in it.
            LimitChange::Function { .. } => false,
        }
    }

    /// Whether something waits at the limit of these rows, from the start or because of a step. `ends` are the node and
    /// the peer that they have to name.
    fn can_be_full(&self, rows: &LimitRows, ends: [Option<&Name>; 2]) -> bool {
        let LimitRows { limit, .. } = *rows;
        let [node, peer] = ends;
        let is_function = |name: &Name| self.function(name).is_some();
        let mut steps = self.timeline.values();
        let is_set = steps.any(|step| match step.limit_change(is_function) {
            Some(change) => self.sets(&change, rows, ends),
            // Such a step has a mistake of its own.
            None => step.word() == ActionWord::ChangeLimits,
        });
        if is_set {
            return true;
        }
        let usual = self.usual_limits();
        let gnbs = || {
            self.gnbs
                .iter()
                .map(|(name, gnb)| (name, gnb.limits(&usual.all)))
        };
        let in_cell = |has: fn(&CellLimits) -> bool| {
            gnbs().any(|(name, limits)| node.is_none_or(|node| node == name) && has(&limits.cell))
        };
        let on_link = || {
            let Some(interface) = on_interface(limit) else {
                return false;
            };
            let has = |links: &BTreeMap<_, crate::LinkLimits>| {
                links
                    .get(&interface)
                    .is_some_and(|link| link.rate.is_some())
            };
            // On Xn, the limits of the gNB that sends count.
            let gnb = match (limit, rows.node) {
                (EventLimit::N4 | EventLimit::N6, _) => return has(&usual.all.links),
                (_, Kind::Gnb) => node,
                _ => peer,
            };
            gnbs().any(|(name, limits)| gnb.is_none_or(|gnb| gnb == name) && has(&limits.links))
        };
        let at_function = |waits: fn(MakesWait) -> bool| {
            let mut functions: BTreeSet<_> = usual.functions.keys().collect();
            functions.extend(self.timeline.values().filter_map(|step| {
                match step.limited(is_function) {
                    Some(Place::Function(name)) => Some(name),
                    _ => None,
                }
            }));
            let mut functions = functions.into_iter();
            functions.any(|name| {
                let limits = usual.functions.get(name);
                node.is_none_or(|node| node == name) && waits(self.makes_wait(name, limits))
            })
        };
        match limit {
            EventLimit::Downlink => in_cell(|cell| cell.downlink.is_some()),
            EventLimit::Uplink => in_cell(|cell| cell.uplink.is_some()),
            EventLimit::Phones => in_cell(|cell| cell.phones.is_some()),
            EventLimit::N2 | EventLimit::N3 | EventLimit::N4 | EventLimit::N6 | EventLimit::Xn => {
                on_link()
            }
            EventLimit::Function => at_function(MakesWait::makes_messages_wait),
            EventLimit::UserPlane => at_function(MakesWait::makes_packets_wait),
        }
    }

    /// What kind of node an event with this name is about.
    fn kind_of_event(&self, name: &Name) -> Option<Kind> {
        if self.groups.contains_key(name) {
            return Some(Kind::Phone);
        }
        if name.as_str() == TIMELINE {
            return Some(Kind::Other(TIMELINE));
        }
        self.kind_of(name)
    }

    /// The least and the most time from the beginning of a round until the last one has begun.
    /// `None` if only the run knows how many are in a queue.
    fn length(step: &StepFile) -> Option<[Duration; 2]> {
        let longest = step.length(step.most())?;
        let shortest = if step.has_exact_number() {
            longest
        } else {
            step.length(Some(1))?
        };
        Some([shortest.saturating_sub(step.slack()), longest])
    }

    /// What the rows of limits are called that fit. `None` if nothing sets such a limit, which it reports.
    fn names_at_limits(
        &self,
        when: &WhenFile,
        [node, peer]: [Option<Kind>; 2],
        problems: &mut Problems,
    ) -> Option<Vec<&'static [&'static str]>> {
        let limit = when.limit.as_ref().map(|limit| limit.value.0);
        let rows = limit_rows().filter(|rows| {
            limit.is_none_or(|limit| limit == rows.limit)
                && node.is_none_or(|node| node == rows.node)
                && (peer.is_none() || peer == rows.peer)
                && self.has(rows.node)
                && rows.peer.is_none_or(|peer| self.has(peer))
                && (rows.limit != EventLimit::Xn || self.has_xn())
        });
        let mut rows: Vec<_> = rows.collect();
        let is_possible = !rows.is_empty();
        let ends = [&when.node, &when.peer].map(|end| end.as_ref().map(|end| &end.value));
        rows.retain(|rows| self.can_be_full(rows, ends));
        if is_possible && rows.is_empty() {
            let message = "nothing sets this limit, neither `limits` nor a step";
            problems.add(when.kind.referenced, message.to_owned());
            return None;
        }
        Some(rows.iter().map(|rows| rows.names).collect())
    }

    /// Reports an event that no node in this file can have.
    fn check_event(&self, when: &WhenFile, problems: &mut Problems) {
        if let Some(nth) = when.nth.as_ref().filter(|nth| nth.value == 0) {
            let message = "`nth` has to be more than zero".to_owned();
            problems.add(nth.referenced, message);
        }
        let mut kinds = [None, None];
        for (kind, name) in kinds.iter_mut().zip([&when.node, &when.peer]) {
            let Some(name) = name else { continue };
            *kind = self.kind_of_event(&name.value);
            if kind.is_none() {
                let message = format!("there is no node or group named {}", name.value);
                problems.add(name.referenced, message);
                return;
            }
        }
        let [node, peer] = kinds;
        let is_kind = |wanted: Option<Kind>, kind| wanted.is_none_or(|wanted| wanted == kind);
        let seen = when.kind.value.0;
        when.check_keys(problems);
        let known: Vec<_> = if seen == SeenKind::Limit {
            let Some(known) = self.names_at_limits(when, kinds, problems) else {
                return;
            };
            known
        } else if seen == SeenKind::Reported {
            let reports = REPORTS.iter();
            let reports =
                reports.filter(|reports| is_kind(node, reports.node) && self.has(reports.node));
            reports.map(|reports| reports.names).collect()
        } else {
            let interface = when.interface.as_ref().map(|found| found.value.0);
            let fits = |exchange: &&Exchange| {
                let [one, other] = if seen == SeenKind::Sent {
                    [exchange.from, exchange.to]
                } else {
                    [exchange.to, exchange.from]
                };
                interface.is_none_or(|interface| interface == exchange.interface)
                    && is_kind(node, one)
                    && is_kind(peer, other)
                    && self.has(one)
                    && self.has(other)
                    && (exchange.interface != EventInterface::Xn || self.has_xn())
            };
            EXCHANGES
                .iter()
                .filter(fits)
                .map(|exchange| exchange.names)
                .collect()
        };
        let is_alone = match (&when.node, &when.peer) {
            (Some(node), Some(peer)) => {
                node.value == peer.value && !self.groups.contains_key(&node.value)
            }
            _ => false,
        };
        if known.is_empty() || is_alone {
            let message = "no such event can happen between these nodes in this scenario";
            problems.add(when.kind.referenced, message.to_owned());
            return;
        }
        let Some(name) = &when.name else { return };
        let mut names: Vec<_> = known.concat();
        if seen == SeenKind::Sent || !self.can_limit_cells() {
            names.retain(|name| *name != NOT_SENT);
        }
        if names.contains(&name.value.as_str()) {
            return;
        }
        names.sort_unstable();
        names.dedup();
        let is_message = matches!(seen, SeenKind::Sent | SeenKind::Received);
        let interface = when.interface.as_ref().map(|found| found.value.0);
        let is_encrypted = is_message
            && interface.is_none_or(|interface| interface == EventInterface::N1)
            && ENCRYPTED.contains(&name.value.as_str());
        let mut steps = self.timeline.values();
        if is_encrypted && steps.any(|step| step.word() == ActionWord::Malformed) {
            // Such a phone also sends these without any protection.
            return;
        }
        let message = if is_encrypted {
            format!(
                "{} is always encrypted, so its row in the event tables has no name. Wait for a \
                 report instead, such as `{{kind: reported, name: Registered}}`",
                name.value
            )
        } else if seen == SeenKind::Reported && is_of_limit(&name.value) {
            format!(
                "{} is about a limit, so wait for it with `kind: limit`",
                name.value
            )
        } else if names.is_empty() {
            "these messages have no names in the event tables".to_owned()
        } else {
            let known = names.join(", ");
            format!(
                "nothing here is called {}, expected one of {known}",
                name.value
            )
        };
        problems.add(name.referenced, message);
    }
}
