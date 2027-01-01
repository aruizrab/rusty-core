//! What is added to a scenario while it runs.

use std::fmt::{self, Display};
use std::marker::PhantomData;
use std::time::Duration;

use rusty_core_types::{
    Gather as _, Supi,
    collections::{BTreeMap, btree_map::Entry},
};
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::Location;

use super::contracts::ContractFile;
use super::phones::{PhoneFile, WrittenPhone};
use super::profiles::{ProfileFile, Profiles, ReadProfiles};
use super::{
    File, GroupFile, Problems, StepFile, checked, phones, present, read_scenario, read_tree,
    read_type,
};
use crate::{Name, Problem, ProfileName, Scenario, spanned::Spanned, yaml::Yaml};

/// A piece of a scenario file. All its times count from the moment at which it is added.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PieceFile {
    #[serde(default, rename = "phones")]
    written_phones: Section<WrittenPhone>,
    /// Those of them that do nothing by themselves and are nowhere. The others are in `groups`.
    #[serde(skip)]
    pub(super) phones: Section<PhoneFile>,
    #[serde(default)]
    pub(super) groups: Section<GroupFile>,
    /// New profiles for new groups. These can also have those of the run.
    #[serde(default, rename = "profiles")]
    #[expect(dead_code, reason = "they are read by themselves")]
    written_profiles: Option<IgnoredAny>,
    /// What these say.
    #[serde(skip)]
    pub(super) profiles: Section<Spanned<ProfileFile>, ProfileName>,
    /// The presets that groups name themselves.
    #[serde(skip)]
    pub(super) presets: Profiles,
    /// New contracts for new phones and groups. These can also have those of the run.
    #[serde(default)]
    pub(super) contracts: Section<Spanned<ContractFile>>,
    /// New groups that are like one of the run. Only a piece can have them.
    #[serde(default)]
    pub(super) copies: Section<CopyFile>,
    /// These steps can also be about phones that the run has already, those in groups included.
    #[serde(default)]
    pub(super) timeline: Section<StepFile>,
}

/// What belongs to each name, and where the name is.
pub(super) struct Section<T, N = Name> {
    pub(super) named: BTreeMap<N, T>,
    pub(super) places: BTreeMap<N, Location>,
}

impl<T, N> Default for Section<T, N> {
    fn default() -> Self {
        Self {
            named: BTreeMap::new(),
            places: BTreeMap::new(),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Section<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(SectionVisitor(PhantomData))
    }
}

struct SectionVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for SectionVisitor<T> {
    type Value = Section<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut section = Section::default();
        while let Some((name, value)) = map.next_entry::<Spanned<Name>, T>()? {
            section.places.insert(name.value.clone(), name.referenced);
            section.named.insert(name.value, value);
        }
        Ok(section)
    }
}

/// A new group with phones like those of a group that the run has.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CopyFile {
    pub(super) of: Spanned<Name>,
    pub(super) count: Spanned<u32>,
    /// If absent, the one after the highest identity of the run.
    #[serde(default, deserialize_with = "present")]
    first_supi: Option<Spanned<Supi>>,
}

/// A scenario to which phones, steps and faults can be added while it runs.
#[derive(Clone)]
pub struct OpenScenario {
    file: File,
    /// How many lines all texts so far have. Those of the next one count from there, so that it is
    /// known which text a value comes from.
    lines: u64,
}

/// What [`OpenScenario::add`] makes of a piece of a scenario.
pub struct Added {
    /// The scenario with everything new.
    pub grown: OpenScenario,
    /// Only the new phones, groups and steps, in a scenario that is otherwise the same. Its times
    /// are those of the run. Its steps can be about phones and other steps that are not in it.
    pub new: Scenario,
}

impl Added {
    /// The number of this step in the run. The new ones follow those that the run has already, in
    /// the order of their names.
    #[must_use]
    pub fn number_of(&self, step: &Name) -> Option<u32> {
        self.grown.file.numbers.get(step).copied()
    }
}

impl OpenScenario {
    /// Parses and validates a scenario file, like [`Scenario::parse`].
    ///
    /// # Errors
    ///
    /// The same.
    pub fn parse(yaml: &str) -> Result<Self, Vec<Problem>> {
        let (mut file, problems) = read_scenario(yaml)?;
        checked(&file, problems)?;
        file.numbers = file.timeline.keys().cloned().zip(0..).gather();
        let lines = lines(yaml);
        Ok(Self { file, lines })
    }

    /// The scenario with everything that was added.
    #[must_use]
    pub fn scenario(&self) -> Scenario {
        self.file.clone().into_scenario()
    }

