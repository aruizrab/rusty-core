//! What a phone wants to send in a session that has no user plane at the moment. It asks the
//! network for one (TS 24.501 §5.6.1.1), and sends it afterwards.

use core::net::Ipv4Addr;

use rusty_core_node::Time;
use rusty_core_types::PduSessionId;
use serde::{Deserialize, Serialize};

use crate::traffic::Due;
use crate::{Ctx, Event, Phone, SendFailure, State, ping};

/// How much can wait at once, besides as many bursts of streams that a change hid and as many ends of streams. Those
/// are apart, so that the orders of new streams always have a place. This is our choice.
pub(crate) const MAX_WAITING: usize = 32;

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
    /// Something for one of its streams.
    Traffic(Due),
}

impl What {
    /// Of which others it takes the places.
    const fn kind(&self) -> u8 {
        match self {
            Self::Ping(_) | Self::Traffic(Due::Burst { .. }) => 0,
            Self::Traffic(Due::Left(_)) => 1,
            Self::Traffic(Due::End(_)) => 2,
        }
    }
}

impl Unsent {
    pub(crate) const fn session(&self) -> PduSessionId {
        self.session
    }

    pub(crate) const fn is_ping(&self) -> bool {
        matches!(self.what, What::Ping(_))
    }

    /// What it is of the streams of the phone.
    pub(crate) const fn traffic(&mut self) -> Option<&mut Due> {
        match &mut self.what {
            What::Traffic(due) => Some(due),
            What::Ping(_) => None,
        }
    }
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
        let like_it = |other: &&Unsent| other.what.kind() == unsent.what.kind();
        if self.unsent.iter().filter(like_it).count() < MAX_WAITING {
            self.unsent.push(unsent);
        } else {
            self.send_or_fail(unsent, ctx);
        }
        if self.resumes_to_send(ctx) {
            return;
        }
        self.advance(ctx, |phone, state, ctx| match state {
            State::Registered(mut registered) => {
                phone.wants_to_send(&mut registered, session, ctx);
                phone.stay(registered, ctx)
            }
            state => state,
        });
    }

    /// Sends what can be sent by now, and gives up what cannot be any more.
    pub(crate) fn send_waiting(&mut self, ctx: &mut Ctx<'_>) {
        if self.unsent.is_empty() {
            return;
        }
        for unsent in core::mem::take(&mut self.unsent) {
            let session = unsent.session;
            let waits = matches!(&self.state, State::Registered(registered)
                if self.is_resting() || registered.waits_for_user_plane(session));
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
        let packet = match what {
            What::Ping(to) => ping::header(to),
            What::Traffic(due) => self.header_of(due),
        };
        let way = self
            .way_of(session, packet)
            .map_err(|reason| match &self.state {
                State::Registered(registered)
                    if reason == SendFailure::NoUserPlane && registered.asks_for_nothing() =>
                {
                    SendFailure::Pausing
                }
                _ => reason,
            });
        match (what, way) {
            (What::Ping(to), Ok(way)) => self.ping((session, to), since, way, ctx),
            (What::Traffic(due), Ok(way)) => self.send_burst((session, due), way, ctx),
            (What::Ping(_), Err(reason)) => ctx.emit(|| Event::PingNotSent { session, reason }),
            (What::Traffic(due), Err(reason)) => self.burst_not_sent(due, reason, ctx),
        }
    }
}
