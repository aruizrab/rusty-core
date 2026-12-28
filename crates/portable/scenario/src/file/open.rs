//! What is added to a scenario while it runs.

use std::collections::{BTreeMap, btree_map::Entry};
use std::time::Duration;

use serde::Deserialize;
use serde_saphyr::{Location, Spanned};

use super::{FaultFile, File, GroupFile, PhoneFile, Problems, StepFile, Time, read};
use crate::{Name, Problem, Scenario, Size};

/// A piece of a scenario file. All its times count from the moment at which it is added.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PieceFile {
    #[serde(default)]
    phones: BTreeMap<Name, PhoneFile>,
    #[serde(default)]
    groups: BTreeMap<Name, GroupFile>,
    /// These steps can also be about phones that the run has already, those in groups included.
    #[serde(default)]
    timeline: Vec<StepFile>,
    #[serde(default)]
    faults: BTreeMap<Name, FaultFile>,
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

    /// How much there is in a piece that [`OpenScenario::add`] could add to a scenario that ends at
    /// `end`, like [`Scenario::size`]. It has no gNBs.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error.
    pub fn size_of_piece(yaml: &str, end: Duration) -> Result<Size, Problem> {
        let piece: PieceFile = read(yaml)?;
        Ok(super::size_of(
            piece.phones.len(),
            0,
            &piece.groups,
            piece.faults.len(),
            end,
        ))
    }

    /// Adds a piece of a scenario file with some of the sections `phones`, `groups`, `timeline`
    /// and `faults`. Its times count from `now`.
    ///
    /// Everything that is wrong in a file is wrong here too, except that a step can ask for
    /// something that makes no sense, because nobody knows what state the phone will be in.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or else every contradiction. Lines are those of
    /// `yaml`.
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
        // Empty lines in front of it make its places unique.
        let mut text = "\n".repeat(usize::try_from(known_lines).unwrap_or(usize::MAX));
        text.push_str(yaml);
        let mut piece: PieceFile = read(&text).map_err(|problem| vec![shift(problem)])?;
        let mut problems = Problems {
            known_lines,
            ..Problems::default()
        };
        piece.move_to(now);

        let mut file = self.file.clone();
        // Only the new ones are checked, and in another way.
        let old_steps = std::mem::take(&mut file.timeline);
        let mut new = file.clone();
        new.phones = piece.phones.clone();
        new.groups = piece.groups.clone();
        new.faults = piece.faults.clone();
        extend(
            "phone",
            &mut file.phones,
            piece.phones,
            &mut problems,
            |phone| phone.supi.referenced,
        );
        extend(
            "group",
            &mut file.groups,
            piece.groups,
            &mut problems,
            GroupFile::place,
        );
        extend(
            "fault",
            &mut file.faults,
            piece.faults,
            &mut problems,
            FaultFile::place,
        );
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
        problems
            .into_result()
            .map_err(|problems| problems.into_iter().map(shift).collect::<Vec<_>>())?;

        new.timeline = piece.timeline;
        file.timeline = old_steps;
        let lines = known_lines.saturating_add(lines(yaml));
        Ok(Added {
            grown: Self { file, lines },
            new: new.into_scenario(),
        })
    }
}

/// At least one, so that no two texts share a line.
fn lines(yaml: &str) -> u64 {
    // YAML also ends lines with a carriage return alone.
    yaml.bytes().filter(|octet| b"\r\n".contains(octet)).count() as u64 + 1
}

/// Adds `new` to `all`, and reports the names that are there already.
fn extend<T>(
    what: &str,
    all: &mut BTreeMap<Name, T>,
    new: BTreeMap<Name, T>,
    problems: &mut Problems,
    place: impl Fn(&T) -> Location,
) {
    for (name, value) in new {
        match all.entry(name) {
            Entry::Vacant(free) => {
                free.insert(value);
            }
            Entry::Occupied(taken) => {
                let message = format!("the run already has a {what} named {}", taken.key());
                problems.add(place(&value), message);
            }
        }
    }
}

impl PieceFile {
    /// Makes its times those of the run.
    fn move_to(&mut self, now: Duration) {
        let steps = self.timeline.iter_mut().map(|step| &mut step.at);
        let groups = self.groups.values_mut().map(GroupFile::start_mut);
        let faults = self.faults.values_mut().map(FaultFile::at_mut);
        for time in steps.chain(groups).chain(faults) {
            let Time(at) = &mut time.value;
            *at = at.saturating_add(now);
        }
    }
}

impl File {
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
