//! What can still cause something.

use rusty_core_node::{FaultEffect, NodeId};
use rusty_core_setup::{LimitEvent, Message};
use rusty_core_types::collections::BTreeMap;

/// Something to know about each event that can still cause others: messages under way, timers that
/// are set, and faults that struck one of them. It forgets an event once nothing can follow from it.
#[derive(Clone)]
pub(super) struct Open<T> {
    known: BTreeMap<u64, Known<T>>,
    /// The failures and starts of nodes. As long as a node is off, what is lost on the way to it goes back
    /// to its failure, so they are never forgotten.
    failures: BTreeMap<u64, T>,
    /// Events that cause no more once the next input is handled. A copy of a message can still
    /// name them until then, although a later fault struck the original.
    ending: Vec<u64>,
}

#[derive(Clone)]
struct Known<T> {
    value: T,
    /// How many parts of the message are under way, besides the one that ends it.
    parts: u32,
    /// For a timer and the start of a node, whose it is. It is gone if that node restarts.
    only_for: Option<NodeId>,
}

impl<T> Default for Open<T> {
    fn default() -> Self {
        Self {
            known: BTreeMap::new(),
            failures: BTreeMap::new(),
            ending: Vec::new(),
        }
    }
}

impl<T: Copy> Open<T> {
    pub(super) fn get(&self, id: u64) -> Option<T> {
        let known = self.known.get(&id).map(|known| known.value);
        known.or_else(|| self.failures.get(&id).copied())
    }

    /// A message was sent. Events about which there is nothing to know are left out.
    pub(super) fn sent(&mut self, id: u64, value: Option<T>) {
        self.remember(id, value, None);
    }

    pub(super) fn timer_set(&mut self, id: u64, value: Option<T>, node: NodeId) {
        self.remember(id, value, Some(node));
    }

    /// A node got an input. Each message arrives once, or in parts, and each timer expires once.
    pub(super) fn arrived(&mut self, cause: Option<u64>) {
        self.ended(cause);
        for id in std::mem::take(&mut self.ending) {
            self.ended(Some(id));
        }
    }

    /// A message is at its end, or a part of it. Nothing else has parts.
    pub(super) fn ended(&mut self, id: Option<u64>) {
        match id.and_then(|id| self.known.get_mut(&id)) {
            Some(known) if known.parts > 0 => known.parts -= 1,
            _ => self.forget(id),
        }
    }

    /// A limit did something to the message that `cause` sent. `value` is what to know about that.
    pub(super) fn limited(
        &mut self,
        (id, value): (u64, Option<T>),
        cause: Option<u64>,
        event: &LimitEvent,
    ) {
        match event {
            LimitEvent::Dropped { rest, .. } => {
                self.ending.extend(cause);
                self.remember(id, value.filter(|_| rest.is_some()), None);
            }
            LimitEvent::Returned { .. } | LimitEvent::SentAgain { .. } => {
                self.ending.extend(cause);
                self.remember(id, value, None);
            }
            LimitEvent::Waited { more, .. } => {
                let known = cause.and_then(|cause| self.known.get_mut(&cause));
                if let Some(known) = known.filter(|_| *more) {
                    known.parts += 1;
                }
            }
            LimitEvent::Full { .. } | LimitEvent::Free { .. } => {}
        }
    }

    /// The event causes nothing more.
    pub(super) fn forget(&mut self, id: Option<u64>) {
        if let Some(id) = id {
            self.known.remove(&id);
        }
    }

    /// `value` is what to know about the fault.
    pub(super) fn struck(
        &mut self,
        (id, value): (u64, Option<T>),
        cause: Option<u64>,
        node: NodeId,
        effect: &FaultEffect<'_, Message>,
    ) {
        match effect {
            FaultEffect::Dropped => self.ending.extend(cause),
            FaultEffect::Delayed { .. } | FaultEffect::Changed(_) => {
                self.remember(id, value, None);
                self.ending.extend(cause);
            }
            // The original still arrives with the same cause.
            FaultEffect::Duplicated { .. } => self.remember(id, value, None),
            FaultEffect::LostUnderWay { request, .. } => {
                self.ended(Some(request.as_u64()));
            }
            FaultEffect::Disconnected { .. } => {
                self.remember(id, value, None);
                self.ending.push(id);
            }
            FaultEffect::Restarted => {
                // Its timers are gone without a word, and a start that is still to come.
                self.known.retain(|_, known| known.only_for != Some(node));
                self.remember(id, value, Some(node));
            }
            // It sends nothing, and what phones do about it comes from what they measure.
            FaultEffect::Weakened { .. } => {}
            FaultEffect::Failed | FaultEffect::SwitchedOff | FaultEffect::Started => {
                self.known.retain(|_, known| known.only_for != Some(node));
                self.failures.extend(value.map(|value| (id, value)));
            }
        }
    }

    fn remember(&mut self, id: u64, value: Option<T>, only_for: Option<NodeId>) {
        if let Some(value) = value {
            let known = Known {
                value,
                parts: 0,
                only_for,
            };
            self.known.insert(id, known);
        }
    }

    #[cfg(test)]
    pub(super) fn ids(&self) -> impl ExactSizeIterator<Item = &u64> {
        self.known.keys()
    }
}
