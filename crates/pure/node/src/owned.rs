use core::time::Duration;

use crate::{EventId, EventKind, FaultEffect, HideKeys, Input, NodeId, Observed, RunEvent, Time};

/// A copy of a [`RunEvent`], for a reader that looks at it later, for example on another thread.
///
/// Its messages still have their keys, because a reader may need them. As in the event itself, it
/// gives them only as [`Observed`], and it can neither be shown nor stored.
pub struct OwnedEvent<M, T, E> {
    id: EventId,
    cause: Option<EventId>,
    time: Time,
    node: NodeId,
    kind: OwnedKind<M, T, E>,
    is_excused: bool,
}

/// The same as [`EventKind`].
enum OwnedKind<M, T, E> {
    Input(Input<M, T>),
    Lost(Input<M, T>),
    Sent { to: NodeId, message: M },
    TimerSet { at: Time, timer: T },
    TimerCancelled { set: EventId },
    Reported(E),
    Fault { fault: u32, effect: OwnedEffect<M> },
}

/// The same as [`FaultEffect`].
enum OwnedEffect<M> {
    Dropped,
    Delayed {
        by: Duration,
    },
    Changed(M),
    Duplicated {
        after: Duration,
    },
    Restarted,
    Failed,
    SwitchedOff,
    Started,
    Weakened {
        by: u16,
        over: Duration,
    },
    Disconnected {
        from: NodeId,
    },
    LostUnderWay {
        to: NodeId,
        message: M,
        request: EventId,
    },
}

impl<M: HideKeys, T, E> OwnedEvent<M, T, E> {
    /// The event, as an [`Observer`](crate::Observer) gets it.
    #[must_use]
    pub fn get(&self) -> RunEvent<'_, M, T, E> {
        let kind = match &self.kind {
            OwnedKind::Input(input) => EventKind::Input(input.observed()),
            OwnedKind::Lost(input) => EventKind::Lost(input.observed()),
            OwnedKind::Sent { to, message } => EventKind::Sent {
                to: *to,
                message: Observed::new(message),
            },
            OwnedKind::TimerSet { at, timer } => EventKind::TimerSet { at: *at, timer },
            OwnedKind::TimerCancelled { set } => EventKind::TimerCancelled { set: *set },
            OwnedKind::Reported(event) => EventKind::Reported(event),
            OwnedKind::Fault { fault, effect } => EventKind::Fault {
                fault: *fault,
                effect: effect.get(),
            },
        };
        RunEvent {
            id: self.id,
            cause: self.cause,
            time: self.time,
            node: self.node,
            kind,
            is_excused: self.is_excused,
        }
    }
}

impl<M: HideKeys> OwnedEffect<M> {
    const fn get(&self) -> FaultEffect<'_, M> {
        match self {
            Self::Dropped => FaultEffect::Dropped,
            Self::Delayed { by } => FaultEffect::Delayed { by: *by },
            Self::Changed(message) => FaultEffect::Changed(Observed::new(message)),
            Self::Duplicated { after } => FaultEffect::Duplicated { after: *after },
            Self::Restarted => FaultEffect::Restarted,
            Self::Failed => FaultEffect::Failed,
            Self::SwitchedOff => FaultEffect::SwitchedOff,
            Self::Started => FaultEffect::Started,
            Self::Weakened { by, over } => FaultEffect::Weakened {
                by: *by,
                over: *over,
            },
            Self::Disconnected { from } => FaultEffect::Disconnected { from: *from },
            Self::LostUnderWay {
                to,
                message,
                request,
            } => FaultEffect::LostUnderWay {
                to: *to,
                message: Observed::new(message),
                request: *request,
            },
        }
    }
}

impl<M: HideKeys, T: Copy, E: Clone> RunEvent<'_, M, T, E> {
    /// Copies the event with all that it borrows. `copy` copies a message, or gives
    /// another in its place if the reader needs none.
    #[must_use]
    pub fn to_owned_with(&self, copy: impl FnOnce(&M) -> M) -> OwnedEvent<M, T, E> {
        let kind = match &self.kind {
            EventKind::Input(input) => OwnedKind::Input(owned_input(input, copy)),
            EventKind::Lost(input) => OwnedKind::Lost(owned_input(input, copy)),
            EventKind::Sent { to, message } => OwnedKind::Sent {
                to: *to,
                message: copy(message.with_keys()),
            },
            EventKind::TimerSet { at, timer } => OwnedKind::TimerSet {
                at: *at,
                timer: **timer,
            },
            EventKind::TimerCancelled { set } => OwnedKind::TimerCancelled { set: *set },
            EventKind::Reported(event) => OwnedKind::Reported((*event).clone()),
            EventKind::Fault { fault, effect } => OwnedKind::Fault {
                fault: *fault,
                effect: owned_effect(effect, copy),
            },
        };
        OwnedEvent {
            id: self.id,
            cause: self.cause,
            time: self.time,
            node: self.node,
            kind,
            is_excused: self.is_excused,
        }
    }
}

fn owned_input<M: HideKeys, T: Copy>(
    input: &Input<Observed<'_, M>, &T>,
    copy: impl FnOnce(&M) -> M,
) -> Input<M, T> {
    match input {
        Input::Start => Input::Start,
        Input::Message { from, message } => Input::Message {
            from: *from,
            message: copy(message.with_keys()),
        },
        Input::Timer(timer) => Input::Timer(**timer),
    }
}

fn owned_effect<M: HideKeys>(
    effect: &FaultEffect<'_, M>,
    copy: impl FnOnce(&M) -> M,
) -> OwnedEffect<M> {
    match effect {
        FaultEffect::Dropped => OwnedEffect::Dropped,
        FaultEffect::Delayed { by } => OwnedEffect::Delayed { by: *by },
        FaultEffect::Changed(message) => OwnedEffect::Changed(copy(message.with_keys())),
        FaultEffect::Duplicated { after } => OwnedEffect::Duplicated { after: *after },
        FaultEffect::Restarted => OwnedEffect::Restarted,
        FaultEffect::Failed => OwnedEffect::Failed,
        FaultEffect::SwitchedOff => OwnedEffect::SwitchedOff,
        FaultEffect::Started => OwnedEffect::Started,
        FaultEffect::Weakened { by, over } => OwnedEffect::Weakened {
            by: *by,
            over: *over,
        },
        FaultEffect::Disconnected { from } => OwnedEffect::Disconnected { from: *from },
        FaultEffect::LostUnderWay {
            to,
            message,
            request,
        } => OwnedEffect::LostUnderWay {
            to: *to,
            message: copy(message.with_keys()),
            request: *request,
        },
    }
}
