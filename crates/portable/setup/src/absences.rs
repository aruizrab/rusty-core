//! When phones heard no gNB, and what they missed because of that.

use rusty_core_node::{NodeId, Time};
use rusty_core_types::collections::BTreeMap;
use rusty_core_ue::PING_TIMEOUT;
use serde::{Deserialize, Serialize};

/// The phones that heard no gNB at some time.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Absences {
    /// Until when that was, the last time. `None` if it goes on.
    until: BTreeMap<NodeId, Option<Time>>,
    /// When those last registered without being told to shortly before.
    caught_up: BTreeMap<NodeId, Time>,
    /// Those that may still lack what they were told to do meanwhile, with the moment in which they were told to register
    /// while they heard a gNB. Then that is over, as soon as they have dropped everything.
    behind: BTreeMap<NodeId, Option<Time>>,
    /// How many of their pings had no answer because of it.
    pings: BTreeMap<NodeId, u64>,
}

impl Absences {
    pub(crate) fn begin(&mut self, phone: NodeId) {
        self.until.insert(phone, None);
        self.behind.insert(phone, None);
    }

    /// Also if it only lost its connection, and may hear another gNB at once.
    pub(crate) fn end(&mut self, phone: NodeId, now: Time) {
        self.until.insert(phone, Some(now));
        self.behind.insert(phone, None);
    }

    /// A gNB of the phone goes off or is on again. That can be over before the phone notices, and still cost it an answer.
    pub(crate) fn blinks(&mut self, phone: NodeId, now: Time) {
        // It may hear none since longer.
        if self.until.get(&phone) != Some(&None) {
            self.end(phone, now);
        }
    }

    /// The phone is told to register, and hears a gNB.
    pub(crate) fn starts_anew(&mut self, phone: NodeId, now: Time) {
        if let Some(behind) = self.behind.get_mut(&phone) {
            *behind = Some(now);
        }
    }

    /// Whether one can be why the phone could not do what it was told.
    pub(crate) fn is_behind(&self, phone: NodeId, now: Time) -> bool {
        let behind = self.behind.get(&phone);
        behind.is_some_and(|anew| anew.is_none_or(|anew| anew == now))
    }

    pub(crate) fn had_one(&self, phone: NodeId) -> bool {
        self.until.contains_key(&phone)
    }

    /// The phone could register, perhaps long after the last one, because it waits after it tried in vain.
    pub(crate) fn registered(&mut self, phone: NodeId, now: Time) {
        if self.had_one(phone) {
            self.caught_up.insert(phone, now);
        }
    }

    /// When the phone last began to do what it could not do during the last one. `None` if that goes on, or if there
    /// was none.
    pub(crate) fn catches_up_since(&self, phone: NodeId) -> Option<Time> {
        let end = self.until.get(&phone).copied().flatten()?;
        let registered = self.caught_up.get(&phone).copied();
        Some(registered.map_or(end, |registered| registered.max(end)))
    }

    /// A ping of the phone had no answer, or could not be sent.
    pub(crate) fn ping_failed(&mut self, phone: NodeId, is_sent: bool, now: Time) {
        // Its data session can open long after the last one. Whether it is open at the end is checked.
        let is_too_early = !is_sent && self.is_behind(phone, now);
        if is_too_early || self.was_away_lately(phone, now) {
            *self.pings.entry(phone).or_default() += 1;
        }
    }

    /// How many pings may lack an answer, if `waiting` could still get one.
    pub(crate) fn excused_pings(&self, phone: NodeId, waiting: usize, now: Time) -> u64 {
        let excused = self.pings.get(&phone).copied().unwrap_or(0);
        let under_way = if self.was_away_lately(phone, now) {
            waiting
        } else {
            0
        };
        excused + under_way as u64
    }

    /// Whether the phone heard no gNB at some time while a ping was under way that is given up now, or up to ten seconds
    /// before it was sent. So long, its gNB and the core may still do what they could not do meanwhile, and the phone may
    /// wait before it registers anew (T3511, TS 24.501 §10.2).
    pub(crate) fn was_away_lately(&self, phone: NodeId, now: Time) -> bool {
        self.until
            .get(&phone)
            .is_some_and(|until| until.is_none_or(|until| until.after(2 * PING_TIMEOUT) >= now))
    }
}
