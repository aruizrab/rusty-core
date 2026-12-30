//! How much there is in a scenario, also once something was added to it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::open::PieceFile;
use super::profiles::{ProfileFile, Profiles};
use super::timeline::{ActionWord, For, StepFile};
use super::{File, GroupFile, read, read_scenario};
use crate::{Name, Problem, Size, start::in_order};

/// How much there is in a scenario and in what is added to it, known before anybody adds it. That
/// could take long for a piece that is beyond all bounds.
#[derive(Clone)]
pub struct Growth {
    size: Size,
    profiles: Arc<Profiles>,
    groups: BTreeMap<Name, GroupSize>,
    /// The phones that are in no group.
    listed_phones: u64,
    /// How many each step names, unless it can be any phone.
    members: BTreeMap<Name, Option<Crowd>>,
    end: Duration,
}

/// What steps and copies of a group multiply.
#[derive(Clone)]
struct GroupSize {
    count: u32,
    /// How many phones have each profile.
    portions: Arc<[(Name, u32)]>,
    listed_gnbs: usize,
    opens_sessions: bool,
    sends: bool,
}

/// Those whom a step may concern.
#[derive(Clone, Copy, Default)]
struct Crowd {
    names: u64,
    /// How many these are.
    members: u64,
    /// How many things all of them do by themselves after they register.
    habits: u64,
    /// The most that one of them does.
    most_habits: u64,
}

impl Crowd {
    /// Adds what one name stands for.
    fn add(&mut self, count: u64, habits: u64) {
        self.names += 1;
        self.members = self.members.saturating_add(count);
        self.habits = self.habits.saturating_add(count.saturating_mul(habits));
        self.most_habits = self.most_habits.max(habits);
    }
}

impl GroupSize {
    /// How many things each phone does by itself after it registers.
    fn habits(&self) -> u64 {
        u64::from(self.opens_sessions) + u64::from(self.opens_sessions && self.sends)
    }
}

impl Growth {
    /// Only counts, like [`Scenario::size`](crate::Scenario::size).
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or what is different in an older format.
    pub fn start(yaml: &str) -> Result<Self, Vec<Problem>> {
        let mut file: File = read_scenario(yaml)?;
        let mut all = Self {
            size: Size::default(),
            profiles: Arc::new(std::mem::take(&mut file.profiles)),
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
                // Adding it works out the mix. Until then, each profile can have all of them.
                let portions = original.portions.iter();
                let portions = portions.map(|(name, _)| (name.clone(), count)).collect();
                // Its phones go as far as those of the original.
                let size = GroupSize {
                    count,
                    portions,
                    ..original.clone()
                };
                all.add_group(name, size);
            }
        }
        if !piece.profiles.named.is_empty() {
            Arc::make_mut(&mut all.profiles).extend(piece.profiles.named);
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
            self.size.turns = self.size.turns.max(group.turns(&self.profiles, self.end));
            // If only some of its phones do something by themselves, that counts for all of them.
            let portions = group.portions(&self.profiles);
            let mut opening = portions.iter().map(|portion| portion.keys);
            let mut sending = opening.clone();
            let size = GroupSize {
                count: group.count.value,
                portions: (portions.iter())
                    .filter_map(|portion| Some((portion.name?.clone(), portion.count)))
                    .collect(),
                listed_gnbs: group.listed_gnbs(),
                opens_sessions: opening.any(|keys| keys.open_session_after.is_some()),
                sends: sending.any(ProfileFile::sends),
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
        let all: Vec<_> = steps.iter().collect();
        let numbers: BTreeMap<_, _> = steps.keys().zip(0..).collect();
        let sources = all.iter().map(|(_, step)| {
            let source = step.source().filter(|_| step.whom().is_none())?;
            numbers.get(source).copied()
        });
        // Steps that name each other in a circle are wrong. What they do does not matter.
        for number in in_order(&sources.collect::<Vec<_>>()) {
            let (name, step) = all[number];
            let profiles = step.chosen_profiles();
            let crowd = match step.whom() {
                Some(names) => Some(self.crowd(names, &profiles)),
                None if step.source().is_none() && !profiles.is_empty() => {
                    Some(self.crowd(self.groups.keys(), &profiles))
                }
                None => step
                    .source()
                    .and_then(|other| self.members.get(other).copied())
                    .flatten(),
            };
            self.members.insert(name.clone(), crowd);
        }
        for (name, step) in steps {
            let crowd = self.members.get(name).copied().flatten();
            let told = self.phone_steps(step, crowd);
            self.size.phone_steps = self.size.phone_steps.saturating_add(told);
            self.size.faults += usize::from(step.interferes());
            self.size.points = self.size.points.max(step.points());
            let turns = step.movement().map_or(0, |it| it.turns(self.end));
            self.size.turns = self.size.turns.max(turns);
        }
    }

    /// Those of these with one of these profiles, or all if there are none.
    fn crowd<'a>(&self, names: impl IntoIterator<Item = &'a Name>, profiles: &[Name]) -> Crowd {
        let mut crowd = Crowd::default();
        for name in names {
            if let Some(group) = self.groups.get(name) {
                let portions = group.portions.iter();
                let fitting = portions.filter(|(profile, _)| profiles.contains(profile));
                let count = if profiles.is_empty() {
                    group.count.into()
                } else {
                    fitting.map(|(_, count)| u64::from(*count)).sum()
                };
                crowd.add(count, group.habits());
                continue;
            }
            let group = name.as_phone_of_group().and_then(|(name, number)| {
                let group = self.groups.get(&name)?;
                (number <= group.count).then_some(group)
            });
            crowd.add(1, group.map_or(0, GroupSize::habits));
        }
        crowd
    }

    /// Every phone so far.
    fn everybody(&self) -> Crowd {
        let mut crowd = Crowd::default();
        crowd.add(self.listed_phones, 0);
        for group in self.groups.values() {
            crowd.add(group.count.into(), group.habits());
        }
        crowd
    }

    /// The most things that this step tells phones, with what they do by themselves after that.
    /// If it is for others, what it does to them again and again. It can be any phone if there is
    /// no `crowd`.
    fn phone_steps(&self, step: &StepFile, crowd: Option<Crowd>) -> u64 {
        let rounds = step.all_rounds(step.earliest(), self.end);
        if step.word().is_for() != For::Phones {
            let nodes = crowd.map_or(1, |crowd| crowd.names.max(1));
            return step.repeat().map_or(0, |_| rounds.saturating_mul(nodes));
        }
        let mut crowd = crowd.unwrap_or_else(|| self.everybody());
        let comes_back = step.word() == ActionWord::Vanish && step.lasts.is_some();
        if step.word() != ActionWord::Register && !comes_back {
            (crowd.habits, crowd.most_habits) = (0, 0);
        }
        let own = 1 + u64::from(comes_back);
        let all = crowd
            .members
            .saturating_mul(own)
            .saturating_add(crowd.habits);
        let limit = step.most_members();
        let limit = limit.map(|most| u64::from(most).saturating_mul(own + crowd.most_habits));
        let round = all.min(limit.unwrap_or(u64::MAX));
        round.saturating_mul(rounds)
    }
}
