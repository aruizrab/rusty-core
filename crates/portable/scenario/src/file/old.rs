//! Files of format 1, which had a list of steps for single phones and other sections for the rest.
//! This reads just enough of them to say what to write instead.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value};
use serde_saphyr::Spanned;

use super::{FORMAT, Problems, Time, read};
use crate::{Name, Problem};

#[derive(Deserialize)]
struct AnyFormat {
    format: Spanned<u32>,
}

/// What format 2 has somewhere else.
#[derive(Deserialize)]
struct Old {
    #[serde(default)]
    network: Network,
    #[serde(default)]
    groups: BTreeMap<String, Group>,
    #[serde(default)]
    timeline: Option<Spanned<Vec<Entry>>>,
    #[serde(default)]
    faults: BTreeMap<String, Entry>,
}

type Entry = Spanned<Map<String, Value>>;

#[derive(Default, Deserialize)]
struct Network {
    #[serde(default)]
    nssf: Nssf,
    #[serde(default)]
    pcf: Pcf,
}

#[derive(Default, Deserialize)]
struct Nssf {
    #[serde(default)]
    outages: Vec<Entry>,
}

#[derive(Default, Deserialize)]
struct Pcf {
    #[serde(default)]
    changes: Vec<Entry>,
}

#[derive(Deserialize)]
struct Group {
    #[serde(default)]
    arrival: Option<Entry>,
}

/// What to change in a file of another format. `None` if it has this one, or none at all.
pub(super) fn problems(yaml: &str) -> Option<Vec<Problem>> {
    let AnyFormat { format } = read(yaml).ok()?;
    let found = format.value;
    if found == FORMAT {
        return None;
    }
    let mut problems = Problems::default();
    if found == 1 {
        let message = "format 1 is not supported any more. Everything that happens is now a step \
                       with a name in `timeline`. Write `format: 2` here, and change what else is \
                       listed";
        problems.add(format.referenced, message.to_owned());
        if let Ok(old) = read::<Old>(yaml) {
            old.say_what_to_change(&mut problems);
        }
    } else {
        let message =
            format!("format {found} is not supported, this version reads format {FORMAT}");
        problems.add(format.referenced, message);
    }
    problems.into_result().err()
}

/// A step of format 2, as somebody would write it.
struct Written {
    name: String,
    keys: Vec<(&'static str, String)>,
}

impl Written {
    fn new(name: String, at: Option<&Value>, who: String, action: &str) -> Self {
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
    fn keep(&mut self, from: &Map<String, Value>, keys: &[&'static str]) {
        for key in keys {
            self.add(key, from.get(*key).map(text));
        }
    }
}

/// `{name: {key: value, …}}` without the outer braces.
impl std::fmt::Display for Written {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, in_braces(&self.keys))
    }
}

fn in_braces(keys: &[(&'static str, String)]) -> String {
    let keys = keys.iter().map(|(key, value)| format!("{key}: {value}"));
    format!("{{{}}}", keys.collect::<Vec<_>>().join(", "))
}

/// Names that no two steps share.
#[derive(Default)]
struct Names(BTreeSet<String>);

impl Names {
    fn take(&mut self, wanted: &str) -> String {
        let wanted: String = wanted
            .replace('_', "-")
            .chars()
            .take(Name::MAX_LENGTH - 8)
            .collect();
        let mut others = 2_usize..;
        let mut name = wanted.clone();
        while !self.0.insert(name.clone()) {
            name = format!("{wanted}-{}", others.next().unwrap_or_default());
        }
        name
    }
}

impl Old {
    fn say_what_to_change(&self, problems: &mut Problems) {
        let mut names = Names::default();
        // Faults have names already, so they keep them.
        for (name, fault) in &self.faults {
            let step = of_fault(names.take(name), &fault.value);
            let message = format!("a fault is a step like others. In `timeline`, write `{step}`");
            problems.add(fault.referenced, message);
        }
        if let Some(timeline) = &self.timeline {
            say_steps(timeline, &mut names, problems);
        }
        for (name, group) in &self.groups {
            if let Some(arrival) = &group.arrival {
                let step = of_arrival(
                    names.take(&format!("{name}-register")),
                    name,
                    &arrival.value,
                );
                let message = format!(
                    "a group registers in a step. Remove `arrival`, and in `timeline`, write \
                     `{step}`"
                );
                problems.add(arrival.referenced, message);
            }
        }
        let settings = [
            (
                &self.network.nssf.outages,
                "nssf",
                "outages",
                "withdraw_slice",
            ),
            (&self.network.pcf.changes, "pcf", "changes", "change_policy"),
        ];
        for (entries, function, key, action) in settings {
            for entry in entries {
                let name = names.take(action);
                let step = of_setting(name, function, action, &entry.value);
                let message = format!(
                    "this is a step now. Remove `{key}`, so that `{function}: {{}}` is left, and \
                     in `timeline`, write `{step}`"
                );
                problems.add(entry.referenced, message);
            }
        }
    }
}

fn say_steps(timeline: &Spanned<Vec<Entry>>, names: &mut Names, problems: &mut Problems) {
    if timeline.value.is_empty() {
        let message = "`timeline` is not a list any more. Write `timeline: {}` if nothing happens";
        problems.add(timeline.referenced, message.to_owned());
    }
    let mut of_phones = BTreeMap::<String, usize>::new();
    for step in &timeline.value {
        *of_phones.entry(who(&step.value)).or_default() += 1;
    }
    let mut so_far = BTreeMap::<String, usize>::new();
    for step in &timeline.value {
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

fn who(step: &Map<String, Value>) -> String {
    step.get("phone").map_or_default(text)
}

fn of_fault(name: String, fault: &Map<String, Value>) -> Written {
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

fn of_arrival(name: String, group: &str, arrival: &Map<String, Value>) -> Written {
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

fn of_setting(name: String, who: &str, action: &str, setting: &Map<String, Value>) -> Written {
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

fn time(value: &Value) -> Option<Duration> {
    let Time(time) = value.as_str()?.to_owned().try_into().ok()?;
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
fn text(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let is_word = |octet: u8| octet.is_ascii_alphanumeric() || b"-_.".contains(&octet);
            let is_plain = text.starts_with(|first: char| first.is_ascii_alphanumeric())
                && text.bytes().all(is_word)
                && text.bytes().any(|octet| octet.is_ascii_alphabetic())
                && text.parse::<f64>().is_err()
                && !["true", "false", "null", "yes", "no", "on", "off"].contains(&&**text);
            if is_plain {
                text.clone()
            } else {
                value.to_string()
            }
        }
        Value::Array(values) => {
            let values = values.iter().map(text);
            format!("[{}]", values.collect::<Vec<_>>().join(", "))
        }
        value => value.to_string(),
    }
}
