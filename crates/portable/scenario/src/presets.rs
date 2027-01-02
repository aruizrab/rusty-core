//! Profiles and limits that ship with this program, and how a file changes them.
//!
//! `docs/adr/0021-phone-profiles.md` has the rules, and `docs/adr/0022-limits-and-congestion.md` for limits.

use rusty_core_types::collections::BTreeMap;
use serde_json::Value;
use serde_saphyr::Location;

use crate::file::{Problems, read_tree};
use crate::yaml::{Entry, Map, Node, Wrong, Yaml, write_map};
use crate::{ProfileName, limit_presets};

/// A preset, to show how a name is written.
pub(crate) const EXAMPLE: &str = "simple_phone/1";

/// The file of each preset. All versions of one follow each other, the newest last.
const FILES: [(&str, Kind, &str); 16] = [
    (
        "camera_drone/1",
        Kind::Profile,
        include_str!("../presets/camera_drone-1.yaml"),
    ),
    (
        "connected_car/1",
        Kind::Profile,
        include_str!("../presets/connected_car-1.yaml"),
    ),
    (
        "crowded_place/1",
        Kind::Limits,
        include_str!("../presets/crowded_place-1.yaml"),
    ),
    (
        "everyday_phone/1",
        Kind::Profile,
        include_str!("../presets/everyday_phone-1.yaml"),
    ),
    (
        "factory_sensor/1",
        Kind::Profile,
        include_str!("../presets/factory_sensor-1.yaml"),
    ),
    (
        "gaming_phone/1",
        Kind::Profile,
        include_str!("../presets/gaming_phone-1.yaml"),
    ),
    (
        "normal_day/1",
        Kind::Limits,
        include_str!("../presets/normal_day-1.yaml"),
    ),
    (
        "simple_camera/1",
        Kind::Profile,
        include_str!("../presets/simple_camera-1.yaml"),
    ),
    (
        "simple_phone/1",
        Kind::Profile,
        include_str!("../presets/simple_phone-1.yaml"),
    ),
    (
        "simple_sensor/1",
        Kind::Profile,
        include_str!("../presets/simple_sensor-1.yaml"),
    ),
    (
        "small_core/1",
        Kind::Limits,
        include_str!("../presets/small_core-1.yaml"),
    ),
    (
        "smart_meter/1",
        Kind::Profile,
        include_str!("../presets/smart_meter-1.yaml"),
    ),
    (
        "smart_watch/1",
        Kind::Profile,
        include_str!("../presets/smart_watch-1.yaml"),
    ),
    (
        "streaming_phone/1",
        Kind::Profile,
        include_str!("../presets/streaming_phone-1.yaml"),
    ),
    (
        "traffic_camera/1",
        Kind::Profile,
        include_str!("../presets/traffic_camera-1.yaml"),
    ),
    (
        "vehicle_tracker/1",
        Kind::Profile,
        include_str!("../presets/vehicle_tracker-1.yaml"),
    ),
];

/// What a preset can be for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Profile,
    Limits,
}

impl Kind {
    /// The names of all of them.
    fn names(self) -> Vec<&'static str> {
        let files = FILES.iter().filter(|(_, kind, _)| *kind == self);
        files.map(|(name, ..)| *name).collect()
    }

    /// Whether there is one with this name.
    fn has(self, name: &str) -> bool {
        let mut files = FILES.iter();
        files.any(|(other, kind, _)| *other == name && *kind == self)
    }

    /// What to say about one that does not exist, or that is for something else.
    fn unknown(self, name: &str) -> String {
        let (own, other) = match self {
            Self::Profile => ("a profile", Self::Limits),
            Self::Limits => ("`limits`", Self::Profile),
        };
        if other.has(name) {
            let all = self.names().join(", ");
            return format!("{name} is no preset for {own}, only {all}");
        }
        unknown_among(name, &self.names())
    }

    /// What to say if there is no such preset of this kind.
    pub(crate) fn unknown_one(self, name: &ProfileName) -> Option<String> {
        (!self.has(name.as_str())).then(|| self.unknown(name.as_str()))
    }

    /// The newest version of this preset, if it is another one.
    pub(crate) fn newer(self, name: &ProfileName) -> Option<&'static str> {
        newer_among(name.as_str(), &self.names())
    }

    /// Its values, as they are in our file.
    ///
    /// # Errors
    ///
    /// Says which ones there are.
    pub(crate) fn values(self, name: &str) -> Result<Node, String> {
        let mut files = FILES.iter();
        let file = files.find(|(other, kind, _)| *other == name && *kind == self);
        let values = file.and_then(|(.., file)| parse(file)?.value.get("values").cloned());
        values.ok_or_else(|| self.unknown(name))
    }
}

