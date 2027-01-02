//! What core functions can do: `functions` in the section `limits`, and the step `change_limits` for one of them.

use rusty_core_types::Gather as _;
use std::ops::RangeInclusive;
use std::time::Duration;

use rusty_core_types::collections::{BTreeMap, BTreeSet};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Location;

use super::limits::{
    Changed, ChangedSchema, LimitSchema, OrNone, Place, Value, new, or_usual, share, short_queue,
    time_or_usual, useless_queue, written_at,
};
use super::values::{Rate, Size};
use super::{File, Problems, SchemaMap, Time, place, present, without_default};
use crate::{
    EXCHANGES, EventInterface, FunctionChange, FunctionLimits, Kind, Name, NewLimit,
    UserPlaneChange, UserPlaneLimits,
    events::{AMF, SMF},
    faults::UPF,
    limits::{ASK_GNBS, BACK_OFF, MIN_QUEUE, TELL_OTHERS},
    spanned::Spanned,
};

/// How many messages a function handles at the same time if the file does not say it.
const AT_ONCE: u32 = 1;
/// What a queue of messages does nothing without.
const NEEDS_TIME: &str = "`time` or `times`, or with `at_once: none`";
/// What the AMF can tell phones (TS 24.008 table 10.5.163).
const BACK_OFFS: RangeInclusive<Duration> = Duration::from_secs(2)..=Duration::from_mins(186);
/// What the SMF can tell phones, as far as it makes sense for a run (TS 24.008 table 10.5.163a).
const SESSION_BACK_OFFS: RangeInclusive<Duration> =
    Duration::from_secs(2)..=Duration::from_hours(31);
/// Our choice, so that the AMF does not only talk to gNBs.
const SHORTEST_ASK: Duration = Duration::from_millis(10);
const NEEDS_SPEED: &str = "`packets` or `rate`";

/// What a core function can do.
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "FunctionLimits")]
pub(super) struct FunctionFile {
    /// How many messages it handles at the same time. `none` for any number.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Count>", extend("default" = 1))]
    at_once: Option<Spanned<OrNone<Count>>>,
    /// How long it needs for each message. It answers when this is over.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Time>", transform = without_default)]
    time: Option<Spanned<OrNone<Time>>>,
    /// How long it needs for some messages instead, by their names in the event tables.
    #[serde(default)]
    #[schemars(with = "SchemaMap<String, LimitSchema<Time>>")]
    times: BTreeMap<String, Spanned<OrNone<Time>>>,
    /// How many messages can wait. One more is lost.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Count>", transform = without_default)]
    queue: Option<Spanned<OrNone<Count>>>,
    /// Only for the AMF and the SMF: the most that phones stay away that the AMF turns away while it is full, or wait for a
    /// data session that the SMF refuses then. It chooses a time from half of this on for each. `none` if it turns nobody
    /// away.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Time>", extend("default" = "30min"))]
    back_off: Option<Spanned<OrNone<Time>>>,
    /// Only for the AMF: how long it waits, while it is full and until it has recovered, before it asks the gNBs to turn
    /// away more or fewer phones. `none` if it does not ask them.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Time>", extend("default" = "1s"))]
    ask_gnbs: Option<Spanned<OrNone<Time>>>,
    /// Not for the AMF: how long the function waits, while it is full and until it has recovered, before its answers ask
    /// other functions to hold back more or fewer new phones and data sessions. `none` if they do not ask that.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Time>", extend("default" = "1s"))]
    tell_others: Option<Spanned<OrNone<Time>>>,
    /// What a UPF can do with user packets, in both directions together. They do not count above.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "UserPlaneFile", transform = without_default)]
    user_plane: Option<Spanned<UserPlaneFile>>,
}

#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "UserPlaneLimits")]
struct UserPlaneFile {
    /// Packets in each second, whatever their size.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Packets>", transform = without_default)]
    packets: Option<Spanned<OrNone<Packets>>>,
    /// How much it carries, with the headers of tunnels.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Rate>", transform = without_default)]
    rate: Option<Spanned<OrNone<Rate>>>,
    /// How much can wait. What finds no room is lost. At least 2kB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Size>", transform = without_default)]
    queue: Option<Spanned<OrNone<Size>>>,
}

