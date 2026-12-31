//! Presets in the section `limits`.

use crate::presets::Kind;
use crate::yaml::{Entry, Map, Node, WrongAt, Yaml};

/// The section `limits` of this file with everything that its preset says. `None` if it names none.
///
/// Each number counts alone, and one in the file before that of the preset.
pub(crate) fn merged(file: &Node) -> Result<Option<Node>, WrongAt> {
    let Some(limits) = file.value.get("limits") else {
        return Ok(None);
    };
    let (Some(preset), Yaml::Map(own)) = (limits.value.get("preset"), &limits.value) else {
        return Ok(None);
    };
    if let Some(based_on) = limits.value.get("based_on") {
        return based_on.wrong(
            "`based_on` only informs if the values of a preset are written out. Remove it, because there is \
             `preset`",
        );
    }
    let Some(name) = preset.text() else {
        // Whoever reads the type says what is wrong.
        return Ok(None);
    };
    let mut values = match Kind::Limits.values(&name) {
        Ok(values) => values,
        Err(message) => return preset.wrong(message),
    };
    values.move_to(preset.referenced);
    let Yaml::Map(mut base) = values.value else {
        return Ok(None);
    };
    for_each_upf(file, &mut base);
    let mut merged = limits.clone();
    merged.value = Yaml::Map(lay_over(own, base));
    Ok(Some(merged))
}

/// What a preset says about `upf` is for all UPFs, if they have names of their own.
fn for_each_upf(file: &Node, base: &mut Map) {
    let network = file.value.get("network");
    let Some(Yaml::Map(upfs)) = network
        .and_then(|network| network.value.get("upfs"))
        .map(|upfs| &upfs.value)
    else {
        return;
    };
    let functions = base.iter_mut().find(|(key, _)| key.name() == "functions");
    let Some((_, functions)) = functions else {
        return;
    };
    let Yaml::Map(functions) = &mut functions.value else {
        return;
    };
    let Some(place) = functions.iter().position(|(key, _)| key.name() == "upf") else {
        return;
    };
    let (_, limits) = functions.remove(place);
    let each = upfs.iter().map(|(name, _)| (name.clone(), limits.clone()));
    functions.extend(each);
}

/// Takes `own` instead of what is in `base`, one number at a time.
fn lay_over(own: &[Entry], mut base: Map) -> Map {
    for (key, value) in own {
        let old = base
            .iter_mut()
            .find(|(other, _)| other.name() == key.name());
        let Some((_, old)) = old else {
            base.push((key.clone(), value.clone()));
            continue;
        };
        // How a delay varies is one thing.
        let is_whole = key.name() == "delay";
        *old = match (&value.value, &mut old.value) {
            (Yaml::Map(own), Yaml::Map(base)) if !is_whole => {
                let mut merged = value.clone();
                merged.value = Yaml::Map(lay_over(own, std::mem::take(base)));
                merged
            }
            _ => value.clone(),
        };
    }
    // The queue of the preset goes with what makes something wait there.
    let is_own = own.iter().any(|(key, _)| key.name() == "queue");
    if !is_own && !can_wait(&base) {
        base.retain(|(key, _)| key.name() != "queue");
    }
    base
}

/// Whether something can wait in the queue next to these numbers.
fn can_wait(numbers: &[Entry]) -> bool {
    let is_there = |(_, value): &Entry| {
        let text = value.text();
        let is_nothing =
            |text: &str| text == "none" || text.trim_end_matches(char::is_alphabetic) == "0";
        !text.is_some_and(|text| is_nothing(&text))
    };
    let all_at_once = |entry: &Entry| entry.0.name() == "at_once" && !is_there(entry);
    let takes = ["downlink", "uplink", "rate", "packets", "time", "times"];
    let mut numbers_that_count = numbers.iter();
    !numbers.iter().any(all_at_once)
        && numbers_that_count.any(|entry| takes.contains(&entry.0.name()) && is_there(entry))
}
