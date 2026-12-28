//! How much there is in a scenario, also once something was added to it.

use std::collections::BTreeMap;
use std::time::Duration;

use super::open::PieceFile;
use super::timeline::{ActionWord, StepFile};
use super::{File, GroupFile, read, read_scenario};
use crate::{Name, Problem, Size};

/// How much there is in a scenario and in what is added to it, known before anybody adds it. That
/// could take long for a piece that is beyond all bounds.
#[derive(Clone)]
pub struct Growth {
    size: Size,
    groups: BTreeMap<Name, GroupSize>,
    end: Duration,
}

/// What steps and copies of a group multiply.
#[derive(Clone, Copy)]
struct GroupSize {
    count: u32,
    listed_gnbs: usize,
    opens_sessions: bool,
    sends: bool,
}

impl Growth {
    /// Only counts, like [`Scenario::size`](crate::Scenario::size).
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or what is different in an older format.
    pub fn start(yaml: &str) -> Result<Self, Vec<Problem>> {
        let file: File = read_scenario(yaml)?;
        let mut all = Self {
            size: Size::default(),
            groups: BTreeMap::new(),
            end: file.stop.at.0,
        };
        let xn = file.gnbs.values().filter_map(|gnb| gnb.xn.as_ref());
        all.size.gnbs = file.gnbs.len();
        let in_gnbs: usize = xn.map(|others| others.value.len()).sum();
        all.size.listed_gnbs = in_gnbs.saturating_add(file.listed_by_upfs());
        all.add_phones(file.phones.len(), &file.groups);
        all.add_steps(file.timeline.values());
        Ok(all)
    }

    /// How much there is with everything so far.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// The same with a piece that [`OpenScenario::add`](crate::OpenScenario::add) could add.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error.
    pub fn with(&self, yaml: &str) -> Result<Self, Problem> {
        let piece: PieceFile = read(yaml)?;
        let mut all = self.clone();
        for (name, copy) in &piece.copies.named {
            // Without an original, adding it fails.
            if let Some(original) = self.groups.get(&copy.of.value) {
                let count = copy.count.value;
                // Its phones go as far as those of the original.
                all.add_group(name, GroupSize { count, ..*original });
            }
        }
        all.add_phones(piece.phones.named.len(), &piece.groups.named);
        all.add_steps(piece.timeline.named.values());
        Ok(all)
    }

    fn add_phones(&mut self, phones: usize, groups: &BTreeMap<Name, GroupFile>) {
        self.size.phones = self.size.phones.saturating_add(phones as u64);
        for (name, group) in groups {
            self.size.points = self.size.points.max(group.points());
            self.size.turns = self.size.turns.max(group.turns(self.end));
            let size = GroupSize {
                count: group.count.value,
                listed_gnbs: group.listed_gnbs(),
                opens_sessions: group.open_session_after.is_some(),
                sends: group.sends(),
            };
            self.add_group(name, size);
        }
    }

    fn add_group(&mut self, name: &Name, group: GroupSize) {
        let size = &mut self.size;
        size.phones = size.phones.saturating_add(group.count.into());
        size.listed_gnbs = size.listed_gnbs.saturating_add(group.listed_gnbs);
        self.groups.insert(name.clone(), group);
    }

    fn add_steps<'a>(&mut self, steps: impl Iterator<Item = &'a StepFile>) {
        for step in steps {
            let told = self.phone_steps(step);
            self.size.phone_steps = self.size.phone_steps.saturating_add(told);
            self.size.faults += usize::from(step.interferes());
        }
    }

    /// How many things this step tells phones, with what they do by themselves after that.
    fn phone_steps(&self, step: &StepFile) -> u64 {
        let Some(who) = step.phones() else { return 0 };
        let whole = self.groups.get(who);
        let count = whole.map_or(1, |group| group.count);
        let group = whole.or_else(|| {
            let (name, number) = who.as_phone_of_group()?;
            let group = self.groups.get(&name)?;
            (number <= group.count).then_some(group)
        });
        let opens =
            step.word() == ActionWord::Register && group.is_some_and(|group| group.opens_sessions);
        let sends = opens && group.is_some_and(|group| group.sends);
        u64::from(count) * (1 + u64::from(opens) + u64::from(sends))
    }
}
