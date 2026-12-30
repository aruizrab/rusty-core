//! Files of format 1, which had a list of steps for single phones and other sections for the rest.
//! This reads just enough of them to say what to write instead.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use rusty_core_codec::load::Burst;
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use serde_saphyr::Location;

use super::{FORMAT, Problems, Time, radio::belongs_into_group, read};
use crate::{Name, Problem, spanned::Spanned};

/// Any YAML, with the place of everything in it. A type for each section would make the program for
/// browsers larger.
#[derive(Clone)]
enum Yaml {
    Map(BTreeMap<String, Spanned<Self>>),
    List(Vec<Spanned<Self>>),
    /// A text, a number, `true`, `false` or nothing.
    Plain(Value),
}

impl Yaml {
    fn get(&self, key: &str) -> Option<&Spanned<Self>> {
        match self {
            Self::Map(map) => map.get(key),
            Self::List(_) | Self::Plain(_) => None,
        }
    }

    /// What it has under each key. Nothing if it is no map.
    fn entries(&self) -> impl Iterator<Item = (&String, &Spanned<Self>)> {
        let map = match self {
            Self::Map(map) => Some(map),
            Self::List(_) | Self::Plain(_) => None,
        };
        map.into_iter().flatten()
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Map(map) => map.is_empty(),
            Self::List(list) => list.is_empty(),
            Self::Plain(value) => value.is_null(),
        }
    }
}

impl<'de> Deserialize<'de> for Yaml {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Yaml;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any YAML")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Yaml, A::Error> {
                let mut found = BTreeMap::new();
                while let Some((key, value)) = map.next_entry()? {
                    found.insert(key, value);
                }
                Ok(Yaml::Map(found))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Yaml, A::Error> {
                let mut found = Vec::new();
                while let Some(value) = list.next_element()? {
                    found.push(value);
                }
                Ok(Yaml::List(found))
            }

            fn visit_str<E>(self, value: &str) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            fn visit_bool<E>(self, value: bool) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Yaml, E> {
                Ok(Yaml::Plain(value.into()))
            }

            fn visit_unit<E>(self) -> Result<Yaml, E> {
                Ok(Yaml::Plain(Value::Null))
            }
        }
        deserializer.deserialize_any(Any)
    }
}

/// What to change in a file of another format, or in one that only says that it has this one.
/// `None` if nothing in it looks like another format.
pub(super) fn problems(yaml: &str) -> Option<Vec<Problem>> {
    let file: Yaml = read(yaml).ok()?;
    let format = file.get("format")?;
    let Yaml::Plain(Value::Number(found)) = &format.value else {
        return None;
    };
    let mut problems = Problems::default();
    let is_new = found.as_u64() == Some(FORMAT.into());
    if found.as_u64() == Some(1) {
        let message = "format 1 is not supported any more. Everything that happens is now a step \
                       with a name in `timeline`. Write `format: 2` here, and change what else is \
                       listed";
        problems.add(format.referenced, message.to_owned());
    } else if !is_new {
        let message =
            format!("format {found} is not supported, this version reads format {FORMAT}");
        problems.add(format.referenced, message);
        return problems.into_result().err();
    }
    say_what_to_change(&file, &mut problems);
    problems.into_result().err()
}

/// A step of format 2, as somebody would write it.
struct Written {
    name: String,
    keys: Vec<(&'static str, String)>,
}

impl Written {
    fn new(name: String, at: Option<&Spanned<Yaml>>, who: String, action: &str) -> Self {
        let at = at.map_or_else(|| "0s".to_owned(), text);
        let keys = [("at", at), ("who", who), ("do", action.to_owned())];
        Self {
            name,
            keys: keys.into(),
        }
    }

    fn add(&mut self, key: &'static str, value: Option<String>) {
        self.keys.extend(value.map(|value| (key, value)));
    }

    /// Adds these keys as they are, if they are there.
    fn keep(&mut self, from: &Yaml, keys: &[&'static str]) {
        for key in keys {
            self.add(key, from.get(key).map(text));
        }
    }
}

/// `{name: {key: value, …}}` without the outer braces.
impl fmt::Display for Written {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, in_braces(&self.keys))
    }
}