/// What a step with `change_limits` makes of `user_plane`. What is absent stays as before.
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "UserPlaneChange")]
pub(super) struct UserPlaneChangeFile {
    /// Packets in each second.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Packets>", transform = without_default)]
    packets: Option<Spanned<Changed<Packets>>>,
    /// How much it carries.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Rate>", transform = without_default)]
    rate: Option<Spanned<Changed<Rate>>>,
    /// How much can wait.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ChangedSchema<Size>", transform = without_default)]
    queue: Option<Spanned<Changed<Size>>>,
}

/// A number, at least 1.
#[derive(Clone, Copy, JsonSchema)]
pub(super) struct Count(#[schemars(range(min = 1))] u32);

/// Packets per second, at least 1.
#[derive(Clone, Copy, JsonSchema)]
struct Packets(#[schemars(range(min = 1))] u64);

/// What fits into a queue: an amount of data for cells and links, a number of messages for a function.
#[derive(Clone, Copy, JsonSchema)]
#[schemars(untagged)]
pub(super) enum Room {
    Octets(Size),
    Messages(Count),
}

impl Value for Count {
    type Number = u32;

    fn number(self) -> u32 {
        self.0
    }

    fn read(text: &str) -> Result<Self, String> {
        Err(no_number(text))
    }

    fn read_number(number: u64) -> Result<Self, String> {
        let number = above_zero(number)?;
        let number = u32::try_from(number);
        number
            .map(Self)
            .map_err(|_| "this is more than 4294967295".to_owned())
    }
}

impl Value for Packets {
    type Number = u64;

    fn number(self) -> u64 {
        self.0
    }

    fn read(text: &str) -> Result<Self, String> {
        Err(no_number(text))
    }

    fn read_number(number: u64) -> Result<Self, String> {
        above_zero(number).map(Self)
    }
}

impl Value for Room {
    type Number = u64;

    fn number(self) -> u64 {
        match self {
            Self::Octets(size) => size.0,
            Self::Messages(count) => count.0.into(),
        }
    }

    fn read(text: &str) -> Result<Self, String> {
        Size::read(text).map(Self::Octets)
    }

    fn read_number(number: u64) -> Result<Self, String> {
        Count::read_number(number).map(Self::Messages)
    }
}

fn no_number(text: &str) -> String {
    format!("invalid number {text:?}, expected a whole one")
}

fn above_zero(number: u64) -> Result<u64, String> {
    if number == 0 {
        return Err("this has to be more than zero".to_owned());
    }
    Ok(number)
}

impl FunctionFile {
    fn limits(&self) -> FunctionLimits {
        let time = time_or_usual(self.time.as_ref(), None);
        let of_one = |written| or_usual(Some(written), None).unwrap_or_default();
        let times = self.times.iter();
        let times = times.map(|(name, written)| (name.clone(), of_one(written)));
        // It makes no difference whether a file spells out what holds anyway.
        let times: Vec<_> = times
            .filter(|(_, own)| *own != time.unwrap_or_default())
            .collect();
        let user_plane = self.user_plane.as_ref().map(|written| &written.value);
        let user_plane = user_plane.map(|written| UserPlaneLimits {
            packets: or_usual(written.packets.as_ref(), None),
            rate: or_usual(written.rate.as_ref(), None),
            queue: or_usual(written.queue.as_ref(), None),
        });
        FunctionLimits {
            at_once: or_usual(self.at_once.as_ref(), Some(AT_ONCE)),
            time,
            times,
            queue: or_usual(self.queue.as_ref(), None),
            back_off: unless_usual(self.back_off.as_ref(), BACK_OFF),
            ask_gnbs: unless_usual(self.ask_gnbs.as_ref(), ASK_GNBS),
            tell_others: unless_usual(self.tell_others.as_ref(), TELL_OTHERS),
            user_plane: user_plane.unwrap_or_default(),
        }
    }

    fn check(&self, name: &Name, kind: Kind, problems: &mut Problems) {
        let known = messages_to(kind);
        for (message, written) in &self.times {
            if !known.contains(message.as_str()) {
                let known: Vec<_> = known.iter().copied().collect();
                let message = format!(
                    "{name} gets no message named {message}, only {}",
                    known.join(", ")
                );
                problems.add(written.referenced, message);
            }
        }
        if let Some(back_off) = &self.back_off {
            let at = back_off.referenced;
            let is_wrong = |possible: RangeInclusive<Duration>| matches!(back_off.value, OrNone::Is(Time(time)) if !possible.contains(&time));
            let problem = match kind {
                AMF if is_wrong(BACK_OFFS) => Some(
                    "phones can be told to stay away for `2s` to `186min`, or `none`".to_owned(),
                ),
                SMF if is_wrong(SESSION_BACK_OFFS) => {
                    Some("phones can be told to wait for `2s` to `31h`, or `none`".to_owned())
                }
                AMF | SMF => None,
                _ => Some(format!(
                    "{name} turns no phones away, only the AMF and the SMF do"
                )),
            };
            if let Some(problem) = problem {
                problems.add(at, problem);
            }
        }
        if let Some(ask_gnbs) = &self.ask_gnbs {
            let at = ask_gnbs.referenced;
            if kind != AMF {
                problems.add(at, format!("{name} asks no gNBs, only the AMF does"));
            } else if matches!(ask_gnbs.value, OrNone::Is(Time(time)) if time < SHORTEST_ASK) {
                let message = "the AMF asks the gNBs again after `10ms` at least, or `none`";
                problems.add(at, message.to_owned());
            }
        }
        if let Some(tell_others) = &self.tell_others {
            let at = tell_others.referenced;
            if kind == AMF {
                let message =
                    "the AMF tells no functions to hold back, but asks the gNBs with `ask_gnbs`";
                problems.add(at, message.to_owned());
            } else if matches!(tell_others.value, OrNone::Is(Time(time)) if time < SHORTEST_ASK) {
                let message = format!("{name} asks others again after `10ms` at least, or `none`");
                problems.add(at, message);
            }
        }
        let Some(user_plane) = &self.user_plane else {
            return;
        };
        if kind != Kind::Upf {
            problems.add(user_plane.referenced, no_user_plane(name));
        }
        if let Some(Spanned {
            value: OrNone::Is(size),
            referenced: at,
        }) = &user_plane.value.queue
            && size.0 < MIN_QUEUE
        {
            problems.add(*at, short_queue());
        }
    }

    /// The queues where nothing waits, and what is missing for that.
    pub(super) fn useless_queues(&self, can_wait: CanWait) -> [Option<(Location, String)>; 2] {
        let messages = written_at(self.queue.as_ref());
        let messages = messages.filter(|_| !can_wait.messages);
        let user_plane = self.user_plane.as_ref();
        let packets = user_plane.and_then(|written| written_at(written.value.queue.as_ref()));
        let packets = packets.filter(|_| !can_wait.packets);
        [
            messages.map(|at| (at, useless_queue(NEEDS_TIME))),
            packets.map(|at| (at, useless_queue(NEEDS_SPEED))),
        ]
    }
}

/// Whether messages and user packets can wait at a function.
#[derive(Clone, Copy, Default)]
pub(super) struct CanWait {
    pub(super) messages: bool,
    pub(super) packets: bool,
}

/// A time of the AMF. Zero stands for `none`. It makes no difference whether a file spells out what holds anyway.
fn unless_usual(written: Option<&Spanned<OrNone<Time>>>, usual: Duration) -> Option<Duration> {
    let time = or_usual(Some(written?), None).unwrap_or_default();
    (time != usual).then_some(time)
}

/// What makes messages or user packets wait at a function.
#[derive(Clone, Copy, Default)]
pub(super) struct MakesWait {
    /// Messages take time.
    time: bool,
    /// Only so many messages are handled at once.
    at_once: bool,
    /// User packets have a maximum per second, and their octets.
    speed: [bool; 2],
}

impl MakesWait {
    fn of(limits: &FunctionLimits) -> Self {
        Self {
            time: limits.time.is_some_and(|time| !time.is_zero())
                || limits.times.iter().any(|(_, time)| !time.is_zero()),
            at_once: limits.at_once.is_some(),
            speed: [
                limits.user_plane.packets.is_some(),
                limits.user_plane.rate.is_some(),
            ],
        }
    }

    /// What one of both has.
    const fn or(self, other: Self) -> Self {
        Self {
            time: self.time || other.time,
            at_once: self.at_once || other.at_once,
            speed: [
                self.speed[0] || other.speed[0],
                self.speed[1] || other.speed[1],
            ],
        }
    }

    const fn lets_wait(self) -> CanWait {
        CanWait {
            messages: self.makes_messages_wait(),
            packets: self.makes_packets_wait(),
        }
    }

    /// The queue for user packets is another one.
    const fn makes_messages_wait(self) -> bool {
        self.time && self.at_once
    }

    const fn makes_packets_wait(self) -> bool {
        self.speed[0] || self.speed[1]
    }
}

fn check_packets(at: Location, octets: u64, has_speed: bool, problems: &mut Problems) {
    if octets < MIN_QUEUE {
        problems.add(at, short_queue());
    }
    if !has_speed {
        problems.add(at, useless_queue(NEEDS_SPEED));
    }
}

fn no_user_plane(name: &Name) -> String {
    format!("{name} handles no user packets, only a UPF does")
}

/// What the messages are called that a function gets and that take its time.
fn messages_to(function: Kind) -> BTreeSet<&'static str> {
    let exchanges = EXCHANGES.iter().filter(|exchange| {
        let carries_packets = matches!(exchange.interface, EventInterface::N3 | EventInterface::N6);
        exchange.to == function && !carries_packets && exchange.from != Kind::Other(super::TIMELINE)
    });
    let names = exchanges.flat_map(|exchange| exchange.names);
    // This one takes no time, because it is no message of the network.
    names.copied().filter(|name| *name != "N2Lost").gather()
}

impl File {
    /// What holds for the functions.
    pub(super) fn function_limits(&self) -> BTreeMap<Name, FunctionLimits> {
        let functions = self.limits.iter().flat_map(|limits| &limits.functions);
        let functions = functions.map(|(name, written)| (name.clone(), written.value.limits()));
        let usual = FunctionFile::default().limits();
        functions.filter(|(_, limits)| *limits != usual).gather()
    }

    pub(super) fn check_function_limits(&self, problems: &mut Problems) {
        let functions = self.limits.iter().flat_map(|limits| &limits.functions);
        for (name, written) in functions {
            if let Some(kind) = self.function(name) {
                written.value.check(name, kind, problems);
            } else {
                problems.add(written.referenced, no_function(self, name));
            }
        }
    }

    /// The names of all core functions.
    pub(super) fn function_names(&self) -> Vec<String> {
        let upfs = self.upfs().map(|upfs| upfs.keys().map(ToString::to_string));
        let usual = upfs.is_none().then(|| UPF.to_owned());
        let functions = self.functions().map(ToOwned::to_owned);
        functions
            .chain(upfs.into_iter().flatten())
            .chain(usual)
            .collect()
    }

    /// Its kind, if a core function has this name.
    pub(super) fn function(&self, name: &Name) -> Option<Kind> {
        (self.kind_of(name)).filter(|kind| matches!(kind, Kind::Upf | Kind::Other(_)))
    }

    /// What the steps for each function set, and so make messages and packets wait for.
    pub(super) fn steps_make_wait(&self) -> BTreeMap<&Name, MakesWait> {
        let is_function = |name: &Name| self.function(name).is_some();
        let mut found = BTreeMap::<_, MakesWait>::new();
        for step in self.timeline.values() {
            if let Some(Place::Function(name)) = step.limited(is_function) {
                let waits = found.entry(name).or_default();
                *waits = waits.or(step.limits().of_function.over(MakesWait::default()));
            }
        }
        found
    }

    /// Whether messages and packets can wait at each function, from the start or because of a step. A step may only do
    /// that together with others, but not with what it takes away itself.
    pub(super) fn functions_can_wait(&self) -> BTreeMap<Name, CanWait> {
        let is_function = |name: &Name| self.function(name).is_some();
        let none = MakesWait::of(&FunctionFile::default().limits());
        let usual = self.function_limits();
        let own = usual.iter();
        let own = own.map(|(name, limits)| (name.clone(), MakesWait::of(limits).lets_wait()));
        let mut found: BTreeMap<_, _> = own.gather();
        let steps = self.steps_make_wait();
        for step in self.timeline.values() {
            let Some(Place::Function(name)) = step.limited(is_function) else {
                continue;
            };
            let usual = usual.get(name).map_or(none, MakesWait::of);
            let others = steps.get(name).copied().unwrap_or_default();
            let waits = step.limits().of_function.over(usual).or(others).lets_wait();
            let can = found.entry(name.clone()).or_default();
            can.messages |= waits.messages;
            can.packets |= waits.packets;
        }
        found
    }
}

fn no_function(file: &File, name: &Name) -> String {
    let functions = file.function_names();
    format!(
        "the network has no function named {name}, only {}",
        functions.join(", ")
    )
}

/// The keys of a step with `change_limits`, for a function.
#[derive(Clone, Copy)]
pub(super) struct FunctionChangeFile<'a> {
    pub(super) at_once: Option<&'a Spanned<Changed<Count>>>,
    pub(super) time: Option<&'a Spanned<Changed<Time>>>,
    pub(super) queue: Option<&'a Spanned<Changed<Room>>>,
    pub(super) user_plane: Option<&'a Spanned<UserPlaneChangeFile>>,
}

