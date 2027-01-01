//! A copy of an event is the same event.

use std::time::Duration;

use rusty_core_node::{
    EventId, EventKind, FaultEffect, HideKeys, Input, NodeId, Observed, RunEvent, Time,
};
use serde::{Deserialize, Serialize};

/// The second is a key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Message(u8, u8);

impl HideKeys for Message {
    fn without_keys(&self) -> Self {
        Self(self.0, 0)
    }
}

#[test]
fn a_copy_has_everything() {
    let mut last = EventId::default();
    let mut id = || last.take_next();
    let (node, other) = (NodeId::new(1, 2), NodeId::new(3, 4));
    let message = Message(5, 6);
    let sent = Observed::new(&message);
    let input = || Input::Message {
        from: other,
        message: sent,
    };
    let effects = [
        FaultEffect::Dropped,
        FaultEffect::Delayed {
            by: Duration::from_secs(1),
        },
        FaultEffect::Changed(sent),
        FaultEffect::Duplicated {
            after: Duration::from_secs(2),
        },
        FaultEffect::Restarted,
        FaultEffect::Disconnected { from: other },
        FaultEffect::LostUnderWay {
            to: other,
            message: sent,
            request: id(),
        },
    ];
    let faults = effects
        .into_iter()
        .map(|effect| EventKind::Fault { fault: 7, effect });
    let kinds = [
        EventKind::Input(Input::Start),
        EventKind::Input(input()),
        EventKind::Input(Input::Timer(&8_u8)),
        EventKind::Lost(input()),
        EventKind::Lost(Input::Timer(&9)),
        EventKind::Sent {
            to: other,
            message: sent,
        },
        EventKind::TimerSet {
            at: Time::from_nanos(10),
            timer: &11,
        },
        EventKind::TimerCancelled { set: id() },
        EventKind::Reported(&"reported"),
    ];
    for (kind, time) in kinds.into_iter().chain(faults).zip(0..) {
        let event = RunEvent {
            id: id(),
            cause: (time % 2 == 0).then(&mut id),
            time: Time::from_nanos(time),
            node,
            kind,
            is_excused: time % 3 == 0,
        };
        assert_eq!(event.to_owned_with(Clone::clone).get(), event);
    }
}