    /// Adds a piece of a scenario file with some of the sections `phones`, `contracts`, `profiles`,
    /// `groups` and `timeline`. Its times count from `now`. It can also have the section `copies`, with new
    /// groups that are like one of the run.
    ///
    /// Everything that is wrong in a file is wrong here too, except that a step can ask for
    /// something that makes no sense, because nobody knows what state the phone will be in.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or else every name that is taken, or else every
    /// contradiction. Lines are those of `yaml`.
    pub fn add(&self, yaml: &str, now: Duration) -> Result<Added, Vec<Problem>> {
        let known_lines = self.lines;
        let shift = |mut problem: Problem| {
            if problem.line > known_lines {
                problem.line -= known_lines;
            } else {
                // The text that was there before is only wrong because of this one.
                (problem.line, problem.column) = (1, 1);
            }
            problem
        };
        let shift_all =
            |problems: Vec<Problem>| problems.into_iter().map(shift).collect::<Vec<_>>();
        // Empty lines in front of it make its places unique.
        let mut text = "\n".repeat(usize::try_from(known_lines).unwrap_or(usize::MAX));
        text.push_str(yaml);
        let mut piece = PieceFile::read(&text, &self.file.profiles).map_err(shift_all)?;
        let nothing_wrong = || Problems {
            known_lines,
            ..Problems::default()
        };
        let mut problems = nothing_wrong();
        self.file.fill_copies(&mut piece, &mut problems);
        let new_groups = piece.groups.named.values_mut();
        self.file.unfold_lists(new_groups, &mut problems);
        piece.move_to(now);
        for group in piece.groups.named.values_mut() {
            group.added_at = known_lines;
        }

        self.file.check_new_names(&piece, &mut problems);
        let mut file = self.file.clone();
        extend(
            |_, _| "a profile",
            &mut file.profiles,
            piece.profiles,
            &mut problems,
        );
        for (name, preset) in piece.presets {
            file.profiles.entry(name).or_insert(preset);
        }
        extend(
            |_, _| "a contract",
            &mut file.contracts,
            piece.contracts,
            &mut problems,
        );
        let mut new = file.clone();
        new.phones = piece.phones.named.clone();
        new.groups = piece.groups.named.clone();
        let new_steps = piece.timeline.named.len();
        extend(
            |_, _| "a phone",
            &mut file.phones,
            piece.phones,
            &mut problems,
        );
        let what = |old: &GroupFile, new: &GroupFile| match (old.is_listed, new.is_listed) {
            (true, true) => "a phone",
            (false, false) => "a group",
            _ => "something",
        };
        extend(what, &mut file.groups, piece.groups, &mut problems);
        extend(
            |_, _| "a step",
            &mut file.timeline,
            piece.timeline,
            &mut problems,
        );
        // With two of one name, other problems would not make sense.
        problems.into_result().map_err(shift_all)?;
        let mut problems = nothing_wrong();
        if new.phones.is_empty() && new.groups.is_empty() && new_steps == 0 {
            let message = "there is nothing in this, so nothing would happen".to_owned();
            // As for everything outside of this text, `shift` keeps this place.
            problems.found.push(Problem {
                line: 1,
                column: 1,
                message,
            });
        }
        file.find_members();
        new.timeline = (file.timeline.iter())
            .filter(|(name, _)| !self.file.timeline.contains_key(*name))
            .map(|(name, step)| (name.clone(), step.clone()))
            .gather();
        // Not the order of steps, because nobody knows what state a phone will be in.
        file.check(&mut problems);
        problems.into_result().map_err(shift_all)?;

        let lines = known_lines.saturating_add(lines(yaml));
        let new_steps = new.timeline.keys().cloned();
        let numbers = (0..).skip(self.file.numbers.len());
        file.numbers.extend(new_steps.zip(numbers));
        Ok(Added {
            grown: Self { file, lines },
            new: new.into_scenario(),
        })
    }
}

type Phones<'a> = (&'a BTreeMap<Name, PhoneFile>, &'a BTreeMap<Name, GroupFile>);