/// The keys in a profile that hold things by their names. A profile that has a preset changes each
/// of these alone, and all other keys as a whole.
const NAMED: [&str; 3] = ["traffic", "behaviors", "habits"];

/// What takes something out of a preset.
const NOTHING: &str = "none";

/// Values that ship with this program under a name.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Preset {
    /// Its name with its version, such as `simple_phone/1`.
    pub name: &'static str,
    /// What it is for: `profile` or `limits`.
    pub kind: String,
    /// What it stands for, in a few words.
    pub about: String,
    /// All of its values, as YAML.
    pub values: String,
    /// Where the values come from: the way to each, such as `traffic.app`, and its source. A way also
    /// covers what is below it, unless that has its own.
    pub sources: Vec<(String, String)>,
}

impl Preset {
    /// All of them, sorted by name, the newest version of each last.
    pub fn all() -> impl Iterator<Item = Self> {
        FILES.iter().filter_map(|(name, _, file)| {
            let file = parse(file)?;
            let mut values = String::new();
            write_map(entries(file.value.get("values")?), 0, &mut values);
            let sources = entries(file.value.get("sources")?).iter();
            let sources = sources.map(|(way, source)| Some((way.name().to_owned(), said(source)?)));
            Some(Self {
                name,
                kind: file.value.get("kind")?.text()?,
                sources: sources.collect::<Option<_>>()?,
                about: file.value.get("about")?.text()?,
                values,
            })
        })
    }

    /// The one with this name and version, such as `simple_phone/1`.
    ///
    /// # Errors
    ///
    /// Says which ones there are.
    pub fn find(name: &str) -> Result<Self, String> {
        let mut all = Self::all();
        all.find(|preset| preset.name == name)
            .ok_or_else(|| unknown_among(name, &FILES.map(|(name, ..)| name)))
    }

    /// The same as a profile or as `limits` that somebody can put into a file. It says in comments what it is and
    /// where its values come from.
    #[must_use]
    pub fn as_yaml(&self) -> String {
        let Self {
            name,
            about,
            values,
            sources,
            ..
        } = self;
        let sources = sources.iter();
        let sources = sources.map(|(way, source)| format!("#   {way}: {source}\n"));
        let sources: String = sources.collect();
        format!("# {name}: {about}.\n# Sources:\n{sources}{BASED_ON}: {name}\n{values}")
    }

    /// The same scenario with the values of each preset written out in a profile, so that it can be
    /// understood without them. `None` if it uses no preset, or if it is not valid.
    ///
    /// Both have the same [`Scenario::hash`](crate::Scenario::hash) and give the same run.
    #[must_use]
    pub fn write_out(yaml: &str) -> Option<String> {
        written_out(yaml)
    }
}

/// Only fails if a file of ours is wrong, which a test would find.
fn parse(file: &str) -> Option<Node> {
    read_tree(file).ok()
}

/// A source in words.
fn said(source: &Node) -> Option<String> {
    let from = || source.value.get("from")?.text();
    let mut said = match &*source.value.get("kind")?.text()? {
        "assumption" => "our own assumption".to_owned(),
        "measured" => format!("measured, {}", from()?),
        "specification" => format!("from a specification, {}", from()?),
        "maker" => format!("from a maker, {}", from()?),
        _ => return None,
    };
    if let Some(note) = source.value.get("note") {
        said.push_str(". Note: ");
        said.push_str(&note.text()?);
    }
    Some(said)
}

fn entries(map: &Node) -> &[Entry] {
    match &map.value {
        Yaml::Map(map) => map,
        Yaml::List(_) | Yaml::Plain(_) => &[],
    }
}

fn split(name: &str) -> (&str, Option<u32>) {
    let (name, version) = name.split_once('/').unwrap_or((name, ""));
    (name, version.parse().ok())
}

/// What to say about a preset that does not exist.
fn unknown_among(name: &str, all: &[&str]) -> String {
    let of_name = all.iter().filter(|other| split(other).0 == split(name).0);
    let of_name: Vec<_> = of_name.copied().collect();
    if of_name.is_empty() {
        let all = all.join(", ");
        return format!("there is no preset {name}, only {all}");
    }
    let of_name = of_name.join(", ");
    match split(name).1 {
        Some(_) => format!("there is no preset {name}, only {of_name}"),
        None => format!("a preset needs its version, so write {of_name}"),
    }
}

