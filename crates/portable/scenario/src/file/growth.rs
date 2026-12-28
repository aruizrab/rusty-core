//! How much there is in a scenario, also once something was added to it.

use std::collections::BTreeMap;
use std::time::Duration;

use super::open::PieceFile;
use super::timeline::{ActionWord, For, StepFile};
use super::who::Named;
use super::{File, GroupFile, read, read_scenario};
use crate::{Name, Problem, Size};

/// How much there is in a scenario and in what is added to it, known before anybody adds it. That
/// could take long for a piece that is beyond all bounds.
#[derive(Clone)]
pub struct Growth {
    size: Size,
    groups: BTreeMap<Name, GroupSize>,
    /// The phones that are in no group.
    listed_phones: u64,
    /// Whom each step names, unless it can be any phone.
    members: BTreeMap<Name, Vec<Name>>,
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
            listed_phones: 0,
            members: BTreeMap::new(),
            end: file.stop.at.0,
        };
        let xn = file.gnbs.values().filter_map(|gnb| gnb.xn.as_ref());
        all.size.gnbs = file.gnbs.len();
        let in_gnbs: usize = xn.map(|others| others.value.len()).sum();
        all.size.listed_gnbs = in_gnbs.saturating_add(file.listed_by_upfs());
        all.add_phones(file.phones.len(), &file.groups);
        all.add_steps(&file.timeline);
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
        all.add_steps(&piece.timeline.named);
        Ok(all)
    }

    fn add_phones(&mut self, phones: usize, groups: &BTreeMap<Name, GroupFile>) {
        self.size.phones = self.size.phones.saturating_add(phones as u64);
        self.listed_phones = self.listed_phones.saturating_add(phones as u64);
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

    fn add_steps(&mut self, steps: &BTreeMap<Name, StepFile>) {
        for step in steps.values() {
            let told = self.phone_steps(step, steps);
            self.size.phone_steps = self.size.phone_steps.saturating_add(told);
            self.size.faults += usize::from(step.interferes());
        }
        for (name, step) in steps {
            if let Some(names) = self.names(step, steps) {
                let names = names.into_iter().cloned().collect();
                self.members.insert(name.clone(), names);
            }
        }
    }

    /// The names of those whom this step may concern, or `None` if it can be any phone. `new` has
    /// the steps that are not in here yet.
    fn names<'a>(
        &'a self,
        step: &'a StepFile,
        new: &'a BTreeMap<Name, StepFile>,
    ) -> Option<Vec<&'a Name>> {
        let mut whom = step.named();
        // Steps that name each other in a circle are wrong, and this ends then too.
        for _ in 0..=new.len() {
            let other = match whom {
                Named::These(names) => return Some(names),
                Named::OfStep(other) => other,
                Named::Anybody => return None,
            };
            if let Some(names) = self.members.get(other) {
                return Some(names.iter().collect());
            }
            whom = new.get(other)?.named();
        }
        None
    }

    /// The most things that this step tells phones, with what they do by themselves after that.
    /// If it is for others, what it does to them again and again.
    fn phone_steps(&self, step: &StepFile, new: &BTreeMap<Name, StepFile>) -> u64 {
        let rounds = step.all_rounds(self.end);
        let names = self.names(step, new);
        if step.word().is_for() != For::Phones {
            let nodes = names.map_or(1, |names| names.len().max(1)) as u64;
            return step.repeat().map_or(0, |_| rounds.saturating_mul(nodes));
        }
        let registers = step.word() == ActionWord::Register;
        // How much each phone does.
        let each = |group: Option<&GroupSize>| {
            let opens = group.filter(|group| registers && group.opens_sessions);
            1 + u64::from(opens.is_some()) + u64::from(opens.is_some_and(|group| group.sends))
        };
        let of_group = |group: &GroupSize| (u64::from(group.count), each(Some(group)));
        let of_name = |name: &Name| {
            if let Some(group) = self.groups.get(name) {
                return of_group(group);
            }
            let group = name.as_phone_of_group().and_then(|(name, number)| {
                let group = self.groups.get(&name)?;
                (number <= group.count).then_some(group)
            });
            (1, each(group))
        };
        let members: Vec<_> = if let Some(names) = names {
            names.into_iter().map(of_name).collect()
        } else {
            let groups = self.groups.values().map(of_group);
            groups.chain([(self.listed_phones, 1)]).collect()
        };
        let all = members.iter().map(|(count, own)| count * own);
        let all = all.fold(0, u64::saturating_add);
        let own = members.iter().map(|(_, own)| *own).max().unwrap_or(0);
        let limit = step.most_members().map(|most| u64::from(most) * own);
        let round = all.min(limit.unwrap_or(u64::MAX));
        round.saturating_mul(rounds)
    }
}