fn highest_supi(all: [Phones<'_>; 2]) -> Option<Supi> {
    let supis = all.into_iter().flat_map(|(phones, groups)| {
        let phones = phones.values().map(|phone| Some(phone.supi.value));
        phones.chain(groups.values().map(GroupFile::last_supi))
    });
    supis.flatten().max()
}

/// At least one, so that no two texts share a line.
fn lines(yaml: &str) -> u64 {
    // YAML also ends lines with a carriage return alone.
    yaml.bytes().filter(|octet| b"\r\n".contains(octet)).count() as u64 + 1
}

/// Adds `new` to `all`, and reports the names that are there already. `what` says what an old and a new
/// one with the same name are.
fn extend<T, N: Ord + Clone + Display>(
    what: impl Fn(&T, &T) -> &'static str,
    all: &mut BTreeMap<N, T>,
    new: Section<T, N>,
    problems: &mut Problems,
) {
    for (name, value) in new.named {
        match all.entry(name) {
            Entry::Vacant(free) => {
                free.insert(value);
            }
            Entry::Occupied(taken) => {
                let Some(&place) = new.places.get(taken.key()) else {
                    continue;
                };
                let what = what(taken.get(), &value);
                let message = format!("the run already has {what} named {}", taken.key());
                problems.add(place, message);
            }
        }
    }
}

impl PieceFile {
    /// Fails at the first thing that it does not understand, or with all of that in the profiles.
    /// `known` are the profiles of the run.
    pub(super) fn read(yaml: &str, known: &Profiles) -> Result<Self, Vec<Problem>> {
        let mut tree = read_tree(yaml).map_err(|problem| vec![problem])?;
        if tree.value.is_empty() {
            // Nothing at all is fine too, and reported elsewhere.
            tree.value = Yaml::Map(Vec::new());
        }
        let mut piece: Self = read_type(&tree).map_err(|problem| vec![problem])?;
        let mut problems = Problems::default();
        let phones = std::mem::take(&mut piece.written_phones);
        piece.phones.named = phones::sort(phones.named, &mut piece.groups.named, &mut problems);
        problems.into_result()?;
        for (name, place) in phones.places {
            let is_plain = piece.phones.named.contains_key(&name);
            let section = if is_plain {
                &mut piece.phones.places
            } else {
                &mut piece.groups.places
            };
            section.insert(name, place);
        }
        let written = tree.value.get("profiles");
        let read = ReadProfiles::new(written, piece.groups.named.values(), known)?;
        piece.profiles = read.own;
        piece.presets = read.presets;
        Ok(piece)
    }

    /// Makes its times those of the run.
    fn move_to(&mut self, now: Duration) {
        for step in self.timeline.named.values_mut() {
            step.move_to(now);
        }
    }
}

impl File {
    /// Makes groups of the copies in a piece.
    fn fill_copies(&self, piece: &mut PieceFile, problems: &mut Problems) {
        let copies = std::mem::take(&mut piece.copies);
        for (name, copy) in copies.named {
            let Some(&place) = copies.places.get(&name) else {
                continue;
            };
            if copy.count.value == 0 {
                let message = "a copy has at least one phone".to_owned();
                problems.add(copy.count.referenced, message);
                continue;
            }
            let original = self.groups.get(&copy.of.value);
            let Some(original) = original.filter(|group| !group.is_listed) else {
                let message = format!("the run has no group named {}", copy.of.value);
                problems.add(copy.of.referenced, message);
                continue;
            };
            let first_supi = copy.first_supi.or_else(|| {
                let all = [
                    (&self.phones, &self.groups),
                    (&piece.phones.named, &piece.groups.named),
                ];
                let value = highest_supi(all)?.plus(1)?;
                let last = value.plus(copy.count.value - 1)?;
                self.has_supi(last).then_some(())?;
                Some(Spanned::new(value, copy.count.referenced))
            });
            let Some(first_supi) = first_supi else {
                let message =
                    "too few identities are left after the highest one, so give a `first_supi`";
                problems.add(copy.count.referenced, message.to_owned());
                continue;
            };
            match piece.groups.named.entry(name) {
                Entry::Vacant(free) => {
                    piece.groups.places.insert(free.key().clone(), place);
                    free.insert(original.copy(copy.count, first_supi));
                }
                Entry::Occupied(taken) => {
                    let message = format!("a group and a copy are both called {}", taken.key());
                    problems.add(place, message);
                }
            }
        }
    }

    /// Reports new phones and groups that take the name of a node that the run has. Those that
    /// take the name of a phone or group in the same section are left to [`extend`].
    fn check_new_names(&self, piece: &PieceFile, problems: &mut Problems) {
        let phones = piece.phones.places.iter();
        let phones = phones.map(|new| (new, self.groups.contains_key(new.0)));
        let groups = piece.groups.places.iter();
        let groups = groups.map(|new| (new, self.phones.contains_key(new.0)));
        for ((name, &place), is_other_kind) in phones.chain(groups) {
            if is_other_kind || self.has_node(name) || self.group_of(name).is_some() {
                let message = format!("the run already has something named {name}");
                problems.add(place, message);
            }
        }
        let upfs = self.upfs().into_iter().flat_map(BTreeMap::keys);
        let names = self.gnbs.keys().chain(self.phones.keys());
        let names = names.chain(self.groups.keys()).chain(upfs);
        for name in names.chain(self.network.servers.keys()) {
            let Some((group, number)) = name.as_phone_of_group() else {
                continue;
            };
            let (new, place) = (
                piece.groups.named.get(&group),
                piece.groups.places.get(&group),
            );
            if let (Some(new), Some(&place)) = (new, place)
                && !new.is_listed
                && number <= new.count.value
            {
                let message = format!(
                    "the run already has {name}, and a phone of this group is called so too"
                );
                problems.add(place, message);
            }
        }
    }
}
