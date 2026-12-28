//! What the gNB of a phone was told about its sessions.

use alloc::{boxed::Box, collections::VecDeque, vec::Vec};
use core::time::Duration;

use rusty_core_node::Time;
use rusty_core_types::{PduSessionId, SmallMap};
use serde::{Deserialize, Serialize};

use super::{Delivery, contexts::Owner};

/// How long a gNB has for a task before the AMF believes that a message was lost. Our choice: much
/// longer than it takes, and shorter than a phone waits for its answer (T3517, TS 24.501 §10.2).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// After how long an answer does not come any more. Our choice: half as long as the SMF waits, so
/// that a session that it wants to have set up anew starts without anything old.
const ANSWER_LOST: Duration = Duration::from_secs(30);

/// What a gNB has to do for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Task {
    SetUp,
    /// Change it. It stays there, whatever the outcome.
    Modify,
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct RadioSession {
    /// Whether the gNB has the session, going by its answers.
    is_there: bool,
    /// Whether the gNB said that it let the session go. If it then refuses to set it up, that message
    /// was about an earlier session with the same number, and it still has this one.
    was_let_go: bool,
    /// In the order in which they were sent.
    pending: VecDeque<Pending>,
    /// What sets the session up again once the gNB has confirmed that it let go of it.
    next: Option<Box<Delivery>>,
}

impl RadioSession {
    /// Whether the gNB has the session, or will have it once it has done its tasks.
    fn is_set_up(&self) -> bool {
        let mut tasks = self.pending.iter().rev().map(|told| told.task);
        let last = tasks.find(|task| *task != Task::Modify);
        self.next.is_some() || last.map_or(self.is_there, |task| task == Task::SetUp)
    }

    /// Whether the gNB may have the session, or was told something about it.
    fn is_known(&self) -> bool {
        self.is_there || !self.pending.is_empty() || self.next.is_some()
    }
}

/// The sessions of a phone at its gNB.
///
/// The gNB names a session only by its number, which the phone may use again while an
/// answer is under way. The order of the answers says which session each is about.
///
/// If the gNB has to set the same session up again, that is not enough, because some answers may be
/// lost and others only slow. So the AMF waits until the gNB has confirmed a release first. All
/// answers to earlier setups have come by then, or never will.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RadioSessions(SmallMap<PduSessionId, RadioSession>);

impl RadioSessions {
    /// A gNB has these sessions, although it was not told to set them up one by one.
    pub(crate) fn with(sessions: &[PduSessionId]) -> Self {
        let mut radio = SmallMap::default();
        for session in sessions {
            let there = RadioSession {
                is_there: true,
                ..RadioSession::default()
            };
            radio.insert(*session, there);
        }
        Self(radio)
    }

    /// Records that the gNB was told to do something.
    pub(crate) fn told(&mut self, session: PduSessionId, task: Task, client: Client, now: Time) {
        let mut radio = self.0.remove(&session).unwrap_or_default();
        radio
            .pending
            .retain(|told| now.since(told.since) < ANSWER_LOST);
        radio.pending.push_back(Pending {
            task,
            client,
            since: now,
        });
        if task == Task::Release {
            radio.next = None;
        }
        self.0.insert(session, radio);
    }

    /// The gNB was told to release the session, and gets it again after that. Nobody wants to know
    /// any more how earlier setups went.
    pub(crate) fn set_up_next(&mut self, session: PduSessionId, next: Delivery) {
        if let Some(radio) = self.0.get_mut(&session) {
            for told in &mut radio.pending {
                if told.task == Task::SetUp {
                    told.client = Client::Amf;
                }
            }
            radio.next = Some(Box::new(next));
        }
    }

    /// What was to come after the release, if there is something.
    pub(crate) fn take_next(&mut self, session: PduSessionId) -> Option<Delivery> {
        let next = self.0.get_mut(&session)?.next.take()?;
        Some(*next)
    }

    /// Whether the gNB was told to do something about a session, and can still be at it.
    pub(crate) fn is_under_way(&self, session: PduSessionId, now: Time) -> bool {
        let last = self.0.get(&session).and_then(|radio| radio.pending.back());
        last.is_some_and(|told| now.since(told.since) < ANSWER_TIMEOUT)
    }

    /// Forgets the sessions, because the connection ends. Returns them, also those that the
    /// gNB has not answered for, and those that wait to be set up again.
    pub(crate) fn take(&mut self) -> Vec<PduSessionId> {
        let all = core::mem::take(&mut self.0);
        let known = all
            .iter()
            .filter(|(_, radio)| radio.is_known() || !radio.was_let_go);
        known.map(|(session, _)| *session).collect()
    }

    /// The gNB lets go of a session by itself.
    pub(crate) fn lost(&mut self, session: PduSessionId) {
        self.0.remove(&session);
    }

    /// Whether it is news if the gNB lets a session go without being told to. If it was told to
    /// release the session as well, that goes on as if nothing had happened.
    pub(crate) fn can_let_go(&self, session: PduSessionId) -> bool {
        let radio = self.0.get(&session);
        radio.is_some_and(|radio| {
            let is_release = |told: &Pending| told.task == Task::Release;
            radio.is_set_up() && !radio.pending.iter().any(is_release)
        })
    }

    /// The gNB let a session go without being told to. Returns whether that is news.
    pub(crate) fn let_go(&mut self, session: PduSessionId) -> bool {
        let is_news = self.can_let_go(session);
        if is_news && let Some(radio) = self.0.get_mut(&session) {
            radio.is_there = false;
            radio.was_let_go = true;
            radio.pending.clear();
        }
        is_news
    }

    /// The sessions that the gNB has, or will have.
    pub(crate) fn set_up(&self) -> Vec<PduSessionId> {
        let there = self.0.iter().filter(|(_, radio)| radio.is_set_up());
        there.map(|(session, _)| *session).collect()
    }

    pub(crate) fn is_set_up(&self, session: PduSessionId) -> bool {
        self.0.get(&session).is_some_and(RadioSession::is_set_up)
    }

    /// Records an answer of the gNB. Returns who wants to know it, or `None` if the gNB was
    /// not told to do this.
    pub(crate) fn answered(
        &mut self,
        session: PduSessionId,
        task: Task,
        succeeded: bool,
    ) -> Option<Client> {
        let radio = self.0.get_mut(&session)?;
        let position = radio.pending.iter().position(|told| told.task == task)?;
        // The gNB never answered what came before.
        let told = radio.pending.drain(..=position).next_back()?;
        match task {
            // A gNB that refuses a session can have it already (TS 38.413 §8.2.1.4).
            Task::SetUp => {
                radio.is_there |= succeeded || radio.was_let_go;
                radio.was_let_go = false;
            }
            Task::Modify => {}
            Task::Release => radio.is_there = false,
        }
        if !radio.is_known() {
            self.0.remove(&session);
        }
        Some(told.client)
    }
}
