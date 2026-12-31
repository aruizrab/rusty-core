//! A connection that the phone does not use any more, and that the network should end.

use core::time::Duration;

use rusty_core_node::{NodeId, TimerId};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Downlink, Message, Occasion, Phone, State, Timer, Uplink};

/// T3540: how long the phone waits for the network to end the connection (TS 24.501 §10.2). It also
/// runs where TS 24.501 §5.3.1.3 does not ask for it, after any refusal and when the phone has to
/// register again.
pub(crate) const RELEASE_TIMEOUT: Duration = Duration::from_secs(10);

/// What is left of a connection, until the network ends it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Remainder {
    /// The gNB at the other end. A phone that stays registered can have chosen another one since.
    gnb: NodeId,
    timer: TimerId,
}

impl Phone {
    /// The network should end the connection of the phone now. If it does not, the phone does so
    /// when T3540 expires.
    pub(crate) fn expect_release(&mut self, ctx: &mut Ctx<'_>) {
        self.expect_release_within(RELEASE_TIMEOUT, ctx);
    }

    /// The same with another time.
    pub(crate) fn expect_release_within(&mut self, within: Duration, ctx: &mut Ctx<'_>) {
        self.forget_remainder(ctx);
        self.remainder = Some(Remainder {
            gnb: self.gnb,
            timer: ctx.set_timer(within, Timer::Release),
        });
    }

    /// Whether the network still has to end a connection of the phone.
    pub(crate) const fn waits_for_release(&self) -> bool {
        self.remainder.is_some()
    }

    /// Whether this message says that the gNB has no connection for the phone any more.
    pub(crate) fn ends_remainder(&self, from: NodeId, downlink: &Downlink) -> bool {
        let is_end = match downlink {
            Downlink::Release | Downlink::Reject { .. } => true,
            // The answer to a packet that overtook the phone, see `handle_downlink`.
            Downlink::NoConnection => !self.is_arriving() && !self.attempt.is_too_late(downlink),
            _ => false,
        };
        // This can also be the end of an earlier connection, which the phone has dropped.
        let is_earlier = from == self.gnb && self.attempt.is_unheard;
        is_end && !is_earlier && self.remainder.is_some_and(|it| it.gnb == from)
    }

    /// The connection moves along when the network hands the phone over.
    pub(crate) fn move_remainder(&mut self, to: NodeId) {
        if let Some(remainder) = &mut self.remainder {
            remainder.gnb = to;
        }
    }

    /// The network has ended the connection, or never had it.
    pub(crate) fn released(&mut self, ctx: &mut Ctx<'_>) {
        self.stop_arriving(ctx);
        self.forget_remainder(ctx);
        self.go_on_without_remainder(ctx);
    }

    /// T3540 expired: the network did not end the connection, so the phone does.
    pub(crate) fn not_released(&mut self, ctx: &mut Ctx<'_>) {
        self.end_remainder(ctx);
        self.go_on_without_remainder(ctx);
    }

    /// Does what had to wait for the end of the connection.
    fn go_on_without_remainder(&mut self, ctx: &mut Ctx<'_>) {
        self.advance(ctx, |phone, state, ctx| match state {
            State::Deregistered(deregistered)
                if matches!(deregistered.register_on, Some(Occasion::Release)) =>
            {
                phone.register(deregistered.known, ctx)
            }
            State::Registered(registered) => phone.stay(registered, ctx),
            state => state,
        });
    }

    /// Returns the gNB at the other end, if there was a connection left.
    pub(crate) fn forget_remainder(&mut self, ctx: &mut Ctx<'_>) -> Option<NodeId> {
        let Remainder { gnb, timer } = self.remainder.take()?;
        ctx.cancel_timer(timer);
        Some(gnb)
    }

    /// The phone starts a new connection, which replaces an old one with the same gNB. It ends one
    /// with another gNB, which would not hear of it.
    pub(crate) fn replace_remainder(&mut self, ctx: &mut Ctx<'_>) {
        if self.remainder.is_some_and(|it| it.gnb == self.gnb) {
            self.forget_remainder(ctx);
            // The end of the old one may still be on its way.
            self.attempt.drops(self.gnb);
        } else {
            self.end_remainder(ctx);
        }
    }

    fn end_remainder(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(gnb) = self.forget_remainder(ctx) {
            self.stop_resting(ctx);
            self.attempt.drops(gnb);
            ctx.send(gnb, Message::Uplink(Uplink::Release));
        }
    }
}
