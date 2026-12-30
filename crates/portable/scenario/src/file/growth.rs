//! How much there is in a scenario, also once something was added to it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::open::PieceFile;
use super::profiles::{MixFile, ProfileFile, Profiles};
use super::timeline::{ActionWord, For, StepFile};
use super::{File, GroupFile, read, read_scenario};
use crate::{Name, Problem, Size, spanned::Spanned, start::in_order};

/// How much there is in a scenario and in what is added to it, known before anybody adds it. That
/// could take long for a piece that is beyond all bounds.
#[derive(Clone)]
pub struct Growth {
    size: Size,
    profiles: Arc<Profiles>,
    groups: BTreeMap<Name, GroupSize>,
    /// The phones that are in no group.
    listed_phones: u64,
    /// Whom each step names, unless it can be any phone.
    members: BTreeMap<Name, Option<Whom>>,
    end: Duration,
}

/// What steps and copies of a group multiply.
#[derive(Clone)]
struct GroupSize {
    /// All of its phones.
    all: Crowd,
    /// Which profiles the phones have, for copies.
    mix: Option<Arc<Spanned<MixFile>>>,
    /// Those with each profile, sorted by its name. Only one part, without a name, if they have none.
    parts: Arc<[PartSize]>,
    listed_gnbs: usize,
}

/// The phones of a group that have the same profile.
struct PartSize {
    name: Option<Name>,
    count: u32,
    /// How many things each of them does by itself after it registers.
    habits: u64,
}

/// Those whom a step may concern.
#[derive(Clone)]
struct Whom {
    names: Arc<[Name]>,
    /// Only phones with one of these profiles. Any if this is `None`.
    profiles: Option<Vec<Name>>,
    crowd: Crowd,
}

/// How many some phones or nodes are, and what they do.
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
    /// Adds some that all do the same.
    fn add(&mut self, count: u64, habits: u64) {
        self.members = self.members.saturating_add(count);
        self.habits = self.habits.saturating_add(count.saturating_mul(habits));
        if count > 0 {
            self.most_habits = self.most_habits.max(habits);
        }
    }

    /// Adds those of another crowd.
    fn join(&mut self, other: Self) {
        self.members = self.members.saturating_add(other.members);
        self.habits = self.habits.saturating_add(other.habits);
        self.most_habits = self.most_habits.max(other.most_habits);
    }
}

impl GroupSize {
    fn new(parts: Vec<PartSize>, mix: Option<Arc<Spanned<MixFile>>>, listed_gnbs: usize) -> Self {
        let mut all = Crowd::default();
        for part in &parts {
            all.add(part.count.into(), part.habits);
        }
        Self {
            all,
            mix,
            parts: parts.into(),
            listed_gnbs,
        }
    }

    /// The same phones, but this many.
    fn copy(&self, count: u32) -> Self {
        let counts: Vec<_> = match &self.mix {
            Some(mix) => {
                let parts = mix.value.parts(mix.referenced, count);
                parts.into_iter().map(|part| part.count).collect()
            }
            None => vec![count],
        };
        // The number of phones does not change the order of the parts.
        let parts = self.parts.iter().zip(counts);
        let parts = parts.map(|(part, count)| PartSize {
            name: part.name.clone(),
            count,
            habits: part.habits,
        });
        Self::new(parts.collect(), self.mix.clone(), self.listed_gnbs)
    }

    /// Those with one of these profiles, or all if there are none.
    fn with(&self, profiles: Option<&[Name]>) -> Crowd {
        let Some(profiles) = profiles else {
            return self.all;
        };
        let mut crowd = Crowd::default();
        for profile in profiles {
            let place =
                (self.parts).binary_search_by_key(&Some(profile), |part| part.name.as_ref());
            if let Some(part) = place.ok().and_then(|place| self.parts.get(place)) {
                crowd.add(part.count.into(), part.habits);
            }
        }
        crowd
    }
}

