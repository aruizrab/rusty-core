//! Whether the steps of one phone make sense one after the other.

use std::slice;
use std::time::Duration;

use rusty_core_types::{
    Gather as _, PduSessionId,
    collections::{BTreeMap, BTreeSet},
};
use serde_saphyr::Location;

use super::start::Window;
use super::timeline::{ActionWord, For, StepFile};
use super::{DEFAULT_SESSION, File, Problems};
use crate::{Name, ProfileName, Spread};

/// The most rounds of a step that are looked at one by one. If there are more, anything goes for
/// the others.
const MOST_ROUNDS: u32 = 100;

/// The most rounds of all steps that are looked at, for all phones together. In a file with more, some
/// phones are not checked, so that nobody has to wait long. The run finds out anyway.
const MOST_IN_ALL: usize = 2_000_000;

/// Those among all who do a step for whom something is checked: some in a row of the queue.
#[derive(Clone, Copy)]
struct Part {
    /// How many are in front of them.
    before: u32,
    count: u32,
    /// Whether they do it for sure.
    is_sure: bool,
    /// Whether the file names them. For others, a step that is wrong can be for somebody else.
    is_named: bool,
    /// How many can do the step, if the file says it.
    most: Option<u32>,
}

/// A round of a step for one phone, or for all phones of a group.
struct Planned<'a> {
    step: &'a StepFile,
    /// Which of the steps at one moment goes first.
    rank: usize,
    /// The first and the last moment at which it can happen.
    first: Duration,
    last: Duration,
    is_sure: bool,
    is_named: bool,
    /// Whether it is for some of those whom the file names, and this may be somebody else.
    is_for_some: bool,
}

impl<'a> Planned<'a> {
    /// Every round of the step until the end of the run.
    fn rounds(
        (step, window): (&'a StepFile, Window),
        part: Part,
        end: Duration,
    ) -> impl Iterator<Item = Self> {
        let rank = window.rank;
        let (first, last) = match step.spread() {
            _ if step.stages.is_some() => (Duration::ZERO, step.length(part.most)),
            Spread::Gap(gap) => {
                let first = if part.is_sure { part.before } else { 0 };
                let last = part.before.saturating_add(part.count.saturating_sub(1));
                (gap.saturating_mul(first), Some(gap.saturating_mul(last)))
            }
            Spread::Together | Spread::Over(_) => (Duration::ZERO, step.length(part.most)),
        };
        // Without a limit, a stage could have a queue of any length.
        let last = last.unwrap_or(end);
        let begins = move |first: Duration, round| first.saturating_add(step.round(round));
        let of_rounds = move |from: u32, to: u32, is_sure| Self {
            step,
            rank,
            first: begins(window.first, from).saturating_add(first),
            last: if window.is_open {
                Duration::MAX
            } else if window.is_each {
                // Everybody has begun by then.
                begins(window.done, to)
            } else {
                begins(window.last, to).saturating_add(last)
            },
            is_sure,
            is_named: part.is_named,
            is_for_some: part.is_named && !part.is_sure,
        };
        let rounds = step.rounds(window.first, end);
        // Those who may do it or not change nothing for sure, so one entry is enough for them.
        let single = if part.is_sure {
            rounds.min(MOST_ROUNDS)
        } else {
            0
        };
        let rest = (single < rounds).then(|| of_rounds(single, rounds - 1, false));
        let single = (0..single).map(move |round| of_rounds(round, round, true));
        single.chain(rest)
    }
}

/// What a phone can have at some moment, as far as the times in the file decide it.
///
/// What the phone and the network can still end is apart, because the two may collide (TS 24.501
/// §5.5.2.2.6, §5.5.2.3.5 and §6.3.3.5 c), which is worth simulating.
#[derive(Default)]
struct Possible {
    is_registered: bool,
    is_known: bool,
    sessions: BTreeSet<PduSessionId>,
    sessions_of_network: BTreeSet<PduSessionId>,
}

/// The steps of one phone or group.
type Steps<'a> = Vec<((&'a StepFile, Window), Part)>;

/// The steps of each phone and group, also of those of a group with one of its profiles.
type StepsBy<'a> = BTreeMap<(&'a Name, Option<&'a ProfileName>), Steps<'a>>;