fn newer_among<'a>(name: &str, all: &[&'a str]) -> Option<&'a str> {
    let (own, version) = split(name);
    let newer = all.iter().copied().filter(|other| {
        let (other, others) = split(other);
        other == own && others > version
    });
    newer.max_by_key(|other| split(other).1)
}

/// The presets that a file uses, each read only once.
#[derive(Default)]
pub(crate) struct Presets {
    read: BTreeMap<String, Node>,
}

/// Something in a preset's place that the preset does not have, so it needs all keys of its own.
struct New {
    at: Location,
    /// What the preset has in this place.
    others: String,
}

/// Line and column, which the types of the YAML library can say but not compare.
fn place(at: Location) -> (u64, u64) {
    (at.line(), at.column())
}

/// A profile with everything that its preset says, to be read as a type.
pub(crate) struct Merged {
    pub(crate) node: Node,
    /// In the order of their places.
    new: Vec<New>,
}

impl Presets {
    /// The values of this preset, as if they were written at this place.
    ///
    /// # Errors
    ///
    /// Says which ones there are.
    pub(crate) fn values(&mut self, name: &str, at: Location) -> Result<Node, String> {
        let mut values = if let Some(values) = self.read.get(name) {
            values.clone()
        } else {
            let values = Kind::Profile.values(name)?;
            self.read.insert(name.to_owned(), values.clone());
            values
        };
        values.move_to(at);
        Ok(values)
    }

    /// Lays the preset under a profile that names one. Any other stays as it is. Reports what
    /// cannot be changed that way. `None` if there is no such preset.
    pub(crate) fn merge(&mut self, mut profile: Node, problems: &mut Problems) -> Option<Merged> {
        let mut new = Vec::new();
        let preset = profile.value.get("preset");
        let preset = preset.and_then(|preset| Some((preset.text()?, preset.referenced)));
        let (Some((name, at)), Yaml::Map(own)) = (preset, &profile.value) else {
            return Some(Merged { node: profile, new });
        };
        let base = match self.values(&name, at) {
            Ok(Node {
                value: Yaml::Map(base),
                ..
            }) => base,
            Ok(_) => Vec::new(),
            Err(message) => {
                problems.add(at, message);
                return None;
            }
        };
        let mut merge = Merge {
            preset: &name,
            new: &mut new,
            problems,
        };
        let merged = merge.keys(own, base);
        new.sort_unstable_by_key(|new| place(new.at));
        profile.value = Yaml::Map(merged);
        Some(Merged { node: profile, new })
    }
}

impl Merged {
    /// What to say if it could not be read as a profile.
    pub(crate) fn explain(&self, wrong: Wrong) -> (Location, String) {
        let (at, mut message) = wrong.into_parts();
        let at = at.unwrap_or(self.node.referenced);
        self.explain_missing(at, &mut message);
        (at, message)
    }

    /// Says what the preset has if a key is missing in something that it does not have.
    pub(crate) fn explain_missing(&self, at: Location, message: &mut String) {
        let found = (self.new).binary_search_by_key(&place(at), |new| place(new.at));
        if (message.starts_with("missing field") || message.contains("needs the key"))
            && let Some(New { others, .. }) = found.ok().and_then(|found| self.new.get(found))
        {
            message.push_str(", because the preset has only ");
            message.push_str(others);
            message.push_str(" here");
        }
    }
}

struct Merge<'a> {
    preset: &'a str,
    new: &'a mut Vec<New>,
    problems: &'a mut Problems,
}

