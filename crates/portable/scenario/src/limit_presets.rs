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
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file::read_tree;

    #[test]
    fn a_delay_that_varies_counts_as_a_whole() {
        let map = |yaml| match read_tree(yaml).expect("YAML").value {
            Yaml::Map(map) => map,
            _ => panic!("no map"),
        };
        let base = map("{n2: {delay: {each_time: {average: 9ms}}, rate: 1Gbps}}");
        let own = map("{n2: {delay: {steady: 2ms}}}");
        let mut written = String::new();
        crate::yaml::write_map(&lay_over(&own, base), 0, &mut written);
        assert!(written.contains("steady"), "{written}");
        assert!(written.contains("1Gbps"), "{written}");
        assert!(!written.contains("each_time"), "{written}");
    }
}
