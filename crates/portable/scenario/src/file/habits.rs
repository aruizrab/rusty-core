//! What phones do one after the other by themselves, and at which time of day, as written.

use std::time::Duration;

use rusty_core_codec::stream::MAX_STREAMS;
use rusty_core_types::{
    PduSessionId,
    collections::{BTreeMap, BTreeSet},
};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::Value as Json;
use serde_saphyr::Location;

use super::drawn::{self, Drawn, drawn, problem_of};
use super::profiles::{ProfileFile, without_time_of_day};
use super::traffic::{self, StreamFile, TrafficFile};
use super::{File, Percent, Problems, Time, without_default};
use crate::{
    DayPart, FirstBurst, GroupBehavior, GroupHabits, GroupStream, GroupTraffic, Misbehavior,
    MisbehaviorKind, Name, Value,
    yaml::{Node, WrongAt, Yaml},
};

/// The most behaviors of a profile. This is our choice.
pub(super) const MAX_BEHAVIORS: usize = 32;
/// The most parts of a day. This is our choice, one for each half an hour.
pub(super) const MAX_PARTS: usize = 48;
/// The least average length of a turn. This is our choice. With shorter ones, a run would mostly have
/// phones that change what they do.
const MIN_LASTS: Duration = Duration::from_secs(1);
const DAY: Duration = Duration::from_hours(24);
/// How much earlier or later a phone can begin its day. With more, some would be nearer to the next one.
const MAX_SHIFT: Duration = Duration::from_hours(12);

/// With `early_or_late`, hints look at so many phones that are spread evenly over that time. This is our choice.
const SHIFTS: u32 = 16;
/// All phones, for the share that sends something.
const WHOLE: u128 = 10_000;

/// A time of day, from "00:00" to "23:59".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
pub(super) struct TimeOfDay(
    #[schemars(with = "String", regex(pattern = r"^([01][0-9]|2[0-3]):[0-5][0-9]$"))]
    pub(super)  Duration,
);

impl TryFrom<String> for TimeOfDay {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let two = |digits: &str, below: u64| {
            let is_plain = digits.len() == 2 && digits.bytes().all(|digit| digit.is_ascii_digit());
            let number: u64 = digits.parse().ok().filter(|_| is_plain)?;
            (number < below).then_some(number)
        };
        let parts = text.split_once(':');
        let parts = parts.and_then(|(hours, minutes)| Some((two(hours, 24)?, two(minutes, 60)?)));
        let Some((hours, minutes)) = parts else {
            return Err(format!(
                "invalid time of day {text:?}, expected hours and minutes from \"00:00\" to \"23:59\""
            ));
        };
        Ok(Self(Duration::from_secs((hours * 60 + minutes) * 60)))
    }
}

/// Something that a phone does for a while.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the keys in the schema")]
#[schemars(rename = "Behavior", deny_unknown_fields)]
pub(super) struct BehaviorFile {
    /// How long a turn takes on average, at least "1s". Each turn has a random length. Needed if `habits` give the
    /// behavior less than 100% of some time.
    #[schemars(default, with = "Drawn<Time>", transform = without_default)]
    lasts: Option<Drawn<Time>>,
    /// What each phone sends and gets meanwhile: up to 32 streams by name. If absent, it rests, or does what
    /// `misbehave` says.
    #[schemars(
        default,
        with = "crate::file::SchemaMap<Name, StreamFile>",
        extend("minProperties" = 1, "maxProperties" = MAX_STREAMS),
        transform = without_default
    )]
    traffic: Option<TrafficFile>,
    /// What each phone does meanwhile that no honest one does. Then it has no `traffic`. When the turn is over, it
    /// registers again.
    #[schemars(default, with = "MisbehaveFile", transform = without_default)]
    misbehave: Option<MisbehaveFile>,
}

/// What a phone does that no honest one does, until its turn is over.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the keys in the schema")]
#[schemars(rename = "Misbehave", deny_unknown_fields)]
struct MisbehaveFile {
    /// What it does, as in a step.
    #[schemars(rename = "do")]
    word: MisbehaviorWord,
    /// The time between two messages, more than zero.
    every: Time,
}

