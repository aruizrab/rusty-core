//! Whether the steps of one phone make sense one after the other.

use std::collections::BTreeSet;
use std::time::Duration;

use rusty_core_types::PduSessionId;
use serde_saphyr::Location;

use super::DEFAULT_SESSION;
use super::start::Window;
use super::timeline::{ActionWord, StepFile};
use crate::{Name, Spread};

/// A step with its place among those at the same moment, and when it can begin.
pub(super) type Timed<'a> = (usize, &'a StepFile, Window);

/// A step of one phone, or of all phones of a group.
pub(super) struct Planned<'a> {
    step: &'a StepFile,
    /// Which of the steps at one moment goes first.
    rank: usize,
    /// The first and the last moment at which it can happen.
    first: Duration,
    last: Duration,
}

impl<'a> Planned<'a> {
    /// `position` is the one of the phone, from 0, if this is a step of its group and only this
    /// phone matters. `count` says how many do the step.
    pub(super) fn new((rank, step, window): Timed<'a>, position: Option<u32>, count: u32) -> Self {
        let spread = step.spread();
        let (first, last) = match (spread, position) {
            (Spread::Gap(gap), Some(position)) => {
                let own = gap.saturating_mul(position);
                (own, own)
            }
            _ => (Duration::ZERO, spread.longest(count)),
        };
        Self {
            step,
            rank,
            first: window.first.saturating_add(first),
            last: if window.is_open {
                Duration::MAX
            } else {
                window.last.saturating_add(last)
            },
        }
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

/// Finds steps that `who` cannot do because of what comes before them. If the order of two steps
/// depends on chance, or differs between phones, anything goes for these two.
pub(super) fn check(
    who: &Name,
    mut steps: Vec<Planned<'_>>,
    opens_by_itself: bool,
) -> Vec<(Location, String)> {
    steps.sort_by_key(|step| (step.first, step.rank));
    let mut possible = Possible::default();
    let mut found = Vec::new();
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
        let problem = possible.after(who, step.step, is_certain, opens_by_itself);
        let Some(mut problem) = problem.filter(|_| is_certain) else {
            continue;
        };
        if next.is_some_and(|next| next.first == step.first) {
            problem.push_str(". Steps at the same moment happen in the order of their names");
        }
        found.push((step.step.action.referenced, problem));
    }
    found
}

impl Possible {
    /// Moves on by one step. What an uncertain one ends stays possible.
    fn after(
        &mut self,
        who: &Name,
        step: &StepFile,
        is_certain: bool,
        opens_by_itself: bool,
    ) -> Option<String> {
        let session = step.session();
        let no_registration = || format!("{who} has no registration left that this step could end");
        let no_session = || format!("{who} has no session {session} that this step could close");
        match step.word() {
            ActionWord::Register => {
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
            ActionWord::Deregister | ActionWord::SwitchOff => {
                let was_registered = self.is_registered;
                if is_certain {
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
                if self.is_registered || !is_certain {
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
            // Without a session, there is no answer to a ping, which is worth simulating. And an
            // attacker need not be registered.
            _ => None,
        }
    }
}
