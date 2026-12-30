//! A connection that the phone does not use any more, and that the network should end.

use core::time::Duration;

use rusty_core_node::{NodeId, TimerId};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Downlink, Message, Phone, Timer, Uplink};

/// T3540: how long the phone waits for the network to end the connection (TS 24.501 §10.2). It also
/// runs where TS 24.501 §5.3.1.3 does not ask for it, after any refusal and when the phone has to
/// register again.
pub(crate) const RELEASE_TIMEOUT: Duration = Duration::from_secs(10);

/// What is left of a connection, until the network ends it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Remainder {
    /// The gNB at the other end. The phone can have chosen another one since.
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
        self.release_heard(ctx);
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
        let is_end = matches!(
            downlink,
            Downlink::Release | Downlink::NoConnection | Downlink::Reject { .. }
        );
        is_end && self.remainder.is_some_and(|it| it.gnb == from)
    }

    /// The network has ended the connection.
    pub(crate) fn release_heard(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(Remainder { timer, .. }) = self.remainder.take() {
            ctx.cancel_timer(timer);
        }
    }

    /// The phone starts a new connection, which replaces an old one with the same gNB. It ends one
    /// with another gNB, which would not hear of it.
    pub(crate) fn replace_remainder(&mut self, ctx: &mut Ctx<'_>) {
        if self.remainder.is_some_and(|it| it.gnb == self.gnb) {
            self.release_heard(ctx);
        } else {
            self.end_remainder(ctx);
        }
    }

    /// The phone ends the connection itself, because the network did not.
    pub(crate) fn end_remainder(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(Remainder { gnb, .. }) = self.remainder {
            self.release_heard(ctx);
            ctx.send(gnb, Message::Uplink(Uplink::Release));
        }
    }
}
