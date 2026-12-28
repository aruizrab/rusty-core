//! What is added to a scenario while it runs.

use std::collections::{BTreeMap, btree_map::Entry};
use std::fmt;
use std::marker::PhantomData;
use std::time::Duration;

use rusty_core_types::Supi;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::{Location, Spanned};

use super::{FaultFile, File, GroupFile, PhoneFile, Problems, StepFile, Time, present, read};
use crate::{Name, Problem, Scenario, Size};

/// A piece of a scenario file. All its times count from the moment at which it is added.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PieceFile {
    #[serde(default)]
    phones: Section<PhoneFile>,
    #[serde(default)]
    groups: Section<GroupFile>,
    /// New groups that are like one of the run. Only a piece can have them.
    #[serde(default)]
    copies: Section<CopyFile>,
    /// These steps can also be about phones that the run has already, those in groups included.
    #[serde(default)]
    timeline: Vec<StepFile>,
    #[serde(default)]
    faults: Section<FaultFile>,
}

/// What belongs to each name, and where the name is.
struct Section<T> {
    named: BTreeMap<Name, T>,
    places: BTreeMap<Name, Location>,
}

impl<T> Default for Section<T> {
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

/// A new group with phones like those of a group that the run has. They arrive in the same way, but
/// from now on.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyFile {
    of: Spanned<Name>,
    count: Spanned<u32>,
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

/// How much there is in a scenario and in what is added to it, known before anybody adds it. That
/// could take long for a piece that is beyond all bounds.
#[derive(Clone)]
pub struct Growth {
    size: Size,
    /// How many gNBs each group lists, because a copy lists as many.
    lists: BTreeMap<Name, usize>,
    end: Duration,
}

impl Growth {
    /// Only counts, like [`Scenario::size`].
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error.
    pub fn start(yaml: &str) -> Result<Self, Problem> {
        let file: File = read(yaml)?;
        Ok(Self {
            size: super::size_of_file(&file),
            lists: lists(&file.groups).collect(),
            end: file.stop.at.0,
        })
    }

    /// How much there is with everything so far.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// The same with a piece that [`OpenScenario::add`] could add.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error.
    pub fn with(&self, yaml: &str) -> Result<Self, Problem> {
        let piece: PieceFile = read(yaml)?;
        let mut all = self.clone();
        all.lists.extend(lists(&piece.groups.named));
        let (phones, faults) = (piece.phones.named.len(), piece.faults.named.len());
        let new = super::size_of(phones, 0, &piece.groups.named, faults, self.end);
        let size = &mut all.size;
        size.phones = size.phones.saturating_add(new.phones);
        size.faults = size.faults.saturating_add(new.faults);
        size.listed_gnbs = size.listed_gnbs.saturating_add(new.listed_gnbs);
        // Phones of a copy go as far as those of the original.
        size.points = size.points.max(new.points);
        size.turns = size.turns.max(new.turns);
        for (name, copy) in piece.copies.named {
            size.phones = size.phones.saturating_add(copy.count.value.into());
            // Without an original, adding it fails.
            let listed = self.lists.get(&copy.of.value).copied().unwrap_or(0);
            size.listed_gnbs = size.listed_gnbs.saturating_add(listed);
            all.lists.insert(name, listed);
        }
        Ok(all)
    }
}

fn lists(groups: &BTreeMap<Name, GroupFile>) -> impl Iterator<Item = (Name, usize)> {
    let groups = groups.iter();
    groups.map(|(name, group)| (name.clone(), group.listed_gnbs()))
}

/// What [`OpenScenario::add`] makes of a piece of a scenario.
pub struct Added {
    /// The scenario with its new phones and faults. The new steps are not in it.
    pub grown: OpenScenario,
    /// Only the new phones, groups, steps and faults, in a scenario that is otherwise the same.
    /// Its times are those of the run. Its steps can be about phones that are not in it.
    pub new: Scenario,
}

impl OpenScenario {
    /// Parses and validates a scenario file, like [`Scenario::parse`].
    ///
    /// # Errors
    ///
    /// The same.
    pub fn parse(yaml: &str) -> Result<Self, Vec<Problem>> {
        let file = read::<File>(yaml).map_err(|problem| vec![problem])?;
        let mut problems = Problems::default();
        file.check(&mut problems);
        problems.into_result()?;
        let lines = lines(yaml);
        Ok(Self { file, lines })
    }

