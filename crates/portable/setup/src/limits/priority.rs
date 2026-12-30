//! What goes first in a cell ([ADR 22](https://github.com/aruizrab/rusty-core/blob/main/docs/adr/0022-limits-and-congestion.md#cells)).

use std::collections::BTreeMap;

use rusty_core_codec::{
    rate::{Passed, RateLimit, WINDOW},
    session::{FiveQi, FlowRates, PriorityLevel},
    traffic::{Amount, Example},
};
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{NodeId, Time};
use rusty_core_sim::Nodes;
use rusty_core_types::{PduSessionId, Qfi};
use serde::{Deserialize, Serialize};

use crate::{AnyNode, Message};

/// Signaling goes before everything else, and is never dropped.
pub(super) const SIGNALING: u8 = 0;
/// Flows with a guaranteed rate, as long as they keep to it and the gNB can too.
const GUARANTEED: u8 = 1;
/// Everything in the ordinary flow of a data session, if nobody says something else.
pub(super) const USUAL: u8 = level_of(FiveQi::new(9).expect("a valid number").priority_level());

/// All else goes by its priority level (TS 23.501 §5.7.3.3).
const fn level_of(priority: PriorityLevel) -> u8 {
    GUARANTEED + priority.get()
}

/// A flow of a phone.
type Flow = (NodeId, PduSessionId, Qfi);

/// When it is the turn of a user packet.
#[derive(Clone, Copy, Debug)]
pub(super) struct Priority {
    level: u8,
    /// Until this rate, it goes before all that have none.
    guaranteed: Option<(Flow, RateLimit)>,
}

impl Priority {
    /// That of a message between a gNB and a phone, which the gNB knows. `None` for signaling.
    pub(super) fn of(
        message: &Message,
        (gnb, phone): (NodeId, NodeId),
        nodes: &dyn Nodes<AnyNode>,
    ) -> Option<Self> {
        let (session, flow, guaranteed): (_, _, fn(FlowRates) -> _) = match message {
            Message::Uplink(Uplink::Data { session, flow, .. }) => {
                (*session, *flow, |rates| rates.guaranteed_uplink)
            }
            Message::Downlink(Downlink::Data { session, flow, .. }) => {
                (*session, *flow, |rates| rates.guaranteed_downlink)
            }
            _ => return None,
        };
        let known = match nodes.node(gnb) {
            Some(AnyNode::Gnb(gnb)) => {
                let is_kept = gnb.keeps_rate(phone, session, flow);
                gnb.flow(phone, session, flow).map(|it| (it, is_kept))
            }
            _ => None,
        };
        let Some((known, is_kept)) = known else {
            // The session has just ended, or the phone sends what nobody allowed.
            return Some(Self {
                level: USUAL,
                guaranteed: None,
            });
        };
        let priority = known.priority.unwrap_or(known.five_qi.priority_level());
        let guaranteed = known.rates.filter(|_| is_kept).map(|rates| RateLimit {
            rate: guaranteed(rates).get(),
            window: WINDOW,
        });
        Some(Self {
            level: level_of(priority),
            guaranteed: guaranteed.map(|limit| ((phone, session, flow), limit)),
        })
    }
}

/// How much of their guaranteed rates flows have used in one direction of a cell.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Guarantees(#[serde(with = "rusty_core_sim::pairs")] BTreeMap<Flow, Passed>);

impl Guarantees {
    /// The level for something that comes now. A message goes as a whole, so one for many packets can use more than is
    /// left of the rate, and what comes next waits for longer then.
    pub(super) fn level(&self, now: Time, priority: Priority, traffic: Example) -> u8 {
        let Some((flow, limit)) = priority.guaranteed else {
            return priority.level;
        };
        let used = self.0.get(&flow).copied().unwrap_or_default();
        if used.allows(limit, now, traffic).packets > 0 {
            GUARANTEED
        } else {
            priority.level
        }
    }

    /// So much of it got in.
    pub(super) fn use_up(
        &mut self,
        now: Time,
        (priority, level): (Priority, u8),
        traffic: Example,
        amount: Amount,
    ) {
        if let (Some((flow, limit)), GUARANTEED) = (priority.guaranteed, level) {
            let used = self.0.entry(flow).or_default();
            used.add(limit, now, traffic, amount);
        }
    }

    /// The phone has left the cell.
    pub(super) fn forget(&mut self, phone: NodeId) {
        self.0.retain(|(other, ..), _| *other != phone);
    }
}
