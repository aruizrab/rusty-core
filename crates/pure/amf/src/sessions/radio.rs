//! What the gNB of a phone was told about its sessions.

use alloc::{collections::VecDeque, vec::Vec};
use core::time::Duration;

use rusty_core_node::Time;
use rusty_core_types::{PduSessionId, SmallMap};
use serde::{Deserialize, Serialize};

use super::contexts::Owner;

/// After how long the answer of a gNB to a task is taken for lost. Our choice: much longer than it
/// takes, and shorter than a phone waits for its answer (T3517, TS 24.501 §10.2).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// What a gNB has to do for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Task {
    SetUp,
    Release,
}

/// Who gave a gNB a task, and wants to know the outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Client {
    /// The SMF that serves the session.
    Smf(Owner),
    /// The AMF on its own. It does not wait for the outcome.
    Amf,
}

/// A task that the gNB has not answered yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    task: Task,
    client: Client,
    since: Time,
}

impl Pending {
    fn is_lost(&self, now: Time) -> bool {
        now.since(self.since) >= ANSWER_TIMEOUT
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct RadioSession {
    /// Whether the gNB has the session, going by its answers.
    is_there: bool,
    /// In the order in which they were sent.
    pending: VecDeque<Pending>,
}

impl RadioSession {
    /// Whether the gNB has the session, or will have it once it has done its tasks.
    fn is_set_up(&self) -> bool {
        let last = self.pending.back();
        last.map_or(self.is_there, |told| told.task == Task::SetUp)
    }
}

/// The sessions of a phone at its gNB.
///
/// The gNB names a session only by its number, which the phone may use again while an
/// answer is under way. The order of the answers says which session each is about.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RadioSessions(SmallMap<PduSessionId, RadioSession>);

impl RadioSessions {
    /// A gNB has these sessions, although it was not told to set them up one by one.
    pub(crate) fn with(sessions: &[PduSessionId]) -> Self {
        let mut radio = SmallMap::default();
        for session in sessions {
            let there = RadioSession {
                is_there: true,
                pending: VecDeque::new(),
            };
            radio.insert(*session, there);
        }
        Self(radio)
    }

    /// Records that the gNB was told to do something. If its last answer is lost, those from before
    /// are too. To wait for them would mean that each later answer is taken for the one before.
    pub(crate) fn told(&mut self, session: PduSessionId, task: Task, client: Client, now: Time) {
        let mut radio = self.0.remove(&session).unwrap_or_default();
        if radio.pending.back().is_some_and(|told| told.is_lost(now)) {
            radio.pending.clear();
        }
        radio.pending.push_back(Pending {
            task,
            client,
            since: now,
        });
        self.0.insert(session, radio);
    }

    /// Forgets the sessions, because the connection ends. Returns them, also those that the
    /// gNB has not answered for.
    pub(crate) fn take(&mut self) -> Vec<PduSessionId> {
        let all = core::mem::take(&mut self.0);
        all.keys().copied().collect()
    }

    /// The gNB lets go of a session by itself.
    pub(crate) fn lost(&mut self, session: PduSessionId) {
        self.0.remove(&session);
    }

    pub(crate) fn is_set_up(&self, session: PduSessionId) -> bool {
        self.0.get(&session).is_some_and(RadioSession::is_set_up)
    }

    /// Whether the gNB was told to do something about a session, and can still answer.
    pub(crate) fn is_under_way(&self, session: PduSessionId, now: Time) -> bool {
        let last = self.0.get(&session).and_then(|radio| radio.pending.back());
        last.is_some_and(|told| !told.is_lost(now))
    }

    /// Records an answer of the gNB. Returns who wants to know it, or `None` if the gNB was
    /// not told to do this. Nobody wants to know how a setup went if the gNB was told since to
    /// release the session and set it up again.
    pub(crate) fn answered(
        &mut self,
        session: PduSessionId,
        task: Task,
        succeeded: bool,
    ) -> Option<Client> {
        let radio = self.0.get_mut(&session)?;
        let position = radio.pending.iter().position(|told| told.task == task)?;
        // The answer to a setup before this release is late.
        if task == Task::SetUp && position > 0 {
            return None;
        }
        // The gNB never answered what came before.
        let told = radio.pending.drain(..=position).next_back()?;
        match task {
            // A gNB that refuses a session can have it already (TS 38.413 §8.2.1.4).
            Task::SetUp => radio.is_there |= succeeded,
            Task::Release => radio.is_there = false,
        }
        let is_repeated = task == Task::SetUp && radio.pending.iter().any(|it| it.task == task);
        if radio.pending.is_empty() && !radio.is_there {
            self.0.remove(&session);
        }
        Some(if is_repeated {
            Client::Amf
        } else {
            told.client
        })
    }
}