    /// The scenario with everything that was added, except for the steps.
    #[must_use]
    pub fn scenario(&self) -> Scenario {
        self.file.clone().into_scenario()
    }

    /// Adds a piece of a scenario file with some of the sections `phones`, `groups`, `timeline`
    /// and `faults`. Its times count from `now`. It can also have the section `copies`, with new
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
        let mut piece: PieceFile = read(&text).map_err(|problem| vec![shift(problem)])?;
        let mut problems = Problems {
            known_lines,
            ..Problems::default()
        };
        self.file.fill_copies(&mut piece, &mut problems);
        piece.move_to(now);

        let mut file = self.file.clone();
        // Only the new ones are checked, and in another way.
        let old_steps = std::mem::take(&mut file.timeline);
        let mut new = file.clone();
        new.phones = piece.phones.named.clone();
        new.groups = piece.groups.named.clone();
        new.faults = piece.faults.named.clone();
        self.file.check_new_names(&piece, &mut problems);
        extend("phone", &mut file.phones, piece.phones, &mut problems);
        extend("group", &mut file.groups, piece.groups, &mut problems);
        extend("fault", &mut file.faults, piece.faults, &mut problems);
        // With two of one name, other problems would not make sense.
        problems.into_result().map_err(shift_all)?;
        let mut problems = Problems {
            known_lines,
            ..Problems::default()
        };
        if new.phones.is_empty()
            && new.groups.is_empty()
            && new.faults.is_empty()
            && piece.timeline.is_empty()
        {
            let message = "there is nothing in this, so nothing would happen".to_owned();
            // As for everything outside of this text, `shift` keeps this place.
            problems.found.push(Problem {
                line: 1,
                column: 1,
                message,
            });
        }
        file.check(&mut problems);
        file.check_new_steps(&piece.timeline, &mut problems);
        problems.into_result().map_err(shift_all)?;

        new.timeline = piece.timeline;
        file.timeline = old_steps;
        let lines = known_lines.saturating_add(lines(yaml));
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

/// Adds `new` to `all`, and reports the names that are there already.
fn extend<T>(what: &str, all: &mut BTreeMap<Name, T>, new: Section<T>, problems: &mut Problems) {
    for (name, value) in new.named {
        match all.entry(name) {
            Entry::Vacant(free) => {
                free.insert(value);
            }
            Entry::Occupied(taken) => {
                let Some(&place) = new.places.get(taken.key()) else {
                    continue;
                };
                let message = format!("the run already has a {what} named {}", taken.key());
                problems.add(place, message);
            }
        }
    }
}

impl PieceFile {
    /// Makes its times those of the run.
    fn move_to(&mut self, now: Duration) {
        let steps = self.timeline.iter_mut().map(|step| &mut step.at);
        let groups = self.groups.named.values_mut().map(GroupFile::start_mut);
        let faults = self.faults.named.values_mut().map(FaultFile::at_mut);
        for time in steps.chain(groups).chain(faults) {
            let Time(at) = &mut time.value;
            *at = at.saturating_add(now);
        }
    }
}

impl File {
    /// Makes groups of the copies in a piece, whose times are not yet those of the run.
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
            let Some(original) = self.groups.get(&copy.of.value) else {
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
                Some(Spanned::new(
                    value,
                    copy.count.referenced,
                    copy.count.defined,
                ))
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
        for (name, &place) in &piece.phones.places {
            if self.has_node(name) {
                let message = format!("the run already has a node named {name}");
                problems.add(place, message);
            }
        }
        for name in self.gnbs.keys().chain(self.phones.keys()) {
            let Some((group, number)) = name.as_phone_of_group() else {
                continue;
            };
            let (new, place) = (
                piece.groups.named.get(&group),
                piece.groups.places.get(&group),
            );
            if let (Some(new), Some(&place)) = (new, place)
                && u64::from(number) <= new.count()
            {
                let message = format!(
                    "the run already has {name}, and a phone of this group is called so too"
                );
                problems.add(place, message);
            }
        }
    }

    /// Reports what is wrong with steps that are added while the scenario runs.
    fn check_new_steps(&self, steps: &[StepFile], problems: &mut Problems) {
        let mut latest = Duration::ZERO;
        for step in steps {
            self.check_time(step, &mut latest, problems);
            let phone: &Spanned<Name> = &step.phone;
            if !self.phones.contains_key(&phone.value) && self.group_of(&phone.value).is_none() {
                problems.add(phone.referenced, super::no_phone(&phone.value));
            }
            step.check_keys(problems);
        }
    }
}
