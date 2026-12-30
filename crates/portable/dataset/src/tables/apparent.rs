//! What of a run can be told without telling what its scenario does.

use rusty_core_node::{EventId, EventKind, FaultEffect, Input, Observed, RunEvent};
use rusty_core_setup::{Event, Message, TIMELINE, Timer};
use rusty_core_ue as ue;

use super::open::Open;

/// Follows a run, and tells its events apart: those that somebody can see who only watches the network,
/// and those in which the scenario acts, such as an injected fault. It has to see all of them, from
/// the start and in order.
#[derive(Clone, Default)]
pub struct Apparent {
    /// The input that a node handles now, and what to show as the cause of what the node does next.
    current: Option<(u64, Option<u64>)>,
    /// The same for hidden events that can still cause others. Those that can be shown are left out.
    pub(super) hidden: Open<Option<u64>>,
}

/// How an event looks to somebody who does not know the scenario.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    /// It shows what the scenario does.
    Hidden,
    /// Anybody can see it.
    Visible {
        /// The last event before it that can be seen and led to it.
        cause: Option<u64>,
    },
}

impl Apparent {
    /// How the next event looks.
    pub fn next(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> Appearance {
        let id = event.id.as_u64();
        let cause = event.cause.map(EventId::as_u64);
        let mut seen = match self.current {
            Some((input, seen)) if Some(input) == cause => seen,
            _ => cause.and_then(|cause| self.hidden.get(cause).unwrap_or(Some(cause))),
        };
        let mut is_hidden = event.node == TIMELINE;
        match &event.kind {
            EventKind::Input(input) => {
                // A node starts because the run does, or because the scenario says so.
                if matches!(input, Input::Start) {
                    seen = None;
                }
                is_hidden |= is_from_scenario(input);
                self.hidden.arrived(cause);
                self.current = Some((id, if is_hidden { None } else { Some(id) }));
            }
            EventKind::Lost(input) => {
                is_hidden |= is_from_scenario(input);
                self.hidden.ended(cause);
            }
            EventKind::Sent { to, .. } => {
                is_hidden |= *to == TIMELINE;
                self.hidden.sent(id, is_hidden.then_some(None));
            }
            EventKind::TimerSet { timer, .. } => {
                is_hidden |= is_misbehavior(timer);
                self.hidden
                    .timer_set(id, is_hidden.then_some(None), event.node);
            }
            EventKind::TimerCancelled { set } => {
                let set = set.as_u64();
                is_hidden |= self.hidden.get(set).is_some();
                self.hidden.forget(Some(set));
            }
            EventKind::Reported(report) => match report {
                Event::Step(_)
                | Event::Phone(ue::Event::Misbehaves(_) | ue::Event::NothingToReplay) => {
                    is_hidden = true;
                }
                // Whatever changed the value last can be long ago, and nobody remembers how it looked.
                Event::Measured(_) => seen = None,
                // Anybody can see what a limit does, so it can be shown as a cause.
                Event::Limit(limited) => self.hidden.limited((id, None), cause, limited),
                _ => {}
            },
            EventKind::Fault { effect, .. } => {
                is_hidden = true;
                let shown = match effect {
                    // They strike a node, because of a step.
                    FaultEffect::Restarted | FaultEffect::Disconnected { .. } => None,
                    _ => seen,
                };
                self.hidden
                    .struck((id, Some(shown)), cause, event.node, effect);
            }
        }
        if is_hidden {
            Appearance::Hidden
        } else {
            Appearance::Visible { cause: seen }
        }
    }
}

fn is_from_scenario(input: &Input<Observed<'_, Message>, &Timer>) -> bool {
    match input {
        Input::Start => false,
        Input::Message { from, .. } => *from == TIMELINE,
        Input::Timer(timer) => is_misbehavior(timer),
    }
}

const fn is_misbehavior(timer: &Timer) -> bool {
    matches!(timer, Timer::Phone(ue::Timer::Misbehave))
}
