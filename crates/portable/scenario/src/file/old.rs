//! Files of format 1, which had a list of steps for single phones and other sections for the rest.
//! This reads just enough of them to say what to write instead.

use std::fmt;
use std::time::Duration;

use rusty_core_codec::load::Burst;
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde_json::Value;
use serde_saphyr::Location;

use super::{FORMAT, Problems, Time, radio::belongs_into_group};
use crate::{
    Name, Problem,
    yaml::{Node, Yaml},
};

/// What to change in a file of another format, or in one that only says that it has this one.
/// `None` if nothing in it looks like another format.
pub(super) fn problems(file: &Node) -> Option<Vec<Problem>> {
    let file = &file.value;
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
    say_what_to_change(file, &mut problems);
    problems.into_result().err()
}

/// A step of format 2, as somebody would write it.
struct Written {
    name: String,
    keys: Vec<(&'static str, String)>,
}

impl Written {
    fn new(name: String, at: Option<&Node>, who: String, action: &str) -> Self {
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
        let step = of_fault(names.take(name.name()), &fault.value);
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
            let step = names.take(&format!("{}-register", name.name()));
            let step = of_arrival(step, name.name(), &arrival.value);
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
        say_device(name.name(), &group.value, true, problems);
        for key in ["area", "points"] {
            let mobility = group.value.get("mobility");
            if let Some(place) = mobility.and_then(|mobility| mobility.value.get(key)) {
                problems.add(place.referenced, belongs_into_group(key));
            }
        }
    }
    let profiles = file.get("profiles").into_iter();
    for (name, profile) in profiles.flat_map(|profiles| profiles.value.entries()) {
        say_device(name.name(), &profile.value, false, problems);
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

/// Says which preset has the traffic that `device` stood for until version 0.4.0.
fn say_device(name: &str, phones: &Yaml, is_group: bool, problems: &mut Problems) {
    let Some(device) = phones.get("device") else {
        return;
    };
    let preset = match &*text(device) {
        "smartphone" => "simple_phone/1",
        "sensor" => "simple_sensor/1",
        "camera" => "simple_camera/1",
        _ => return,
    };
    let advice = if phones.get("profile").is_some() {
        format!("Remove it here. The profile of these phones can have `preset: {preset}`")
    } else if phones.get("traffic").is_some() {
        "Remove it, because `traffic` says it already".to_owned()
    } else {
        // The presets open a session after a second. Whatever else the phones do is a change.
        let wait = phones
            .get("open_session_after")
            .map_or_else(|| "none".to_owned(), text);
        let mut keys = vec![("preset", preset.to_owned())];
        if wait != "1s" {
            keys.push(("open_session_after", wait));
        }
        if let Some(mobility) = phones.get("mobility") {
            keys.push(("mobility", text(mobility)));
        }
        match keys.as_slice() {
            [_] if is_group => {
                format!("Write `profile: {preset}` instead, and remove `open_session_after`")
            }
            _ if is_group => {
                let profile = in_braces(&keys);
                let moved = ["open_session_after", "mobility"].into_iter();
                let moved = moved.filter(|key| phones.get(key).is_some());
                let moved = moved.map(|key| format!("`{key}`")).collect::<Vec<_>>();
                let remove = if moved.is_empty() {
                    String::new()
                } else {
                    format!(" remove {} here,", moved.join(" and "))
                };
                format!(
                    "Write `profile: {name}` instead,{remove} and in the section `profiles`, write \
                     `{name}: {profile}`"
                )
            }
            [_, ("open_session_after", wait), ..] if wait == "none" => {
                format!("Write `preset: {preset}` and `open_session_after: none` instead")
            }
            _ => format!("Write `preset: {preset}` instead"),
        }
    };
    let message = format!("what a kind of device sends is in a preset now. {advice}");
    problems.add(device.referenced, message);
}

fn say_steps(steps: &[Node], names: &mut Names, problems: &mut Problems) {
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
    step.keep(setting, &["slice", "tracking_areas"]);
    let rates = ["uplink", "downlink"].into_iter();
    let rates = rates.filter_map(|way| Some(format!("{way}: {}", text(setting.get(way)?))));
    let rates: Vec<_> = rates.collect();
    let rates = (!rates.is_empty()).then(|| format!("{{{}}}", rates.join(", ")));
    step.add("session_rate", rates);
    step.keep(setting, &["five_qi"]);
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
            && let Some((_, octets)) = keys.iter_mut().find(|(key, _)| key.name() == "octets")
            && matches!(&octets.value, Yaml::Plain(it) if it.as_u64().is_some_and(|it| it < SHORTEST))
        {
            *octets = Node::plain(SHORTEST);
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

fn time(value: &Node) -> Option<Duration> {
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

/// A value in YAML.
fn text(value: &Node) -> String {
    value.to_string()
}