/// Reports what a phone cannot do because of its steps before that, such as to leave a network in
/// which it is not. A step for some of many is wrong only if none of them could do it, because the
/// others may be those who are left out.
pub(super) fn check(file: &File, problems: &mut Problems) {
    let windows = file.windows();
    let end = file.stop.at.0;
    let mixes = mixes(file);
    let Some((by_who, of_any)) = steps_of(file, &windows, &mixes) else {
        return;
    };
    // By their place, because a step of a group can be wrong for several who have steps of
    // their own.
    let mut found = BTreeMap::new();
    let mut left = MOST_IN_ALL;
    let mut possible_for_some = BTreeSet::new();
    let mut is_complete = true;
    for (&(who, profile), own) in &by_who {
        if profile.is_none() && mixes.contains_key(who) {
            continue;
        }
        let group = file.group_of(who);
        let is_alone = file.phones.contains_key(who);
        let mut steps = own.clone();
        if !is_alone && let Some(group) = &group {
            let position = who.as_phone_of_group().map_or(0, |(_, number)| number - 1);
            let with_group = by_who.get(&(group, None)).into_iter().flatten();
            steps.extend(with_group.map(|&(step, part)| {
                let before = part.before.saturating_add(position);
                let part = Part {
                    before,
                    count: 1,
                    ..part
                };
                (step, part)
            }));
        } else if !is_alone && !file.groups.contains_key(who) {
            // This has been reported already.
            continue;
        }
        steps.extend(&of_any);
        let steps = steps.into_iter();
        let steps = steps.flat_map(|(step, part)| Planned::rounds(step, part, end));
        let portions = file.portions_of(who, profile.map_or_default(slice::from_ref));
        let mut portions = portions.iter();
        let opens_by_itself =
            portions.any(|portion| portion.count > 0 && portion.keys.open_session_after.is_some());
        let who = match profile {
            Some(profile) => format!("{who} with the profile {profile}"),
            None => who.to_string(),
        };
        // One more than there may be shows that there are too many.
        let steps: Vec<_> = steps.take(left.saturating_add(1)).collect();
        let Some(others) = left.checked_sub(steps.len()) else {
            // Somebody who has not been looked at could do the steps for some of many.
            is_complete = false;
            break;
        };
        left = others;
        let checked = check_steps(&who, steps, opens_by_itself);
        for (at, message, is_for_some) in checked.found {
            found.entry(place(at)).or_insert((at, message, is_for_some));
        }
        possible_for_some.extend(checked.possible_for_some.into_iter().map(place));
    }
    for (place, (at, message, is_for_some)) in found {
        if !possible_for_some.contains(&place) && (is_complete || !is_for_some) {
            problems.add(at, message);
        }
    }
}

/// The steps of each phone and group, and those for whoever is at a gNB. Nothing if there are too
/// many to look at.
fn steps_of<'a>(
    file: &'a File,
    windows: &BTreeMap<&'a Name, Window>,
    mixes: &BTreeMap<&'a Name, Vec<&'a ProfileName>>,
) -> Option<(StepsBy<'a>, Steps<'a>)> {
    // Phones of a group with different profiles can have different steps, so each profile counts
    // alone. Without a profile, a mixed group is there only for its phones that have steps of their
    // own.
    let mut by_who = StepsBy::new();
    let mut entries = 0_usize;
    // Steps for whoever is at a gNB.
    let mut of_any = Vec::new();
    for (name, step) in &file.timeline {
        let Some(window) = windows.get(name).copied() else {
            // It never begins, which has been reported already.
            continue;
        };
        if step.word().is_for() != For::Phones {
            continue;
        }
        let members = &step.members;
        let most = step.most();
        if !members.is_named {
            let part = Part {
                before: 0,
                count: 1,
                is_sure: false,
                is_named: false,
                most,
            };
            of_any.push(((step, window), part));
            continue;
        }
        let mut before = 0_u32;
        for (who, &count) in members.of.names.iter().zip(&members.of.counts) {
            if count == 0 {
                // Nobody in this group has the profile.
                continue;
            }
            let part = Part {
                before,
                count,
                is_named: true,
                is_sure: members.is_sure && step.reaches_all(most.unwrap_or(u32::MAX)),
                most,
            };
            before = before.saturating_add(count);
            let filter = &members.of.filter;
            // A profile can have none of the contracts.
            let chosen = (!filter.contracts.is_empty()).then(|| {
                let portions = file.portions_for(who, filter).into_iter();
                let names = portions.filter_map(|portion| portion.name);
                names.gather::<BTreeSet<_>>()
            });
            let is_chosen = |profile| match &chosen {
                Some(chosen) => chosen.contains(profile),
                None => filter.profiles.is_empty() || filter.profiles.contains(profile),
            };
            let mix = mixes.get(who).map_or(&[][..], Vec::as_slice);
            let mut is_for_all = true;
            for &profile in mix {
                if is_chosen(profile) {
                    let own = by_who.entry((who, Some(profile))).or_default();
                    own.push(((step, window), part));
                } else {
                    is_for_all = false;
                }
            }
            entries = entries.saturating_add(1 + mix.len());
            if entries > MOST_IN_ALL {
                return None;
            }
            let is_sure = part.is_sure && is_for_all;
            let part = Part { is_sure, ..part };
            let all = by_who.entry((who, None)).or_default();
            all.push(((step, window), part));
        }
    }
    Some((by_who, of_any))
}

/// The profiles of each group that names several, without those that no phone gets.
fn mixes(file: &File) -> BTreeMap<&Name, Vec<&ProfileName>> {
    let groups = file
        .groups
        .iter()
        .filter(|(_, group)| group.parts.len() > 1);
    let mixes = groups.map(|(name, group)| {
        let parts = group.parts.iter().filter(|part| part.count > 0);
        (name, parts.map(|part| &part.name).collect())
    });
    mixes.gather()
}

