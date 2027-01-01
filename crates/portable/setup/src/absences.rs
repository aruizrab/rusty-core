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
    /// How many of their pings had no answer because of it.
    pings: BTreeMap<NodeId, u64>,
}

impl Absences {
    pub(crate) fn begin(&mut self, phone: NodeId) {
        self.until.insert(phone, None);
    }

    /// Also if it only lost its connection, and may hear another gNB at once.
    pub(crate) fn end(&mut self, phone: NodeId, now: Time) {
        self.until.insert(phone, Some(now));
    }

    pub(crate) fn had_one(&self, phone: NodeId) -> bool {
        self.until.contains_key(&phone)
    }

    /// When the last one ended. `None` if it goes on, or if there was none.
    pub(crate) fn last_end(&self, phone: NodeId) -> Option<Time> {
        self.until.get(&phone).copied().flatten()
    }

    /// A ping of the phone had no answer, or could not be sent.
    pub(crate) fn ping_failed(&mut self, phone: NodeId, now: Time) {
        if self.touches_ping(phone, now) {
            *self.pings.entry(phone).or_default() += 1;
        }
    }

    /// How many pings may lack an answer, if `waiting` could still get one.
    pub(crate) fn excused_pings(&self, phone: NodeId, waiting: usize, now: Time) -> u64 {
        let excused = self.pings.get(&phone).copied().unwrap_or(0);
        let under_way = if self.touches_ping(phone, now) {
            waiting
        } else {
            0
        };
        excused + under_way as u64
    }

    /// Whether the phone heard no gNB at some time while a ping was under way that is given up now.
    fn touches_ping(&self, phone: NodeId, now: Time) -> bool {
        self.until
            .get(&phone)
            .is_some_and(|until| until.is_none_or(|until| until.after(PING_TIMEOUT) >= now))
    }
}