/// The ways to misbehave, which steps have too.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the words in the schema")]
#[schemars(rename = "Misbehavior", rename_all = "snake_case")]
enum MisbehaviorWord {
    /// It sends again what it sent before.
    Replay,
    /// It asks to be registered, each time on a new connection, and never answers.
    Flood,
    /// It sends damaged and random messages, also with valid protection.
    Malformed,
    /// It protects messages with keys that the core does not have.
    WrongKeys,
    /// It says that it comes from another gNB, to take over the connection of a phone that does.
    TakeOver,
}

/// A part of the day.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the keys in the schema")]
#[schemars(rename = "PartOfDay", deny_unknown_fields)]
pub(super) struct PartFile {
    /// When it begins, such as "18:00". It lasts until the next one. Needed if there are several, and
    /// then the scenario needs `starts_at`.
    #[schemars(default, with = "TimeOfDay", transform = without_default)]
    from: Option<TimeOfDay>,
    /// The share of the time for each behavior. They add up to 100%.
    #[schemars(extend("minProperties" = 1))]
    spend: crate::file::SchemaMap<Name, Percent>,
}

/// A behavior as far as it could be read.
#[derive(Clone)]
struct Behavior {
    lasts: Option<Value>,
    traffic: Option<(Location, TrafficFile)>,
    misbehave: Option<Misbehavior>,
}

impl Behavior {
    /// About which part of the [`WHOLE`] sends or gets something in it, if it has these shares in percent of these
    /// times, one after another.
    fn sends_within(&self, shares: impl Iterator<Item = (u8, Duration)>) -> u128 {
        let Some((_, traffic)) = &self.traffic else {
            return 0;
        };
        // How many are in such a turn when one of the times begins, how long all are in one, and in how much time.
        let (mut first, mut spent, mut time) = (0_u128, 0_u128, 0_u128);
        let mut is_all = false;
        for (share, lasts) in shares.filter(|(share, lasts)| *share > 0 && !lasts.is_zero()) {
            is_all |= share == 100;
            let share = u128::from(share) * WHOLE / 100;
            first += share;
            spent += share * lasts.as_nanos();
            time += lasts.as_nanos();
        }
        if first == 0 {
            return 0;
        }
        // How many turns begin later. Each phone keeps its own average length.
        let later = |lasts: u64| spent / u128::from(lasts.max(1));
        // With all of the time, a turn is as long as the part of the day.
        let lasts = self.lasts.as_ref().filter(|_| !is_all);
        // The average length of all turns of all phones.
        let turns = lasts.map(|lasts| spent / lasts.average_of(later).max(1));
        let turns = turns.map(|turns| u64::try_from(turns).unwrap_or(u64::MAX));
        let time = u64::try_from(time).unwrap_or(u64::MAX);
        let mut begins = 0;
        for (_, stream) in traffic.each() {
            begins += stream.begins_within(time, turns);
            if begins >= WHOLE {
                break;
            }
        }
        let begins = begins.min(WHOLE);
        // A phone with many turns gets many chances.
        let sends = |turns: u128| (turns * begins / WHOLE).min(WHOLE);
        lasts.map_or_else(
            || sends(first),
            |lasts| lasts.average_of(|lasts| sends(first + later(lasts))),
        )
    }
}

/// How much of the `time` after this time of day is in each part of the day. They are in order.
fn times_in<T>(parts: &[(Duration, T)], from: Duration, time: Duration) -> Vec<Duration> {
    let days = u32::try_from(time.as_nanos() / DAY.as_nanos()).unwrap_or(u32::MAX);
    let rest = time.saturating_sub(DAY.saturating_mul(days));
    let until = from.saturating_add(rest);
    let nexts = parts.iter().skip(1).map(|(next, _)| *next);
    let first = parts.first().map_or(Duration::ZERO, |(first, _)| *first);
    let nexts = nexts.chain([first.saturating_add(DAY)]);
    let times = parts.iter().zip(nexts).map(|((begins, _), ends)| {
        // The last part can go on after midnight, and the rest of the time too.
        let within =
            |begins: Duration, ends: Duration| ends.min(until).saturating_sub(begins.max(from));
        let today = within(*begins, ends);
        let before = within(begins.saturating_sub(DAY), ends.saturating_sub(DAY));
        let after = within(begins.saturating_add(DAY), ends.saturating_add(DAY));
        let whole = ends.saturating_sub(*begins).saturating_mul(days);
        whole
            .saturating_add(today)
            .saturating_add(before)
            .saturating_add(after)
    });
    times.collect()
}

