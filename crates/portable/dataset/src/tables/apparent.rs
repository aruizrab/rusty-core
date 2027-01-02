//! What of a run can be told without telling what its scenario does.

use rusty_core_gnb as gnb;
use rusty_core_node::{EventId, EventKind, FaultEffect, Input, NodeId, Observed, RunEvent, Time};
use rusty_core_setup::{Event, Limit, LimitEvent, Message, TIMELINE, Timer};
use rusty_core_types::collections::BTreeSet;
use rusty_core_ue as ue;
use serde_json::{Map, Value};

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
    /// The phones that vanished and are still away. Nobody can see what goes on in them.
    away: BTreeSet<NodeId>,
    /// When a phone vanished, up to the next input. Until then, the cell only takes back what still waited, and
    /// the gNB of the phone does at that moment what no real one could.
    vanishes: Option<Time>,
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
        // Nothing that can be seen leads to what the scenario does.
        if event.node == TIMELINE {
            seen = None;
        }
        let mut is_hidden = event.node == TIMELINE || self.away.contains(&event.node);
        if let EventKind::Input(input) | EventKind::Lost(input) = &event.kind {
            let vanishes = matches!(input, Input::Message { message, .. } if is_silence(*message));
            self.vanishes = vanishes.then_some(event.time);
        }
        match &event.kind {
            EventKind::Input(input) => {
                // A node starts because the run does, or because the scenario says so.
                if matches!(input, Input::Start) {
                    seen = None;
                }
                is_hidden |= is_from_scenario(input);
                self.hidden.arrived(cause);
                self.current = Some((id, if is_hidden { seen } else { Some(id) }));
            }
            EventKind::Lost(input) => {
                is_hidden |= is_from_scenario(input);
                self.hidden.ended(cause);
            }
            EventKind::Sent { to, message } => {
                let is_silence = is_silence(*message);
                if is_silence {
                    self.vanishes = Some(event.time);
                }
                is_hidden |= *to == TIMELINE || is_silence || is_signal(*message);
                self.hidden.sent(id, is_hidden.then_some(seen));
            }
            EventKind::TimerSet { timer, .. } => {
                is_hidden |= is_of_scenario(timer);
                self.hidden
                    .timer_set(id, is_hidden.then_some(seen), event.node);
            }
            EventKind::TimerCancelled { set } => {
                let set = set.as_u64();
                is_hidden |= self.vanishes == Some(event.time) || self.hidden.get(set).is_some();
                self.hidden.forget(Some(set));
            }
            EventKind::Reported(report) => match report {
                Event::Step(_)
                | Event::Phone(ue::Event::Misbehaves(_) | ue::Event::NothingToReplay) => {
                    is_hidden = true;
                }
                Event::Phone(ue::Event::Vanished) => {
                    is_hidden = true;
                    self.away.insert(event.node);
                }
                // This is the last that is hidden.
                Event::Phone(ue::Event::CameBack) => _ = self.away.remove(&event.node),
                // Whatever changed the value last can be long ago, and nobody remembers how it looked.
                // A gNB is full because of all its phones, so its row has no cause at all.
                Event::Measured(_) | Event::Gnb(gnb::Event::Full | gnb::Event::Free) => seen = None,
                // Anybody can see what a limit does, but not that a phone vanished whose messages waited there.
                Event::Limit(limited) => {
                    // A fault can delay it, so that this does not come right after the phone vanished.
                    if let LimitEvent::Returned { limit, peer, .. } = limited
                        && *limit == Limit::Uplink
                        && self.away.contains(peer)
                    {
                        self.vanishes = Some(event.time);
                    }
                    is_hidden |= self.vanishes == Some(event.time);
                    let shown = is_hidden.then_some(seen);
                    self.hidden.limited((id, shown), cause, limited);
                }
                _ => {}
            },
            EventKind::Fault { effect, .. } => {
                is_hidden = true;
                let shown = match effect {
                    // They strike a node, because of a step.
                    FaultEffect::Restarted
                    | FaultEffect::Failed
                    | FaultEffect::SwitchedOff
                    | FaultEffect::Started
                    | FaultEffect::Weakened { .. }
                    | FaultEffect::Disconnected { .. } => None,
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

/// What somebody who does not know the scenario sees of the `data` in the row of an event. The names of the steps
/// that hold for a limit are left out.
#[must_use]
pub fn apparent_data(kind: &str, data: &str) -> Option<String> {
    let can_have_steps = ["limit", "received", "lost"].contains(&kind);
    if !can_have_steps || !data.contains("\"steps\"") {
        return Some(data.to_owned());
    }
    // It is an object that this program wrote. If not, better nothing than the truth.
    let mut fields: Map<String, Value> = serde_json::from_str(data).ok()?;
    fields.remove("steps");
    (!fields.is_empty()).then(|| Value::Object(fields).to_string())
}

fn is_from_scenario(input: &Input<Observed<'_, Message>, &Timer>) -> bool {
    match input {
        Input::Start => false,
        Input::Message { from, message } => {
            *from == TIMELINE || is_silence(*message) || is_signal(*message)
        }
        Input::Timer(timer) => is_of_scenario(timer),
    }
}

/// Whether it stands for the end of a phone's signal, which only a phone that vanishes has. No real gNB gets such a
/// message, but has to notice by itself that it hears nothing.
fn is_silence(message: Observed<'_, Message>) -> bool {
    matches!(message.with_keys(), Message::Uplink(gnb::Uplink::Silence))
}

/// Whether it tells a phone that its gNB is off or on again. A real phone gets no such message, but notices by itself.
fn is_signal(message: Observed<'_, Message>) -> bool {
    matches!(
        message.with_keys(),
        Message::Downlink(gnb::Downlink::Silence | gnb::Downlink::Signal)
    )
}

/// Whether the timer runs because a phone misbehaves, or since it vanished.
const fn is_of_scenario(timer: &Timer) -> bool {
    matches!(
        timer,
        Timer::Phone(ue::Timer::Misbehave) | Timer::Gnb(gnb::Timer::Silence(_))
    )
}
