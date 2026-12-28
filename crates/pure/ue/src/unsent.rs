//! What a phone wants to send in a session that has no user plane at the moment. It asks the
//! network for one (TS 24.501 §5.6.1.1), and sends it afterwards. What needs an IPv6 address waits
//! for that too, while the phone waits for the first answer to its question.

use rusty_core_node::Time;
use rusty_core_types::PduSessionId;
use serde::{Deserialize, Serialize};

use crate::{Ctx, DataSession, Event, Host, Phone, SendFailure, State, ping::WayOut};

/// How much can wait at once. This is our choice.
const MAX_WAITING: usize = 32;

/// Something that waits to be sent.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Unsent {
    session: PduSessionId,
    what: What,
    /// When the phone wanted to send it.
    since: Time,
    /// Whether it waits for an IPv6 address, and not for a user plane.
    for_prefix: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) enum What {
    /// To this host.
    Ping(Host),
    /// A burst of the traffic of the phone.
    Burst,
}

impl Phone {
    /// Sends something, now or as soon as the session has a user plane.
    pub(crate) fn send_in(&mut self, session: PduSessionId, what: What, ctx: &mut Ctx<'_>) {
        let mut unsent = Unsent {
            session,
            what,
            since: ctx.now(),
            for_prefix: false,
        };
        let lacks_user_plane = self.way_for(&unsent) == Some(Err(SendFailure::NoUserPlane));
        unsent.for_prefix = self.waits_for_prefix(&unsent);
        if !lacks_user_plane && !unsent.for_prefix {
            return self.send_or_fail(unsent, ctx);
        }
        // The phone asks for the user plane in any case, for what comes later.
        if self.unsent.len() < MAX_WAITING {
            self.unsent.push(unsent);
        } else {
            self.send_or_fail(unsent, ctx);
        }
        if lacks_user_plane {
            self.ask_for_user_plane(session, ctx);
        }
    }

    fn ask_for_user_plane(&mut self, session: PduSessionId, ctx: &mut Ctx<'_>) {
        self.advance(ctx, |phone, state, ctx| match state {
            State::Registered(mut registered) => {
                registered.needs_user_plane(session);
                phone.stay(registered, ctx)
            }
            state => state,
        });
    }

    /// How to send something. `None` if it is a burst, and there is no traffic any more.
    fn way_for(&self, unsent: &Unsent) -> Option<Result<WayOut, SendFailure>> {
        let host = match unsent.what {
            What::Ping(to) => to,
            What::Burst => self.traffic.host()?,
        };
        Some(self.way_out(unsent.session, host))
    }

    /// Whether something can be sent as soon as the phone knows its IPv6 address.
    fn waits_for_prefix(&self, unsent: &Unsent) -> bool {
        let session = self.usable_session(unsent.session);
        session.is_ok_and(DataSession::waits_for_prefix)
            && self.way_for(unsent) == Some(Err(SendFailure::NoIpv6Address))
    }

    /// Gives up the bursts that wait, because other traffic replaces them.
    pub(crate) fn give_up_bursts(&mut self, ctx: &mut Ctx<'_>) {
        for unsent in core::mem::take(&mut self.unsent) {
            match unsent.what {
                What::Ping(_) => self.unsent.push(unsent),
                What::Burst => {
                    let session = unsent.session;
                    let reason = self.usable_session(session).err();
                    let reason = reason.unwrap_or(SendFailure::NoIpv6Address);
                    self.burst_not_sent(session, reason, ctx);
                }
            }
        }
    }

    /// Sends what can be sent by now, and gives up what cannot be any more.
    pub(crate) fn send_waiting(&mut self, ctx: &mut Ctx<'_>) {
        if self.unsent.is_empty() {
            return;
        }
        for mut unsent in core::mem::take(&mut self.unsent) {
            let session = unsent.session;
            let lacks_user_plane = self.way_for(&unsent) == Some(Err(SendFailure::NoUserPlane));
            if lacks_user_plane && unsent.for_prefix {
                // The session lost its user plane before the address came.
                self.ask_for_user_plane(session, ctx);
            }
            let waits = matches!(&self.state, State::Registered(registered)
                if registered.waits_for_user_plane(session));
            unsent.for_prefix = self.waits_for_prefix(&unsent);
            if (waits && lacks_user_plane) || unsent.for_prefix {
                self.unsent.push(unsent);
            } else {
                self.send_or_fail(unsent, ctx);
            }
        }
    }

    fn send_or_fail(&mut self, unsent: Unsent, ctx: &mut Ctx<'_>) {
        let Some(way) = self.way_for(&unsent) else {
            return;
        };
        let Unsent {
            session,
            what,
            since,
            ..
        } = unsent;
        let way = way.map_err(|reason| match &self.state {
            State::Registered(registered)
                if reason == SendFailure::NoUserPlane && registered.asks_for_nothing() =>
            {
                SendFailure::Pausing
            }
            _ => reason,
        });
        match (what, way) {
            (What::Ping(_), Ok(way)) => self.ping(session, since, way, ctx),
            (What::Burst, Ok(way)) => self.send_burst(session, way, ctx),
            (What::Ping(_), Err(reason)) => ctx.emit(|| Event::PingNotSent { session, reason }),
            (What::Burst, Err(reason)) => self.burst_not_sent(session, reason, ctx),
        }
    }
}
