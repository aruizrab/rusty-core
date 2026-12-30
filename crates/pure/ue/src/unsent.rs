//! What a phone wants to send in a session that has no user plane at the moment. It asks the
//! network for one (TS 24.501 §5.6.1.1), and sends it afterwards.

use core::net::Ipv4Addr;

use rusty_core_node::Time;
use rusty_core_types::PduSessionId;
use serde::{Deserialize, Serialize};

use crate::{Ctx, Event, Phone, SendFailure, State};

/// How much can wait at once. This is our choice.
const MAX_WAITING: usize = 32;

/// Something that waits to be sent.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Unsent {
    session: PduSessionId,
    what: What,
    /// When the phone wanted to send it.
    since: Time,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) enum What {
    /// To this host.
    Ping(Ipv4Addr),
    /// A burst of the traffic of the phone.
    Burst,
}

impl Phone {
    /// Sends something, now or as soon as the session has a user plane.
    pub(crate) fn send_in(&mut self, session: PduSessionId, what: What, ctx: &mut Ctx<'_>) {
        let since = ctx.now();
        let unsent = Unsent {
            session,
            what,
            since,
        };
        let lacks_user_plane = self.way_out(session) == Err(SendFailure::NoUserPlane);
        if !lacks_user_plane {
            return self.send_or_fail(unsent, ctx);
        }
        // The phone asks for the user plane in any case, for what comes later.
        if self.unsent.len() < MAX_WAITING {
            self.unsent.push(unsent);
        } else {
            self.send_or_fail(unsent, ctx);
        }
        self.advance(ctx, |phone, state, ctx| match state {
            State::Registered(mut registered) => {
                registered.needs_user_plane(session);
                phone.stay(registered, ctx)
            }
            state => state,
        });
    }

    /// Gives up the bursts that wait, because other traffic replaces them.
    pub(crate) fn give_up_bursts(&mut self, ctx: &mut Ctx<'_>) {
        for unsent in core::mem::take(&mut self.unsent) {
            match unsent.what {
                What::Ping(_) => self.unsent.push(unsent),
                What::Burst => {
                    self.burst_not_sent(unsent.session, SendFailure::NoUserPlane, ctx);
                }
            }
        }
    }

    /// Sends what can be sent by now, and gives up what cannot be any more.
    pub(crate) fn send_waiting(&mut self, ctx: &mut Ctx<'_>) {
        if self.unsent.is_empty() {
            return;
        }
        for unsent in core::mem::take(&mut self.unsent) {
            let session = unsent.session;
            let waits = matches!(&self.state, State::Registered(registered)
                if registered.waits_for_user_plane(session));
            if waits && self.way_out(session) == Err(SendFailure::NoUserPlane) {
                self.unsent.push(unsent);
            } else {
                self.send_or_fail(unsent, ctx);
            }
        }
    }

    fn send_or_fail(&mut self, unsent: Unsent, ctx: &mut Ctx<'_>) {
        let Unsent {
            session,
            what,
            since,
        } = unsent;
        let way = self.way_out(session).map_err(|reason| match &self.state {
            State::Registered(registered)
                if reason == SendFailure::NoUserPlane && registered.asks_for_nothing() =>
            {
                SendFailure::Pausing
            }
            State::Registered(registered)
                if matches!(reason, SendFailure::NoUserPlane | SendFailure::NotOpen)
                    && registered.is_not_served_here() =>
            {
                SendFailure::NotServedHere
            }
            _ => reason,
        });
        match (what, way) {
            (What::Ping(to), Ok(way)) => self.ping((session, to), since, way, ctx),
            (What::Burst, Ok(way)) => self.send_burst(session, way, ctx),
            (What::Ping(_), Err(reason)) => ctx.emit(|| Event::PingNotSent { session, reason }),
            (What::Burst, Err(reason)) => self.burst_not_sent(session, reason, ctx),
        }
    }
}
