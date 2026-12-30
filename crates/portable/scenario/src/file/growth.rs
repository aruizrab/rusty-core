//! How much there is in a scenario, also once something was added to it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::open::PieceFile;
use super::profiles::{MixFile, ProfileFile, Profiles};
use super::timeline::{ActionWord, For, StepFile};
use super::{File, GroupFile, gnb_groups, read, read_folded};
use crate::{Name, Problem, Size, spanned::Spanned, start::in_order};

/// How much there is in a scenario and in what is added to it, known before anybody adds it. That
/// could take long for a piece that is beyond all bounds.
#[derive(Clone)]
pub struct Growth {
    size: Size,
    profiles: Arc<Profiles>,
    groups: BTreeMap<Name, GroupSize>,
    /// How many gNBs each group of gNBs has.
    gnb_groups: Arc<BTreeMap<Name, u32>>,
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
    /// How many things each of them does by itself after it registers, at most 1.
    habits: usize,
    /// How often each of them turns until the end of the run, at most.
    turns: u64,
    /// How many streams each of them has.
    streams: usize,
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
    /// How many of these do nothing by themselves after they register, and how many open a data
    /// session.
    by_habits: [u64; 2],
}

impl Crowd {
    /// Adds some that all do the same.
    fn add(&mut self, count: u64, habits: usize) {
        if let Some(all) = self.by_habits.get_mut(habits) {
            *all = all.saturating_add(count);
        }
    }

    /// Adds those of another crowd.
    fn join(&mut self, other: Self) {
        for (all, others) in self.by_habits.iter_mut().zip(other.by_habits) {
            *all = all.saturating_add(others);
        }
    }

    /// How many these are.
    fn members(&self) -> u64 {
        (self.by_habits.iter()).fold(0, |all, count| all.saturating_add(*count))
    }

    /// The most things that one of these does by itself, if there is somebody.
    fn most_habits(&self) -> Option<usize> {
        self.by_habits.iter().rposition(|count| *count > 0)
    }