/// The behaviors of a profile by name.
#[derive(Clone, Default)]
pub(super) struct BehaviorsFile {
    all: BTreeMap<Name, Behavior>,
    /// How many there are in the file.
    count: usize,
    /// What has no meaning in them, apart from their traffic.
    pub(super) wrong: Vec<WrongAt>,
}

/// A part of the day as far as it could be read.
#[derive(Clone)]
struct Part {
    name: Name,
    at: Location,
    from: Option<(Location, Duration)>,
    spend_at: Location,
    spend: Vec<(Location, Name, u8)>,
}

/// The parts of the day of a profile, in the order of the file.
#[derive(Clone, Default)]
pub(super) struct HabitsFile {
    parts: Vec<Part>,
    /// How many there are in the file.
    count: usize,
    /// What has no meaning in them.
    pub(super) wrong: Vec<WrongAt>,
}

impl<'de> Deserialize<'de> for BehaviorsFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Yaml::Map(written) = Yaml::deserialize(deserializer)? else {
            return Err(D::Error::custom(
                "`behaviors` holds behaviors by their names",
            ));
        };
        let mut found = Self {
            count: written.len(),
            ..Self::default()
        };
        for (name, behavior) in &written {
            match found.read(name, behavior) {
                Ok((name, behavior)) => {
                    found.all.insert(name, behavior);
                }
                Err(wrong) => found.wrong.push(wrong),
            }
        }
        Ok(found)
    }
}

impl BehaviorsFile {
    fn read(&mut self, name: &Node, from: &Node) -> Result<(Name, Behavior), WrongAt> {
        let name = named(name)?;
        if !matches!(from.value, Yaml::Map(_)) {
            return from
                .wrong("a behavior is a map with the keys `lasts` and `traffic` or `misbehave`");
        }
        let [lasts, traffic, misbehave] = from.keys(["lasts", "traffic", "misbehave"])?;
        if let (Some(_), Some(misbehave)) = (traffic, misbehave) {
            return misbehave.wrong("a behavior has either `traffic` or `misbehave`");
        }
        let lasts = lasts.map(|written| {
            let lasts = drawn(written, drawn::time)?;
            let message = if matches!(lasts, Value::EachTime(_)) {
                Some("each turn has a random length anyway, so leave out `each_time`".to_owned())
            } else if let Some(message) = problem_of(&lasts) {
                Some(message)
            } else if u128::from(lasts.least_average()) < MIN_LASTS.as_nanos() {
                Some("`lasts` has to be at least `1s`".to_owned())
            } else {
                None
            };
            let wrong = message.map(|message| (written.referenced, message));
            self.wrong.extend(wrong);
            Ok(lasts)
        });
        let traffic = traffic.map(|written| {
            let read = TrafficFile::of(written.value.clone());
            let read = read.or_else(|message| written.wrong(message))?;
            Ok((written.referenced, read))
        });
        let behavior = Behavior {
            lasts: lasts.transpose()?,
            traffic: traffic.transpose()?,
            misbehave: misbehave.map(misbehavior).transpose()?,
        };
        Ok((name, behavior))
    }

    /// Everything in it that has no meaning.
    pub(super) fn wrong(&mut self) -> impl Iterator<Item = &mut WrongAt> {
        let traffic = self.all.values_mut().filter_map(|it| it.traffic.as_mut());
        let traffic = traffic.flat_map(|(_, traffic)| &mut traffic.wrong);
        self.wrong.iter_mut().chain(traffic)
    }