/// How many things a phone with these keys does by itself after it registers.
fn habits(keys: &ProfileFile) -> u64 {
    let opens = keys.open_session_after.is_some();
    u64::from(opens) + u64::from(opens && keys.sends())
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
                // Its phones go as far as those of the original.
                all.add_group(name, original.copy(copy.count.value));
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
            let mix = group.profile.clone().map(Arc::new);
            let parts = if mix.is_none() {
                vec![PartSize {
                    name: None,
                    count: group.count.value,
                    habits: habits(&group.own),
                }]
            } else {
                let parts = group.parts.iter().map(|part| {
                    // One that does not exist is reported elsewhere.
                    let keys = self.profiles.get(&part.name);
                    PartSize {
                        name: Some(part.name.clone()),
                        count: part.count,
                        habits: keys.map_or(0, |keys| habits(&keys.value)),
                    }
                });
                parts.collect()
            };
            let size = GroupSize::new(parts, mix, group.listed_gnbs());
            self.add_group(name, size);
        }
    }

    fn add_group(&mut self, name: &Name, group: GroupSize) {
        let size = &mut self.size;
        size.phones = size.phones.saturating_add(group.all.members);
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
        let groups = self.groups.keys().cloned().collect();
        // Steps that name each other in a circle are wrong. What they do does not matter.
        for number in in_order(&sources.collect::<Vec<_>>()) {
            let (name, step) = all[number];
            let whom = self.whom(step, &groups);
            self.members.insert(name.clone(), whom);
        }
        for (name, step) in steps {
            let whom = self.members.get(name).and_then(Option::as_ref);
            let crowd = whom.map(|whom| whom.crowd);
            let told = self.phone_steps(step, crowd);
            self.size.phone_steps = self.size.phone_steps.saturating_add(told);
            self.size.faults += usize::from(step.interferes());
            self.size.points = self.size.points.max(step.points());
            let turns = step.movement().map_or(0, |it| it.turns(self.end));
            self.size.turns = self.size.turns.max(turns);
        }
    }

    /// Those whom a step may concern, unless it can be any phone. `groups` has all groups.
    fn whom(&self, step: &StepFile, groups: &Arc<[Name]>) -> Option<Whom> {
        let profiles = step.chosen_profiles();
        let mut profiles = Some(profiles).filter(|profiles| !profiles.is_empty());
        let names = if let Some(names) = step.whom() {
            names.into_iter().cloned().collect()
        } else {
            let source = step.source().and_then(|other| self.members.get(other));
            let source = source.and_then(Option::as_ref);
            let Some(profiles) = &mut profiles else {
                return source.cloned();
            };
            if let Some(others) = source.and_then(|source| source.profiles.as_ref()) {
                profiles.retain(|profile| others.contains(profile));
            }
            Arc::clone(source.map_or(groups, |source| &source.names))
        };
        let crowd = self.crowd(&names, profiles.as_deref());
        Some(Whom {
            names,
            profiles,
            crowd,
        })
    }

    /// Those of these with one of these profiles, or all if there are none.
    fn crowd(&self, names: &[Name], profiles: Option<&[Name]>) -> Crowd {
        let mut crowd = Crowd {
            names: names.len() as u64,
            ..Crowd::default()
        };
        for name in names {
            if let Some(group) = self.groups.get(name) {
                crowd.join(group.with(profiles));
                continue;
            }
            let group = name.as_phone_of_group().and_then(|(name, number)| {
                let group = self.groups.get(&name)?;
                (u64::from(number) <= group.all.members).then_some(group)
            });
            match group.map(|group| group.with(profiles)) {
                // It can be any of these.
                Some(those) => crowd.add(those.members.min(1), those.most_habits),
                None => crowd.add(1, 0),
            }
        }
        crowd
    }

    /// Every phone so far.
    fn everybody(&self) -> Crowd {
        let mut crowd = Crowd::default();
        crowd.add(self.listed_phones, 0);
        for group in self.groups.values() {
            crowd.join(group.all);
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