impl FunctionChangeFile<'_> {
    pub(super) fn change(&self) -> FunctionChange {
        let user_plane = self.user_plane.map(|written| written.value.change());
        FunctionChange {
            at_once: new(self.at_once),
            time: new(self.time),
            queue: new(self.queue).map(|queue| match queue {
                NewLimit::Is(count) => NewLimit::Is(u32::try_from(count).unwrap_or(u32::MAX)),
                NewLimit::Share(percent) => NewLimit::Share(percent),
                NewLimit::None => NewLimit::None,
            }),
            user_plane: user_plane.unwrap_or_default(),
        }
    }

    /// What there is to wait for while it holds, if there is this without it. What it takes away is gone.
    fn over(&self, others: MakesWait) -> MakesWait {
        fn or<T: PartialEq>(change: Option<NewLimit<T>>, other: bool) -> bool {
            change.map_or(other, |change| change != NewLimit::None)
        }
        let takes_none = new(self.time) == Some(NewLimit::Is(Duration::ZERO));
        let user_plane = self.change().user_plane;
        MakesWait {
            time: !takes_none && or(new(self.time), others.time),
            at_once: or(new(self.at_once), others.at_once),
            speed: [
                or(user_plane.packets, others.speed[0]),
                or(user_plane.rate, others.speed[1]),
            ],
        }
    }

    /// Reports what makes no sense for this function, whose limits these are without the step. `steps` is what all
    /// steps for it set.
    pub(super) fn check(
        &self,
        (name, kind): (&Name, Kind),
        usual: Option<&FunctionLimits>,
        steps: MakesWait,
        problems: &mut Problems,
    ) {
        let none = FunctionFile::default().limits();
        let usual = usual.unwrap_or(&none);
        let packets = usual.user_plane;
        // Another step can set again what this one takes away.
        let waits = self.over(MakesWait::of(usual)).or(steps);
        let written = self.user_plane.map(|written| &written.value);
        let has_time = usual.time.is_some() || !usual.times.is_empty();
        let shares = [
            ("at_once", share(self.at_once), usual.at_once.is_some()),
            ("time", share(self.time), has_time),
            ("queue", share(self.queue), usual.queue.is_some()),
            (
                "packets",
                written.and_then(|it| share(it.packets.as_ref())),
                packets.packets.is_some(),
            ),
            (
                "rate",
                written.and_then(|it| share(it.rate.as_ref())),
                packets.rate.is_some(),
            ),
            (
                "queue",
                written.and_then(|it| share(it.queue.as_ref())),
                packets.queue.is_some(),
            ),
        ];
        for (key, at, has_it) in shares {
            if let Some(at) = at.filter(|_| !has_it) {
                let message = format!("{name} usually has no `{key}`, so there is no share of it");
                problems.add(at, message);
            }
        }
        if let Some(at) = place(self.user_plane) {
            // Another check says that only a UPF has this key.
            if kind == Kind::Upf && written.is_some_and(UserPlaneChangeFile::is_empty) {
                let message = "this changes nothing, so add one of `packets`, `rate`, `queue`";
                problems.add(at, message.to_owned());
            }
        }
        if let Some(queue) = self.queue {
            if matches!(queue.value, Changed::Is(Room::Octets(_))) {
                let message = "the queue of a function is a number of messages, such as 5000";
                problems.add(queue.referenced, message.to_owned());
            } else if matches!(queue.value, Changed::Is(_)) && !waits.makes_messages_wait() {
                problems.add(queue.referenced, useless_queue(NEEDS_TIME));
            }
        }
        if let Some(queue) = written.and_then(|written| written.queue.as_ref())
            && let Changed::Is(size) = queue.value
        {
            check_packets(
                queue.referenced,
                size.0,
                waits.makes_packets_wait(),
                problems,
            );
        }
    }
}

impl UserPlaneChangeFile {
    fn change(&self) -> UserPlaneChange {
        UserPlaneChange {
            packets: new(self.packets.as_ref()),
            rate: new(self.rate.as_ref()),
            queue: new(self.queue.as_ref()),
        }
    }

    const fn is_empty(&self) -> bool {
        self.packets.is_none() && self.rate.is_none() && self.queue.is_none()
    }
}