    pub(super) fn has(&self, name: &Name) -> bool {
        self.all.contains_key(name)
    }

    /// Whether phones misbehave in one with this name.
    pub(super) fn misbehave_in(&self, name: &Name) -> bool {
        let behavior = self.all.get(name);
        behavior.is_some_and(|behavior| behavior.misbehave.is_some())
    }

    fn all_traffic(&self) -> impl Iterator<Item = &TrafficFile> {
        let all = self.all.values().filter_map(|it| it.traffic.as_ref());
        all.map(|(_, traffic)| traffic)
    }

    /// Whether there is one that is not only rest.
    pub(super) fn send(&self) -> bool {
        self.all_traffic().next().is_some()
    }

    /// The most streams that a phone has at a time.
    pub(super) fn count_streams(&self) -> usize {
        let streams = self.all_traffic().map(TrafficFile::count);
        streams.max().unwrap_or(0)
    }

    /// The data sessions that they use, each with a place.
    pub(super) fn sessions(&self) -> impl Iterator<Item = (Location, PduSessionId)> {
        self.all_traffic().flat_map(traffic::sessions)
    }
}

impl<'de> Deserialize<'de> for HabitsFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Yaml::Map(written) = Yaml::deserialize(deserializer)? else {
            return Err(D::Error::custom(
                "`habits` holds the parts of the day by their names",
            ));
        };
        let mut found = Self {
            count: written.len(),
            ..Self::default()
        };
        for (name, part) in &written {
            match found.read(name, part) {
                Ok(part) => found.parts.push(part),
                Err(wrong) => found.wrong.push(wrong),
            }
        }
        Ok(found)
    }
}

impl HabitsFile {
    fn read(&mut self, name: &Node, written: &Node) -> Result<Part, WrongAt> {
        let name = named(name)?;
        if !matches!(written.value, Yaml::Map(_)) {
            return written.wrong("a part of the day is a map with the keys `from` and `spend`");
        }
        let [from, spend] = written.keys(["from", "spend"])?;
        let from = from.map(|from| {
            let time = TimeOfDay::try_from(text(from));
            let time = time.or_else(|message| from.wrong(message))?;
            Ok((from.referenced, time.0))
        });
        let from = from.transpose()?;
        let Some(spend) = spend else {
            return written.wrong("a part of the day needs the key `spend`");
        };
        if !matches!(spend.value, Yaml::Map(_)) {
            return spend.wrong(
                "`spend` holds behaviors with their shares, such as {rest: 90%, chat: 10%}",
            );
        }
        let mut shares = Vec::new();
        for (name, share) in spend.value.entries() {
            let behavior = named(name)?;
            let percent = Percent::try_from(text(share));
            let percent = percent.or_else(|message| share.wrong(message))?;
            if percent.0 == 0 {
                let message = "this takes no time, so leave it out".to_owned();
                self.wrong.push((share.referenced, message));
            }
            shares.push((name.referenced, behavior, percent.0));
        }
        let sum: u32 = shares.iter().map(|(.., share)| u32::from(*share)).sum();
        if !shares.is_empty() && sum != 100 {
            let message = format!("these shares have to add up to 100%, but give {sum}%");
            self.wrong.push((spend.referenced, message));
        }
        Ok(Part {
            name,
            at: written.referenced,
            from,
            spend_at: spend.referenced,
            spend: shares,
        })
    }

    /// Where it first says a time of day.
    pub(super) fn time_of_day(&self) -> Option<Location> {
        let mut times = self.parts.iter().filter_map(|part| part.from);
        times.next().map(|(at, _)| at)
    }

    /// Whether something in it could not be read, so that what is missing may be there.
    fn is_broken(&self) -> bool {
        self.parts.len() < self.count
    }
}