fn place(at: Location) -> (u64, u64) {
    (at.line(), at.column())
}

/// What there is to say about the steps of one phone or group.
#[derive(Default)]
struct Checked {
    /// The steps that it cannot do, why, and whether they are for some of many.
    found: Vec<(Location, String, bool)>,
    /// The steps for some of many that it could do.
    possible_for_some: Vec<Location>,
}

/// Finds steps that `who` cannot do because of what comes before them. If the order of two steps
/// depends on chance, or differs between phones, anything goes for these two.
fn check_steps(who: &str, mut steps: Vec<Planned<'_>>, opens_by_itself: bool) -> Checked {
    steps.sort_by_key(|step| (step.first, step.rank));
    let mut possible = Possible::default();
    let mut checked = Checked::default();
    // Until when an earlier step that takes some time can still happen.
    let mut busy_until = None;
    for (position, step) in steps.iter().enumerate() {
        let takes_time = step.first < step.last;
        let next = steps.get(position + 1);
        let is_certain = busy_until.is_none_or(|until| until < step.first)
            && !(takes_time && next.is_some_and(|next| next.first <= step.last));
        if takes_time {
            busy_until = busy_until.max(Some(step.last));
        }
        let problem = possible.after(who, step, is_certain, opens_by_itself);
        let at = step.step.action.referenced;
        let Some(mut problem) = problem.filter(|_| is_certain && step.is_named) else {
            if step.is_for_some {
                checked.possible_for_some.push(at);
            }
            continue;
        };
        if next.is_some_and(|next| next.first == step.first) {
            problem.push_str(". Steps at the same moment happen in the order of their names");
        }
        checked.found.push((at, problem, step.is_for_some));
    }
    checked
}

impl Possible {
    /// Moves on by one step. If its order is not certain, or not everybody does it, what it ends
    /// stays possible.
    fn after(
        &mut self,
        who: &str,
        step: &Planned<'_>,
        is_in_order: bool,
        opens_by_itself: bool,
    ) -> Option<String> {
        let is_certain = is_in_order && step.is_sure;
        let step = step.step;
        let session = step.session();
        let no_registration = || format!("{who} has no registration left that this step could end");
        let no_session = || format!("{who} has no session {session} that this step could close");
        match step.word() {
            ActionWord::Register | ActionWord::KeepOnline => {
                self.is_registered = true;
                self.is_known = true;
                if is_certain {
                    self.sessions.clear();
                    self.sessions_of_network.clear();
                }
                if opens_by_itself {
                    self.sessions.insert(DEFAULT_SESSION);
                    self.sessions_of_network.insert(DEFAULT_SESSION);
                }
                None
            }
            ActionWord::Deregister | ActionWord::SwitchOff | ActionWord::Vanish => {
                let was_registered = self.is_registered;
                if is_certain && step.lasts.is_some() {
                    // It comes back, and opens its session if it does so by itself.
                    if !opens_by_itself {
                        self.sessions.clear();
                        self.sessions_of_network.clear();
                    }
                } else if is_certain {
                    self.is_registered = false;
                    self.sessions.clear();
                    self.sessions_of_network.clear();
                }
                (!was_registered).then(no_registration)
            }
            ActionWord::NetworkDeregister => {
                let was_known = self.is_known;
                self.is_known &= !is_certain;
                (!was_known).then(no_registration)
            }
            ActionWord::OpenSession => {
                // Also if it is open, because the network may have refused or closed it.
                if self.is_registered || !is_in_order {
                    self.sessions.insert(session);
                    self.sessions_of_network.insert(session);
                    return None;
                }
                Some(format!(
                    "{who} is not registered, so it cannot open a session"
                ))
            }
            ActionWord::CloseSession => {
                let was_open = self.sessions.contains(&session);
                if is_certain {
                    self.sessions.remove(&session);
                }
                (!was_open).then(no_session)
            }
            ActionWord::NetworkCloseSession => {
                let was_open = self.sessions_of_network.contains(&session);
                if is_certain {
                    self.sessions_of_network.remove(&session);
                }
                (!was_open).then(no_session)
            }
            ActionWord::HandOver if !self.is_registered => Some(format!(
                "{who} is not registered, so no gNB can hand it over"
            )),
            ActionWord::HandOver if self.sessions_of_network.is_empty() => Some(format!(
                "{who} has no data session, and gNBs only hand over phones with one"
            )),
            ActionWord::AddSecondGnb | ActionWord::ReleaseSecondGnb if !self.is_registered => Some(
                format!("{who} is not registered, so it cannot have a second gNB"),
            ),
            ActionWord::AddSecondGnb | ActionWord::ReleaseSecondGnb
                if self.sessions_of_network.is_empty() =>
            {
                Some(format!(
                    "{who} has no data session, and only phones with one have a second gNB"
                ))
            }
            // Without a session, there is no answer to a ping, which is worth simulating. And an
            // attacker need not be registered.
            _ => None,
        }
    }
}
