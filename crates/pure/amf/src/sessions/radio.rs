//! What the gNB of a phone was told about its sessions.

use alloc::{boxed::Box, collections::VecDeque, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{ngap::Transfer, sbi::RequestId};
use rusty_core_node::{NodeId, Time};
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Pending {
    task: Task,
    client: Client,
    /// The message of the SMF that asked for it. `None` if the AMF had asked the SMF.
    asked_by: Option<RequestId>,
    since: Time,
    /// With what the gNB sets the session up, if that is the task. The same again is no news.
    set_up: Option<Box<Transfer>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct RadioSession {
    /// Whether the gNB has the session, going by its answers.
    is_there: bool,
    /// Whether the gNB has it since the phone moved there, and it was not set up anew after that.
    #[serde(default)]
    came_along: bool,
    /// In the order in which they were sent.
    pending: VecDeque<Pending>,
    /// What sets the session up again once the gNB has confirmed that it let go of it.
    next: Option<Box<Delivery>>,
    /// The latest message that an SMF sent the phone about it, over this connection.
    for_phone: Option<(NodeId, RequestId)>,
}

impl RadioSession {
    /// Whether the gNB has the session, or will have it once it has done its tasks.
    fn is_set_up(&self) -> bool {
        let mut tasks = self.pending.iter().rev().map(|told| told.task);
        let last = tasks.find(|task| *task != Task::Modify);
        self.next.is_some() || last.map_or(self.is_there, |task| task == Task::SetUp)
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
pub(crate) struct RadioSessions {
    sessions: SmallMap<PduSessionId, RadioSession>,
    /// What the gNB said that it let go, until it answers about a session with the same number. If
    /// it refuses to set that up, its notice was about an earlier one, and it still has the session.
    let_go: Vec<PduSessionId>,
}

impl RadioSessions {
    /// A gNB has these sessions, although it was not told to set them up one by one.
    pub(crate) fn with(sessions: &[PduSessionId]) -> Self {
        let mut radio = SmallMap::default();
        for session in sessions {
            let there = RadioSession {
                is_there: true,
                came_along: true,
                ..RadioSession::default()
            };
            radio.insert(*session, there);
        }
        Self {
            sessions: radio,
            let_go: Vec::new(),
        }
    }

    /// The gNB has this session, although it was not told to set it up.
    pub(crate) fn is_at_gnb(&mut self, session: PduSessionId) {
        let mut radio = self.sessions.remove(&session).unwrap_or_default();
        radio.is_there = true;
        self.sessions.insert(session, radio);
    }

    /// Records what an SMF sent the phone about a session that the gNB has.
    pub(crate) fn told_phone(&mut self, session: PduSessionId, by: (NodeId, RequestId)) {
        if let Some(radio) = self.sessions.get_mut(&session) {
            radio.for_phone = Some(by);
        }
    }

    /// The latest message that this SMF sent the phone about a session.
    pub(crate) fn last_for_phone(&self, session: PduSessionId, smf: NodeId) -> Option<RequestId> {
        let (from, id) = self.sessions.get(&session)?.for_phone?;
        (from == smf).then_some(id)
    }

    /// Records that the gNB was told to do something.
    pub(crate) fn told(
        &mut self,
        session: PduSessionId,
        task: Task,
        (client, asked_by): (Client, Option<RequestId>),
        now: Time,
    ) {
        let mut radio = self.sessions.remove(&session).unwrap_or_default();
        radio
            .pending
            .retain(|told| now.since(told.since) < ANSWER_LOST);
        radio.pending.push_back(Pending {
            task,
            client,
            asked_by,
            since: now,
            set_up: None,
        });
        match task {
            Task::SetUp => radio.came_along = false,
            Task::Modify => {}
            Task::Release => radio.next = None,
        }
        self.sessions.insert(session, radio);
    }

    /// Records with what the gNB was just told to set the session up, unless it has to let go of it
    /// first.
    pub(crate) fn told_set_up(&mut self, session: PduSessionId, transfer: Transfer) {
        let radio = self.sessions.get_mut(&session);
        if let Some(told) = radio.and_then(|radio| radio.pending.back_mut())
            && told.task == Task::SetUp
        {
            told.set_up = Some(Box::new(transfer));
        }
    }

    /// Whether the gNB is at setting the session up with just this, for this SMF.
    pub(crate) fn is_setting_up(
        &self,
        session: PduSessionId,
        (owner, transfer): (Owner, &Transfer),
        now: Time,
    ) -> bool {
        let radio = self.sessions.get(&session);
        let last = radio.and_then(|radio| radio.pending.back());
        last.is_some_and(|told| {
            told.set_up.as_deref() == Some(transfer)
                && told.client == Client::Smf(owner)
                && now.since(told.since) < ANSWER_TIMEOUT
        })
    }

    /// The gNB was told to release the session, and gets it again after that. Nobody wants to know
    /// any more how earlier setups went.
    pub(crate) fn set_up_next(&mut self, session: PduSessionId, next: Delivery) {
        if let Some(radio) = self.sessions.get_mut(&session) {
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
        let next = self.sessions.get_mut(&session)?.next.take()?;
        Some(*next)
    }

    /// Whether the gNB was told to do something about a session, and can still be at it.
    pub(crate) fn is_under_way(&self, session: PduSessionId, now: Time) -> bool {
        let last = self
            .sessions
            .get(&session)
            .and_then(|radio| radio.pending.back());
        last.is_some_and(|told| now.since(told.since) < ANSWER_TIMEOUT)
    }

    /// Forgets the sessions, because the connection ends. Returns them, also those that the
    /// gNB has not answered for.
    pub(crate) fn take(&mut self) -> Vec<PduSessionId> {
        let all = core::mem::take(self).sessions;
        all.keys().copied().collect()
    }

    /// The gNB lets go of a session by itself.
    pub(crate) fn lost(&mut self, session: PduSessionId) {
        self.sessions.remove(&session);
    }

    /// Whether it is news if the gNB lets a session go without being told to. If it was told to
    /// release the session as well, that goes on as if nothing had happened.
    pub(crate) fn can_let_go(&self, session: PduSessionId) -> bool {
        let radio = self.sessions.get(&session);
        radio.is_some_and(|radio| {
            let is_release = |told: &Pending| told.task == Task::Release;
            radio.is_set_up() && !radio.pending.iter().any(is_release)
        })
    }

    /// The gNB let a session go without being told to. Returns whether that is news.
    pub(crate) fn let_go(&mut self, session: PduSessionId) -> bool {
        let is_news = self.can_let_go(session);
        if is_news {
            self.sessions.remove(&session);
            if !self.let_go.contains(&session) {
                self.let_go.push(session);
            }
        }
        is_news
    }

    /// The sessions that the gNB has, or will have.
    pub(crate) fn set_up(&self) -> Vec<PduSessionId> {
        let there = self.sessions.iter().filter(|(_, radio)| radio.is_set_up());
        there.map(|(session, _)| *session).collect()
    }

    pub(crate) fn is_set_up(&self, session: PduSessionId) -> bool {
        self.sessions
            .get(&session)
            .is_some_and(RadioSession::is_set_up)
    }

    /// Whether the gNB still has the session with which the phone moved there. Another one can have
    /// the same number.
    pub(crate) fn still_has(&self, session: PduSessionId) -> bool {
        let radio = self.sessions.get(&session);
        radio.is_some_and(|radio| radio.came_along && radio.is_set_up())
    }

    /// Records an answer of the gNB. Returns who wants to know it, and which message of the SMF it
    /// answers, or `None` if the gNB was not told to do this. `is_there` counts for a setup: the gNB
    /// did it, or refused because it has the session already.
    pub(crate) fn answered(
        &mut self,
        session: PduSessionId,
        task: Task,
        is_there: bool,
    ) -> Option<(Client, Option<RequestId>)> {
        let radio = self.sessions.get_mut(&session)?;
        let position = radio.pending.iter().position(|told| told.task == task)?;
        // The gNB never answered what came before.
        let told = radio.pending.drain(..=position).next_back()?;
        let was_let_go = self.let_go.contains(&session);
        self.let_go.retain(|other| *other != session);
        match task {
            // A gNB that refuses a session can have it already (TS 38.413 §8.2.1.4). Then the AMF
            // has it released before the next try.
            Task::SetUp => radio.is_there |= is_there || was_let_go,
            Task::Modify => {}
            Task::Release => radio.is_there = false,
        }
        if radio.pending.is_empty() && !radio.is_there && radio.next.is_none() {
            self.sessions.remove(&session);
        }
        Some((told.client, told.asked_by))
    }
}