fn misbehavior(from: &Node) -> Result<Misbehavior, WrongAt> {
    if !matches!(from.value, Yaml::Map(_)) {
        return from.wrong("`misbehave` is a map with the keys `do` and `every`, such as {do: flood, every: 100ms}");
    }
    let [word, every] = from.keys(["do", "every"])?;
    let (Some(word), Some(every)) = (word, every) else {
        return from.wrong("`misbehave` needs the keys `do` and `every`");
    };
    if matches!(word.value, Yaml::Map(_) | Yaml::List(_)) {
        // As the YAML library says it about other words.
        return word.wrong("expected string scalar");
    }
    let how = match &*text(word) {
        "replay" => MisbehaviorKind::Replay,
        "flood" => MisbehaviorKind::Flood,
        "malformed" => MisbehaviorKind::Malformed,
        "wrong_keys" => MisbehaviorKind::WrongKeys,
        "take_over" => MisbehaviorKind::TakeOver,
        other => {
            return word.wrong(format!(
                "{other:?} is no way to misbehave, expected replay, flood, malformed, wrong_keys or take_over"
            ));
        }
    };
    let time = Time::try_from(text(every)).or_else(|message| every.wrong(message))?;
    if time.0.is_zero() {
        return every.wrong("`every` has to be more than zero");
    }
    Ok(Misbehavior {
        how,
        times: None,
        every: time.0,
    })
}

fn named(name: &Node) -> Result<Name, WrongAt> {
    Name::try_from(name.name().to_owned()).or_else(|message| name.wrong(message))
}

/// A single value as it is written.
fn text(from: &Node) -> String {
    from.text().unwrap_or_else(|| match &from.value {
        Yaml::Plain(Json::Null) => String::new(),
        Yaml::Plain(plain) => plain.to_string(),
        Yaml::Map(_) => "a map".to_owned(),
        Yaml::List(_) => "a list".to_owned(),
    })
}

impl ProfileFile {
    /// Reports what is wrong with what the phones do one after the other.
    pub(super) fn check_habits(&self, problems: &mut Problems) {
        let habits = self.habits.as_ref();
        let Some(behaviors) = &self.behaviors else {
            let places = [
                ("habits", habits.map(|it| it.referenced)),
                (
                    "early_or_late",
                    self.early_or_late.as_ref().map(|it| it.referenced),
                ),
            ];
            for (key, at) in places {
                if let Some(at) = at {
                    problems.add(at, format!("`{key}` needs the key `behaviors`"));
                }
            }
            return;
        };
        let at = behaviors.referenced;
        if self.traffic.is_some() {
            let message =
                "a profile has either `traffic` or `behaviors`, which have their own `traffic`";
            problems.add(at, message.to_owned());
        }
        let behaviors = &behaviors.value;
        for (at, message) in &behaviors.wrong {
            problems.add(*at, message.clone());
        }
        for (at, traffic) in behaviors.all.values().filter_map(|it| it.traffic.as_ref()) {
            traffic::check((*at, traffic), problems);
        }
        if !(1..=MAX_BEHAVIORS).contains(&behaviors.count) {
            let message = format!("`behaviors` holds 1 to {MAX_BEHAVIORS} of them");
            problems.add(at, message);
        }
        if habits.is_none() && behaviors.count > 1 {
            let message =
                "several behaviors need the key `habits`, with the share of the time for each";
            problems.add(at, message.to_owned());
        }
        if let Some(habits) = habits {
            check_parts((habits.referenced, &habits.value), behaviors, problems);
        }
        if let Some(shift) = &self.early_or_late {
            let has_times = habits.is_some_and(|it| it.value.time_of_day().is_some());
            let message = if !has_times {
                "this has no effect, because no part of `habits` has a time of day in `from`"
            } else if shift.value.0.is_zero() {
                "all phones begin their day on time, so leave this out"
            } else if shift.value.0 > MAX_SHIFT {
                "a phone can begin its day at most `12h` earlier or later"
            } else {
                return;
            };
            problems.add(shift.referenced, message.to_owned());
        }
    }