impl Merge<'_> {
    /// The keys of a profile or of something with a name in it.
    fn keys(&mut self, own: &[Entry], base: Map) -> Map {
        let mut merged = self.entries(own, base, |merge, key, own, base| {
            if NAMED.contains(&key) {
                merge.names(own, base)
            } else {
                own.to_vec()
            }
        });
        // Without the last thing in it, the whole is gone too. Nobody can write an empty one.
        let is_there = |(key, value): &Entry| {
            let own = own.iter().find(|(other, _)| other.name() == key.name());
            let is_empty = own.is_some_and(|(_, own)| own.value.is_empty());
            !NAMED.contains(&key.name()) || is_empty || !value.value.is_empty()
        };
        merged.retain(is_there);
        merged
    }

    /// Things that have a name.
    fn names(&mut self, own: &[Entry], base: Map) -> Map {
        let others = all_names(&base);
        let new = own.iter().filter(|(key, _)| {
            let mut base = base.iter();
            !base.any(|(other, _)| other.name() == key.name())
        });
        let new = new.map(|(_, value)| New {
            at: value.referenced,
            others: others.clone(),
        });
        self.new.extend(new);
        self.entries(own, base, |merge, _, own, base| merge.keys(own, base))
    }

    /// Takes `own` instead of what is in `base`. `both` decides about two maps under the same key.
    fn entries(
        &mut self,
        own: &[Entry],
        mut base: Map,
        both: fn(&mut Self, &str, &[Entry], Map) -> Map,
    ) -> Map {
        let is_out = |value: &Node| matches!(&value.value, Yaml::Plain(Value::String(text)) if text == NOTHING);
        let place = |base: &[Entry], key: &Node| {
            let mut base = base.iter();
            base.position(|(other, _)| other.name() == key.name())
        };
        // These come first, so that what is said about the preset has nothing of `own`.
        for (key, _) in own.iter().filter(|(_, value)| is_out(value)) {
            if let Some(place) = place(&base, key) {
                base.remove(place);
            } else {
                let message = format!(
                    "{} has no `{}` here that could be taken out, only {}",
                    self.preset,
                    key.name(),
                    all_names(&base)
                );
                self.problems.add(key.referenced, message);
            }
        }
        // No key comes twice in `own`, so this need not look at what it adds.
        let count = base.len();
        for (key, value) in own.iter().filter(|(_, value)| !is_out(value)) {
            let place = place(base.get(..count).unwrap_or_default(), key);
            let Some((_, old)) = place.and_then(|place| base.get_mut(place)) else {
                base.push((key.clone(), value.clone()));
                continue;
            };
            let mut value = value.clone();
            if let (Yaml::Map(own), Yaml::Map(base)) = (&mut value.value, &mut old.value) {
                *own = both(self, key.name(), own, std::mem::take(base));
            }
            *old = value;
        }
        base
    }
}

fn all_names(map: &[Entry]) -> String {
    let names = map.iter().map(|(key, _)| format!("`{}`", key.name()));
    names.collect::<Vec<_>>().join(", ")
}

fn written_out(yaml: &str) -> Option<String> {
    let mut file = read_tree(yaml).ok()?;
    let mut presets = Presets::default();
    let mut problems = Problems::default();
    let sections = ["phones", "groups"].into_iter();
    let phones = sections
        .filter_map(|section| file.value.get(section))
        .flat_map(entries);
    let mixes = phones.filter_map(|(_, phones)| phones.value.get("profile"));
    let mut used: Vec<_> = mixes.flat_map(names_in).collect();
    used.sort();
    used.dedup();

    let written = file.value.get("profiles").map_or(&[][..], entries);
    let mut has_changed = false;
    let mut profiles = Vec::new();
    for (name, profile) in written {
        used.retain(|used| used != name.name());
        let mut profile = profile.clone();
        if profile.value.get("preset").is_some() {
            has_changed = true;
            profile = presets.merge(profile, &mut problems)?.node;
            is_based_on(&mut profile)?;
        }
        profiles.push((name.clone(), profile));
    }
    for name in used.into_iter().filter(|name| name.contains('/')) {
        has_changed = true;
        let mut profile = presets.values(&name, Location::UNKNOWN).ok()?;
        if let Yaml::Map(keys) = &mut profile.value {
            keys.insert(0, (Node::plain(BASED_ON), Node::plain(&*name)));
        }
        profiles.push((Node::plain(&*name), profile));
    }
    let limits = limit_presets::merged(&file).ok()?;
    if !has_changed && limits.is_none() {
        return None;
    }
    let Yaml::Map(sections) = &mut file.value else {
        return None;
    };
    if let Some(mut limits) = limits
        && let Some((_, place)) = sections.iter_mut().find(|(key, _)| key.name() == "limits")
    {
        is_based_on(&mut limits)?;
        *place = limits;
    }
    let profiles = Node::map(profiles);
    let place = |name| sections.iter().position(|(key, _)| key.name() == name);
    if !has_changed {
        // Only the limits had a preset.
    } else if let Some(place) = place("profiles") {
        sections.get_mut(place)?.1 = profiles;
    } else {
        let place = place("phones").into_iter().chain(place("groups")).min()?;
        sections.insert(place, (Node::plain("profiles"), profiles));
    }
    let mut out =
        "# The scenario with all values of its presets. It gives the same run.\n".to_owned();
    write_map(sections, 0, &mut out);
    Some(out)
}

/// The key that replaces `preset` once a preset is written out.
const BASED_ON: &str = "based_on";

/// Says that something was made from its preset instead of naming it. That comes first.
fn is_based_on(written: &mut Node) -> Option<()> {
    let Yaml::Map(keys) = &mut written.value else {
        return None;
    };
    let place = keys.iter().position(|(key, _)| key.name() == "preset")?;
    let (_, name) = keys.remove(place);
    keys.insert(0, (Node::plain(BASED_ON), name));
    Some(())
}