    /// The most things that this many of them do if each does `own`, and what it does by itself if
    /// `with_habits`.
    fn things(&self, mut limit: u64, own: u64, with_habits: bool) -> u64 {
        let mut things = 0_u64;
        // Those who do most come first, because they may be the ones who are chosen.
        for (habits, count) in (0_u32..2).zip(self.by_habits).rev() {
            let count = count.min(limit);
            limit -= count;
            let each = own + if with_habits { u64::from(habits) } else { 0 };
            things = things.saturating_add(count.saturating_mul(each));
        }
        things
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
            turns: part.turns,
            streams: part.streams,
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
fn habits(keys: &ProfileFile) -> usize {
    usize::from(keys.open_session_after.is_some())
}

impl Growth {
    /// Only counts, like [`Scenario::size`](crate::Scenario::size).
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or what is different in an older format.
    pub fn start(yaml: &str) -> Result<Self, Vec<Problem>> {
        let mut file: File = read_folded(yaml)?;
        let gnb_groups = file.gnb_groups.iter();
        let gnb_groups = gnb_groups.map(|(name, group)| (name.clone(), group.count.value));
        let mut all = Self {
            size: Size::default(),
            profiles: Arc::new(std::mem::take(&mut file.profiles)),
            groups: BTreeMap::new(),
            gnb_groups: Arc::new(gnb_groups.collect()),
            listed_phones: 0,
            members: BTreeMap::new(),
            end: file.stop.at.0,
        };
        let xn = file.gnbs.values().filter_map(|gnb| gnb.xn.as_ref());
        let in_gnbs =
            xn.map(|xn| gnb_groups::count(xn.value.iter().map(|it| &it.value), &all.gnb_groups));
        // Each gNB of a group has its own list.
        let of_groups = file.gnb_groups.values().filter_map(|group| {
            let listed = group.xn.as_ref()?.value.iter().map(|it| &it.value);
            let listed = gnb_groups::count(listed, &all.gnb_groups);
            Some(listed.saturating_mul(group.count.value as usize))
        });
        let in_gnbs = in_gnbs.chain(of_groups).fold(0, usize::saturating_add);
        let in_groups = gnb_groups::count(all.gnb_groups.keys(), &all.gnb_groups);
        let gnbs = file.gnbs.len().saturating_add(in_groups);
        let by_upfs = file.listed_by_upfs(gnbs, &all.gnb_groups);
        all.size.gnbs = gnbs;
        all.size.listed_gnbs = in_gnbs.saturating_add(by_upfs);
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
            let gnbs = group.gnbs.value.iter().map(|gnb| &gnb.value);
            let gnbs = gnb_groups::count(gnbs, &self.gnb_groups);
            if group.place().is_some() {
                let pairs = |gnbs: usize| (gnbs as u64).saturating_mul(gnbs as u64);
                let neighbors = self.size.neighbors.saturating_add(pairs(gnbs));
                // Several groups can go to the same gNBs.
                self.size.neighbors = neighbors.min(pairs(self.size.gnbs));
            }
            let mix = group.profile.clone().map(Arc::new);
            let parts = if mix.is_none() {
                vec![PartSize {
                    name: None,
                    count: group.count.value,
                    habits: habits(&group.own),
                    turns: group.turns(&group.own, self.end),
                    streams: group.own.count_streams(),
                }]
            } else {
                let parts = group.parts.iter().map(|part| {
                    // One that does not exist is reported elsewhere.
                    let keys = self.profiles.get(&part.name);
                    PartSize {
                        name: Some(part.name.clone()),
                        count: part.count,
                        habits: keys.map_or(0, |keys| habits(&keys.value)),
                        turns: keys.map_or(0, |keys| group.turns(&keys.value, self.end)),
                        streams: keys.map_or(0, |keys| keys.value.count_streams()),
                    }
                });
                parts.collect()
            };
            let size = GroupSize::new(parts, mix, gnbs);
            self.add_group(name, size);
        }
    }

    fn add_group(&mut self, name: &Name, group: GroupSize) {
        let size = &mut self.size;
        size.phones = size.phones.saturating_add(group.all.members());
        size.listed_gnbs = size.listed_gnbs.saturating_add(group.listed_gnbs);
        for part in &*group.parts {
            let streams = u64::from(part.count).saturating_mul(part.streams as u64);
            size.streams = size.streams.saturating_add(streams);
        }
        // A copy can be the first in which somebody has a profile.
        let present = group.parts.iter().filter(|part| part.count > 0);
        let turns = present.map(|part| part.turns).max();
        size.turns = size.turns.max(turns.unwrap_or(0));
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
            names: gnb_groups::count(names, &self.gnb_groups) as u64,
            ..Crowd::default()
        };
        for name in names {
            if let Some(group) = self.groups.get(name) {
                crowd.join(group.with(profiles));
                continue;
            }
            let group = name.as_phone_of_group().and_then(|(name, number)| {
                let group = self.groups.get(&name)?;
                (u64::from(number) <= group.all.members()).then_some(group)
            });
            match group.map(|group| group.with(profiles)) {
                // It can be any of these.
                Some(those) => {
                    if let Some(most) = those.most_habits() {
                        crowd.add(1, most);
                    }
                }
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
        let left = self.end.saturating_sub(step.earliest());
        if step.word().is_for() != For::Phones {
            let nodes = crowd.map_or(1, |crowd| crowd.names.max(1));
            let rounds = step.repeat().map_or(0, |_| rounds.saturating_mul(nodes));
            // Whoever comes leaves again.
            let comings = step.comings(nodes, left);
            return rounds.saturating_add(comings.saturating_mul(2));
        }
        let crowd = crowd.unwrap_or_else(|| self.everybody());
        if step.keeps_average() {
            let members = crowd.members();
            let all = rounds.saturating_mul(crowd.things(u64::MAX, 1, true));
            let habits = crowd.most_habits().unwrap_or(0) as u64;
            let comings = step.comings(members, left);
            return all.saturating_add(comings.saturating_mul(2 + habits));
        }
        let comes_back = step.word() == ActionWord::Vanish && step.lasts.is_some();
        let limit = step.most_members().map_or(u64::MAX, u64::from);
        let registers = step.word() == ActionWord::Register || comes_back;
        let round = crowd.things(limit, 1 + u64::from(comes_back), registers);
        round.saturating_mul(rounds)
    }
}