    /// What they do and when, if it is not always the same.
    pub(super) fn group_habits(
        &self,
        traffic: impl Fn(BTreeMap<Name, GroupStream>) -> GroupTraffic,
    ) -> Option<GroupHabits> {
        let written = &self.behaviors.as_ref()?.value;
        let behaviors = written.all.iter().map(|(name, behavior)| {
            let streams = behavior.traffic.as_ref();
            let behavior = GroupBehavior {
                lasts: behavior.lasts.clone(),
                traffic: streams.map(|(_, streams)| traffic(traffic::streams(streams))),
                misbehave: behavior.misbehave,
            };
            (name.clone(), behavior)
        });
        let parts = self.habits.iter().flat_map(|habits| &habits.value.parts);
        let parts = parts.map(|part| DayPart {
            name: Some(part.name.clone()),
            from: part.from.map_or(Duration::ZERO, |(_, from)| from),
            spend: (part.spend.iter())
                .map(|(_, name, share)| (name.clone(), *share))
                .collect(),
        });
        let mut parts: Vec<_> = parts.collect();
        parts.sort_by_key(|part| part.from);
        if parts.is_empty() {
            let only = written.all.keys().take(1);
            parts.push(DayPart {
                name: None,
                from: Duration::ZERO,
                spend: only.map(|name| (name.clone(), 100)).collect(),
            });
        }
        Some(GroupHabits {
            behaviors: behaviors.collect(),
            parts,
            early_or_late: (self.early_or_late.as_ref()).map_or(Duration::ZERO, |it| it.value.0),
        })
    }

    /// The data sessions that their behaviors use. None if they misbehave in some, because then they do not rest.
    pub(super) fn sessions_of_habits(&self) -> impl Iterator<Item = PduSessionId> {
        let behaviors = self.behaviors.iter().map(|behaviors| &behaviors.value);
        let honest = behaviors.filter(|it| it.all.values().all(|one| one.misbehave.is_none()));
        honest.flat_map(|it| it.sessions().map(|(_, session)| session))
    }

    /// Whether what they do depends on the time of day.
    pub(super) fn follows_day(&self) -> bool {
        let habits = self.habits.as_ref();
        habits.is_some_and(|habits| habits.value.parts.len() > 1)
    }

    /// About how many percent of the phones send or get something by habit if they have so much time from this time of
    /// day on. It is rather too many than too few. Above 10 it stops counting, because that is enough for hints.
    pub(super) fn sends_within(&self, from: Duration, time: Duration) -> u8 {
        let Some(behaviors) = &self.behaviors else {
            return 0;
        };
        let parts = self.habits.iter().flat_map(|habits| &habits.value.parts);
        let begins = |part: &Part| part.from.map_or(Duration::ZERO, |(_, from)| from);
        let mut parts: Vec<_> = parts
            .map(|part| (begins(part), Some(&part.spend)))
            .collect();
        parts.sort_unstable_by_key(|(begins, _)| *begins);
        if parts.is_empty() {
            parts.push((Duration::ZERO, None));
        }
        // Of each behavior, its share of a part of the day.
        let share = |name: &Name, spend: Option<&Vec<(Location, Name, u8)>>| {
            let Some(spend) = spend else { return 100 };
            let found = spend.iter().find(|(_, it, _)| it == name);
            found.map_or(0, |(.., share)| *share)
        };
        let shift = self.early_or_late.as_ref();
        let shift = shift.map_or(Duration::ZERO, |it| it.value.0);
        let count = if shift.is_zero() { 1 } else { SHIFTS };
        let enough = WHOLE * u128::from(count) / 10;
        let mut all = 0;
        for number in 0..count {
            // The middle of each of the equal parts of what `early_or_late` allows.
            let later = shift.saturating_mul(2 * number + 1) / count;
            let from = from.saturating_add(DAY).saturating_add(later);
            let from = from.saturating_sub(shift);
            let from = Duration::from_nanos_u128(from.as_nanos() % DAY.as_nanos());
            let times = times_in(&parts, from, time);
            let mut sends = 0;
            for (name, behavior) in &behaviors.value.all {
                let shares = parts.iter().zip(&times);
                let shares = shares.map(|((_, spend), time)| (share(name, *spend), *time));
                sends = (sends + behavior.sends_within(shares)).min(WHOLE);
                if all + sends >= enough {
                    return 10;
                }
            }
            all += sends;
        }
        let percent = all / u128::from(count) / (WHOLE / 100);
        u8::try_from(percent).unwrap_or(100)
    }