/// The names of the profiles in a mix.
fn names_in(mix: &Node) -> Vec<String> {
    match &mix.value {
        Yaml::Plain(_) => mix.text().into_iter().collect(),
        Yaml::List(names) => names.iter().filter_map(Node::text).collect(),
        Yaml::Map(shares) => shares
            .iter()
            .map(|(key, _)| key.name().to_owned())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use rusty_core_types::collections::BTreeSet;
    use sha2::{Digest, Sha256};

    use super::*;

    fn files() -> impl Iterator<Item = (&'static str, Node)> {
        FILES
            .iter()
            .map(|(name, _, file)| (*name, parse(file).expect("valid YAML")))
    }

    fn values(file: &Node) -> &Node {
        file.value.get("values").expect("`values`")
    }

    #[expect(clippy::disallowed_methods, reason = "no test runs in a browser")]
    #[test]
    fn a_file_is_called_like_its_preset() {
        let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/presets");
        let files = std::fs::read_dir(directory).expect("the presets");
        let files = files.map(|file| {
            file.expect("a file")
                .file_name()
                .into_string()
                .expect("text")
        });
        let files: BTreeSet<_> = files.filter(|file| file != "checksums.txt").collect();
        let named = FILES.map(|(name, ..)| format!("{}.yaml", name.replace('/', "-")));
        assert_eq!(files, BTreeSet::from(named));
        for (name, _, file) in FILES {
            let path = format!("{directory}/{}.yaml", name.replace('/', "-"));
            assert_eq!(std::fs::read_to_string(path).expect("a file"), file);
            assert!(ProfileName::try_from(name.to_owned()).is_ok(), "{name}");
        }
        assert!(FILES.is_sorted_by_key(|(name, ..)| split(name)));
        assert_eq!(
            Preset::all().count(),
            FILES.len(),
            "each has all that it needs"
        );
        assert!(Preset::find(EXAMPLE).is_ok());
        for preset in Preset::all() {
            let kind = if preset.kind == "limits" {
                Kind::Limits
            } else {
                Kind::Profile
            };
            assert!(kind.has(preset.name), "{}", preset.name);
        }
    }

    /// See `scripts/check-presets.sh`.
    #[test]
    fn the_checksums_are_those_of_the_presets() {
        let checksums = files().map(|(name, file)| {
            let checksum = Sha256::digest(values(&file).to_string());
            let checksum = checksum.iter().fold(String::new(), |mut text, octet| {
                write!(text, "{octet:02x}").expect("a text takes everything");
                text
            });
            format!("{checksum}  {name}\n")
        });
        let checksums: String = checksums.collect();
        assert_eq!(
            include_str!("../presets/checksums.txt"),
            checksums,
            "the values of a preset that is in a release never change, so give new ones a new version. \
             If this one is in none, change the checksum"
        );
    }

    /// The ways to all single values, with all names on the way.
    fn ways(node: &Node, way: &str, all: &mut Vec<String>) {
        match &node.value {
            Yaml::Map(map) if !map.is_empty() => {
                for (key, value) in map {
                    let dot = if way.is_empty() { "" } else { "." };
                    ways(value, &format!("{way}{dot}{}", key.name()), all);
                }
            }
            _ => all.push(way.to_owned()),
        }
    }

    #[test]
    fn each_value_has_a_source() {
        for (name, file) in files() {
            let mut needed = Vec::new();
            ways(values(&file), "", &mut needed);
            let sources = entries(file.value.get("sources").expect("`sources`"));
            let covers = |source: &str, way: &str| {
                let rest = way.strip_prefix(source);
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            };
            for way in &needed {
                let mut sources = sources.iter();
                assert!(
                    sources.any(|(source, _)| covers(source.name(), way)),
                    "{name}: {way} has no source"
                );
            }
            for (source, _) in sources {
                let mut needed = needed.iter();
                assert!(
                    needed.any(|way| covers(source.name(), way)),
                    "{name}: there is no {}",
                    source.name()
                );
            }
        }
    }

    #[test]
    fn a_newer_version_is_known() {
        let all = ["other/3", "phone/1", "phone/2", "phone/10"];
        assert_eq!(newer_among("phone/1", &all), Some("phone/10"));
        assert_eq!(newer_among("phone/9", &all), Some("phone/10"));
        assert_eq!(newer_among("phone/10", &all), None);
        assert_eq!(newer_among("other/3", &all), None);
        assert_eq!(
            unknown_among("phone/3", &all),
            "there is no preset phone/3, only phone/1, phone/2, phone/10"
        );
    }
}
