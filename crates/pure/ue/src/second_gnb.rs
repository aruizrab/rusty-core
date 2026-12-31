//! A phone that uses a second gNB (TS 37.340 §4.1.3).
//!
//! It goes on listening to its first gNB, which says what the second one is for. As for a handover,
//! only a phone that moves can do this, because the others know neither the cells around them nor the
//! keys of their gNBs.

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::rrc::{SecondGnbCommand, arrival_code};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_types::PduSessionId;
use serde::{Deserialize, Serialize};

use crate::{Ctx, Downlink, Event, Message, Phone, Timer, Uplink};

/// T304: how long the second gNB may take to answer, the same as for a handover.
const T304: Duration = Duration::from_secs(1);
/// How long the phone still takes what a gNB sent before it heard that it is not the second one any
/// more. Our choice.
const LATE_DATA: Duration = Duration::from_secs(1);

/// A gNB that was the second one until just now.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Former {
    gnb: NodeId,
    until: Time,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Second {
    pub(crate) gnb: NodeId,
    /// The identity that the phone has there.
    identity: u16,
    /// The sessions that the gNB has.
    sessions: Vec<PduSessionId>,
    /// Runs until the gNB answers.
    arrival: Option<TimerId>,
}

impl Phone {
    /// The second gNB of the phone and the data sessions that it has, once it has answered.
    #[must_use]
    pub fn second_gnb(&self) -> Option<(NodeId, &[PduSessionId])> {
        let second = self.moving.as_ref()?.second.as_ref()?;
        (second.arrival.is_none()).then_some((second.gnb, &second.sessions))
    }

    /// Where the packets of a session go.
    pub(crate) fn gnb_for(&self, session: PduSessionId) -> NodeId {
        let second = self.second_gnb();
        let second = second.filter(|(_, sessions)| sessions.contains(&session));
        second.map_or(self.gnb, |(gnb, _)| gnb)
    }

    pub(crate) fn can_use_two(&self) -> bool {
        self.moving
            .as_ref()
            .is_some_and(|moving| moving.can_use_two())
    }

    pub(crate) fn is_second_gnb(&self, gnb: NodeId) -> bool {
        self.arriving_or_second() == Some(gnb)
    }

    /// The second gNB, also if the phone has yet to arrive there.
    pub(crate) fn arriving_or_second(&self) -> Option<NodeId> {
        Some(self.moving.as_ref()?.second.as_ref()?.gnb)
    }

    /// Whether this gNB was the second one until shortly before, so that its packets still count.
    pub(crate) fn is_late_data(&self, from: NodeId, now: Time) -> bool {
        let mut former = self.moving.iter().flat_map(|it| &it.former_seconds);
        former.any(|former| former.gnb == from && now < former.until)
    }

    /// Goes to a second gNB too, or to another one than before (TS 38.331 §5.3.5.3).
    pub(crate) fn use_second(
        &mut self,
        gnb: NodeId,
        command: SecondGnbCommand,
        counter: u16,
        sessions: Vec<PduSessionId>,
        ctx: &mut Ctx<'_>,
    ) {
        let SecondGnbCommand { identity } = command;
        let has_radio = self.has_radio();
        self.forget_second(ctx);
        let from = self.gnb;
        let moving = self.moving.as_mut().filter(|_| has_radio);
        let known = moving.and_then(|moving| {
            let key = moving.keys.as_ref()?.for_second_gnb(counter);
            Some((moving, key))
        });
        let Some((moving, key)) = known else {
            ctx.emit(|| Event::Unexpected { from });
            ctx.send(from, Message::Uplink(Uplink::LostSecond { identity }));
            return;
        };
        moving.second = Some(Box::new(Second {
            gnb,
            identity,
            sessions,
            arrival: Some(ctx.set_timer(T304, Timer::SecondArrival)),
        }));
        ctx.send(from, Message::Uplink(Uplink::UsesSecond { identity }));
        let code = *arrival_code(&key).as_bytes();
        let arrive = Uplink::Arrive {
            identity,
            code,
            stays: true,
        };
        ctx.send(gnb, Message::Uplink(arrive));
    }

    /// The second gNB does not have this session any more. If it is new or comes back, it is at the
    /// first one.
    pub(crate) fn leaves_second(&mut self, session: PduSessionId) {
        let moving = self.moving.as_mut();
        if let Some(second) = moving.and_then(|moving| moving.second.as_mut()) {
            second.sessions.retain(|known| *known != session);
        }
    }

    /// The second gNB has these sessions from now on.
    pub(crate) fn second_serves(&mut self, sessions: Vec<PduSessionId>, ctx: &mut Ctx<'_>) {
        let moving = self.moving.as_mut();
        if let Some(second) = moving.and_then(|moving| moving.second.as_mut()) {
            second.sessions = sessions;
        } else {
            let from = self.gnb;
            ctx.emit(|| Event::Unexpected { from });
        }
    }

    /// The phone uses only its first gNB from now on, or none. Returns the identity that it had at
    /// the second one.
    pub(crate) fn forget_second(&mut self, ctx: &mut Ctx<'_>) -> Option<u16> {
        let moving = self.moving.as_mut()?;
        let second = moving.second.take()?;
        // The one before can still send too, because it hears later that it is not needed.
        let now = ctx.now();
        moving.former_seconds.retain(|former| now < former.until);
        moving.former_seconds.push(Former {
            gnb: second.gnb,
            until: now.after(LATE_DATA),
        });
        if let Some(timer) = second.arrival {
            ctx.cancel_timer(timer);
        }
        Some(second.identity)
    }

    /// The second gNB says something.
    pub(crate) fn hear_second(&mut self, downlink: Downlink, ctx: &mut Ctx<'_>) {
        let moving = self.moving.as_mut();
        let Some(second) = moving.and_then(|moving| moving.second.as_mut()) else {
            return;
        };
        let gnb = second.gnb;
        match (downlink, second.arrival) {
            (Downlink::Arrived, Some(timer)) => {
                second.arrival = None;
                ctx.cancel_timer(timer);
                ctx.emit(|| Event::UsesSecondGnb { gnb });
            }
            (
                Downlink::Data {
                    session, packet, ..
                },
                _,
            ) => {
                self.receive_packet(session, &packet, ctx);
            }
            (Downlink::Release | Downlink::NoConnection, _) => self.lose_second(ctx),
            _ => ctx.emit(|| Event::Unexpected { from: gnb }),
        }
    }

    /// The second gNB does not answer or does not know the phone, so the first one has to do without
    /// it (TS 38.331 §5.7.3).
    pub(crate) fn lose_second(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(identity) = self.forget_second(ctx) {
            ctx.send(self.gnb, Message::Uplink(Uplink::LostSecond { identity }));
            ctx.emit(|| Event::LostSecondGnb);
        }
    }

    /// Without a connection, there is no second gNB.
    pub(crate) fn forget_second_if_idle(&mut self, ctx: &mut Ctx<'_>) {
        if !self.has_radio() {
            self.forget_second(ctx);
            if let Some(moving) = &mut self.moving {
                moving.former_seconds.clear();
            }
        }
    }
}