    /// The streams that their turns are mostly too short for, each with its behavior.
    pub(super) fn cut_streams(&self) -> Vec<(&Name, &Name)> {
        let behaviors = self.behaviors.iter();
        let behaviors = behaviors.flat_map(|behaviors| &behaviors.value.all);
        let mut found = Vec::new();
        for (name, behavior) in behaviors {
            // With all of the time, turns are as long as the part of the day.
            let parts = self.habits.iter().flat_map(|habits| &habits.value.parts);
            let mut spends = parts.map(|part| &part.spend);
            let has_turns =
                spends.any(|spend| spend.len() > 1 && spend.iter().any(|(_, it, _)| it == name));
            let (Some(lasts), Some((_, traffic)), true) =
                (&behavior.lasts, &behavior.traffic, has_turns)
            else {
                continue;
            };
            let longest = lasts.extremes().1;
            for (stream, of) in traffic.each() {
                let first = match &of.first {
                    // Chance decides that, and some draw a short time.
                    FirstBurst::Random => continue,
                    FirstBurst::Every if matches!(of.every, Value::EachTime(_)) => continue,
                    FirstBurst::Every => &of.every,
                    FirstBurst::After(first) => first,
                };
                if first.least_average() > longest {
                    found.push((name, stream));
                }
            }
        }
        found
    }
}

/// Reports parts of the day that do not say what to do when.
fn check_parts(
    (at, habits): (Location, &HabitsFile),
    behaviors: &BehaviorsFile,
    problems: &mut Problems,
) {
    for (at, message) in &habits.wrong {
        problems.add(*at, message.clone());
    }
    if !(1..=MAX_PARTS).contains(&habits.count) {
        problems.add(
            at,
            format!("`habits` holds 1 to {MAX_PARTS} parts of the day"),
        );
    }
    let mut times = Vec::new();
    for part in &habits.parts {
        match part.from {
            Some((at, _)) if habits.count == 1 => {
                let message = "a single part of the day always goes on, so leave out `from`";
                problems.add(at, message.to_owned());
            }
            None if habits.count > 1 => {
                let message =
                    "with several parts of the day, each needs the key `from`, such as \"18:00\"";
                problems.add(part.at, message.to_owned());
            }
            Some((at, from)) => times.push((at, from)),
            None => {}
        }
        for (at, name, share) in &part.spend {
            let Some(behavior) = behaviors.all.get(name) else {
                if behaviors.all.len() == behaviors.count {
                    let message = format!("there is no behavior called {name}");
                    problems.add(*at, message);
                }
                continue;
            };
            if *share < 100 && behavior.lasts.is_none() {
                let message = format!(
                    "the behavior {name} needs the key `lasts`, because it does not have all of the time \
                     here"
                );
                problems.add(*at, message);
            }
        }
        if part.spend.is_empty() {
            let message = "`spend` needs at least one behavior".to_owned();
            problems.add(part.spend_at, message);
        }
    }
    if !habits.is_broken() {
        problems.repeats(times, |_, place| {
            format!("another part of the day begins at the same time {place}")
        });
    }
}

impl File {
    /// Reports phones that need the time of day, although the file does not say it.
    ///
    /// Each profile says that only once, however many groups have it.
    pub(super) fn check_time_of_day(&self, problems: &mut Problems) {
        if self.starts_at.is_some() {
            return;
        }
        let mut reported = BTreeSet::new();
        for group in self.groups.values() {
            for portion in group.portions(&self.profiles) {
                let habits = portion.keys.habits.as_ref();
                let Some(at) = habits.and_then(|habits| habits.value.time_of_day()) else {
                    continue;
                };
                // The places of a preset are where its name is.
                if reported.insert((at.line(), at.column())) {
                    problems.add(at, without_time_of_day());
                }
            }
        }
    }
}