fn in_braces(keys: &[(&'static str, String)]) -> String {
    let keys = keys.iter().map(|(key, value)| format!("{key}: {value}"));
    format!("{{{}}}", keys.collect::<Vec<_>>().join(", "))
}

/// Names that no two steps share, and for each wanted one how often it was wanted. Without that,
/// a file with many equal ones takes minutes.
#[derive(Default)]
struct Names {
    taken: BTreeSet<String>,
    wanted: BTreeMap<String, usize>,
}

impl Names {
    fn take(&mut self, wanted: &str) -> String {
        let wanted: String = wanted
            .replace('_', "-")
            .chars()
            .take(Name::MAX_LENGTH - 8)
            .collect();
        let times = self.wanted.entry(wanted.clone()).or_default();
        loop {
            *times += 1;
            let name = match *times {
                1 => wanted.clone(),
                times => format!("{wanted}-{times}"),
            };
            if self.taken.insert(name.clone()) {
                return name;
            }
        }
    }
}

fn say_what_to_change(file: &Yaml, problems: &mut Problems) {
    let mut names = Names::default();
    let mut remove = |at: Location, key: &str| {
        problems.add(at, format!("`{key}` is gone. Remove it"));
    };
    // Faults have names already, so they keep them.
    let faults = file.get("faults");
    if let Some(faults) = faults.filter(|faults| faults.value.is_empty()) {
        remove(faults.referenced, "faults");
    }
    let network = file.get("network");
    let settings = [
        ("nssf", "outages", "withdraw_slice"),
        ("pcf", "changes", "change_policy"),
    ];
    let settings = settings.map(|(function, key, action)| {
        let entries = network.and_then(|network| network.value.get(function)?.value.get(key));
        (function, key, action, entries)
    });
    for (_, key, _, entries) in settings {
        if let Some(entries) = entries.filter(|entries| entries.value.is_empty()) {
            remove(entries.referenced, key);
        }
    }

    let faults = faults.into_iter().flat_map(|faults| faults.value.entries());
    for (name, fault) in faults {
        let step = of_fault(names.take(name), &fault.value);
        let message = format!("a fault is a step like others. In `timeline`, write `{step}`");
        problems.add(fault.referenced, message);
    }
    if let Some(timeline) = file.get("timeline")
        && let Yaml::List(steps) = &timeline.value
    {
        if steps.is_empty() {
            let message =
                "`timeline` is not a list any more. Write `timeline: {}` if nothing happens";
            problems.add(timeline.referenced, message.to_owned());
        }
        say_steps(steps, &mut names, problems);
    }
    let groups = file.get("groups").into_iter();
    for (name, group) in groups.flat_map(|groups| groups.value.entries()) {
        if let Some(arrival) = group.value.get("arrival") {
            let step = names.take(&format!("{name}-register"));
            let step = of_arrival(step, name, &arrival.value);
            let message = format!(
                "a group registers in a step. Remove `arrival`, and in `timeline`, write `{step}`"
            );
            problems.add(arrival.referenced, message);
        }
        if let Some(traffic) = group.value.get("traffic")
            && let Some(advice) = of_traffic(&traffic.value)
        {
            let message = format!(
                "a phone can have several streams of packets now, each with a name. {advice}"
            );
            problems.add(traffic.referenced, message);
        }
        for key in ["area", "points"] {
            let mobility = group.value.get("mobility");
            if let Some(place) = mobility.and_then(|mobility| mobility.value.get(key)) {
                problems.add(place.referenced, belongs_into_group(key));
            }
        }
    }
    for (function, key, action, entries) in settings {
        let Some(Yaml::List(entries)) = entries.map(|entries| &entries.value) else {
            continue;
        };
        for entry in entries {
            let step = of_setting(names.take(action), function, action, &entry.value);
            let message = format!(
                "this is a step now. Remove `{key}`, so that `{function}: {{}}` is left, and in \
                 `timeline`, write `{step}`"
            );
            problems.add(entry.referenced, message);
        }
    }
}

fn say_steps(steps: &[Spanned<Yaml>], names: &mut Names, problems: &mut Problems) {
    let mut of_phones = BTreeMap::<String, usize>::new();
    for step in steps {
        *of_phones.entry(who(&step.value)).or_default() += 1;
    }
    let mut so_far = BTreeMap::<String, usize>::new();
    for step in steps {
        let who = who(&step.value);
        // The number keeps the order of steps at the same moment.
        let number = so_far.entry(who.clone()).or_default();
        *number += 1;
        let digits = of_phones.get(&who).map_or(1, |all| all.to_string().len());
        let action = step.value.get("do").map_or_default(text);
        let name = names.take(&format!("{who}-{number:0digits$}-{action}"));
        let keys = &step.value;
        let mut written = Written::new(name, keys.get("at"), who, &action);
        written.keep(keys, &["session", "session_type", "dnn"]);
        let every = keys.get("every").map(text);
        let times = keys.get("count").map(text);
        // One message has no time to the next one.
        if let Some(times) = times.filter(|times| times != "1") {
            written.add("every", Some(every.unwrap_or_else(|| "100ms".to_owned())));
            written.add("times", Some(times));
        }
        let message = format!("`timeline` has a name for each step now. Write `{written}`");
        problems.add(step.referenced, message);
    }
}

fn who(step: &Yaml) -> String {
    step.get("phone").map_or_default(text)
}

fn of_fault(name: String, fault: &Yaml) -> Written {
    let action = fault.get("do").map_or_default(text);
    let who = fault.get("node").map_or_else(
        || {
            let keys = ["interface", "from", "to"].into_iter();
            let keys = keys.filter_map(|key| Some((key, text(fault.get(key)?))));
            in_braces(&keys.collect::<Vec<_>>())
        },
        text,
    );
    let mut step = Written::new(name, fault.get("at"), who, &action);
    step.keep(fault, &["for", "by", "chance", "skip", "count"]);
    step
}

fn of_arrival(name: String, group: &str, arrival: &Yaml) -> Written {
    let at = arrival.get("start");
    let mut step = Written::new(name, at, group.to_owned(), "register");
    let not_zero = |key| {
        let value = arrival.get(key)?;
        (time(value) != Some(Duration::ZERO)).then(|| text(value))
    };
    step.add("gap", not_zero("every"));
    step.add("over", not_zero("within"));
    step
}

fn of_setting(name: String, who: &str, action: &str, setting: &Yaml) -> Written {
    let from = setting.get("from");
    let mut step = Written::new(name, from, who.to_owned(), action);
    let until = setting.get("until").and_then(time);
    let lasts = until.zip(from.and_then(time));
    let lasts = lasts.map(|(until, from)| in_units(until.saturating_sub(from)));
    step.add("for", lasts);
    let keys = ["slice", "tracking_areas", "uplink", "downlink", "five_qi"];
    step.keep(setting, &keys);
    step
}

/// The only stream of a group. `None` if there are streams with names already.
fn of_traffic(traffic: &Yaml) -> Option<String> {
    let every = traffic.get("every")?;
    let Yaml::Plain(_) = &every.value else {
        return None;
    };
    let is_steady = traffic.get("timing").map(text).as_deref() == Some("steady");
    let every = match time(every).filter(|_| !is_steady) {
        Some(average) => {
            let to = in_units(average.saturating_mul(2));
            format!("{{each_time: {{from: 0s, to: {to}}}}}")
        }
        None => text(every),
    };
    let mut keys = vec![("every", every)];
    let mut is_longer = false;
    for name in ["uplink", "downlink"] {
        let Some(burst) = traffic.get(name) else {
            continue;
        };
        let mut burst = burst.clone();
        if let Yaml::Map(keys) = &mut burst.value
            && let Some(Yaml::Plain(octets)) = keys.get_mut("octets").map(|it| &mut it.value)
            && octets.as_u64().is_some_and(|octets| octets < SHORTEST)
        {
            *octets = SHORTEST.into();
            is_longer = true;
        }
        keys.push((name, text(&burst)));
    }
    let stream = in_braces(&keys);
    let reason = if is_longer {
        format!(". The shortest packet has {SHORTEST} octets now")
    } else {
        String::new()
    };
    Some(format!("Write `traffic: {{data: {stream}}}`{reason}"))
}

/// How long a packet of traffic has to be. It was less before.
const SHORTEST: u64 = Burst::MIN_OCTETS as u64;

fn time(value: &Spanned<Yaml>) -> Option<Duration> {
    let Yaml::Plain(Value::String(text)) = &value.value else {
        return None;
    };
    let Time(time) = text.clone().try_into().ok()?;
    Some(time)
}

/// In the largest unit in which it is a whole number.
fn in_units(time: Duration) -> String {
    let nanos = time.as_nanos();
    let units = [
        (60_000_000_000, "min"),
        (1_000_000_000, "s"),
        (1_000_000, "ms"),
        (1_000, "us"),
    ];
    let fits = units
        .into_iter()
        .find(|(unit, _)| nanos.is_multiple_of(*unit));
    let (unit, name) = fits.unwrap_or((1, "ns"));
    format!("{}{name}", nanos / unit)
}

/// A value in YAML, in quotes if it would mean something else without.
fn text(value: &Spanned<Yaml>) -> String {
    match &value.value {
        Yaml::Plain(Value::String(text)) => {
            let is_word = |octet: u8| octet.is_ascii_alphanumeric() || b"-_.".contains(&octet);
            let is_plain = text.starts_with(|first: char| first.is_ascii_alphanumeric())
                && text.bytes().all(is_word)
                && text.bytes().any(|octet| octet.is_ascii_alphabetic())
                && text.parse::<f64>().is_err()
                && !["true", "false", "null", "yes", "no", "on", "off"].contains(&&**text);
            if is_plain {
                text.clone()
            } else {
                Value::from(&**text).to_string()
            }
        }
        Yaml::Plain(value) => value.to_string(),
        Yaml::List(values) => {
            let values = values.iter().map(text);
            format!("[{}]", values.collect::<Vec<_>>().join(", "))
        }
        Yaml::Map(values) => {
            let values = values
                .iter()
                .map(|(key, value)| format!("{key}: {}", text(value)));
            format!("{{{}}}", values.collect::<Vec<_>>().join(", "))
        }
    }
}
