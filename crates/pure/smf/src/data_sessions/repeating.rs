//! What the SMF repeats until it is answered: that a data session ended, and what makes the UDM and a
//! PCF know one, and what it used. Otherwise a lost message would leave the two apart, because nothing about it follows.

use core::time::Duration;

use rusty_core_codec::sbi::RequestId;
use rusty_core_node::{Ctx, NodeId, TimerId};
use serde::{Deserialize, Serialize};

use super::charging::told_to_chf;
use crate::{Event, Message, Smf, Timer};

/// How long somebody may take before it is asked again. Each pause after that is twice as long as the
/// one before. Our choice, as for the requests of our AMF.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
/// At this expiry the SMF gives up. Somebody who is out of reach for up to four minutes still hears
/// of it.
const LAST_EXPIRY: u8 = 8;

/// A request that has no answer yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Repeated {
    to: NodeId,
    /// The whole request.
    message: Message,
    timer: TimerId,
    expiries: u8,
}

impl Repeated {
    pub(super) const fn message(&self) -> &Message {
        &self.message
    }
}

impl Smf {
    /// Sends a request again and again until it is answered. Returns its number.
    pub(super) fn tell_until_answered(
        &mut self,
        to: NodeId,
        message: impl FnOnce(RequestId) -> Message,
        ctx: &mut Ctx<'_, Self>,
    ) -> RequestId {
        let id = RequestId(self.data_sessions.new_id());
        let message = message(id);
        ctx.send(to, message.clone());
        let request = Repeated {
            to,
            message,
            timer: ctx.set_timer(FIRST_PAUSE, Timer::Repeat(id)),
            expiries: 0,
        };
        self.data_sessions.repeated.insert(id, request);
        id
    }

    /// Whatever the answer is, the request needs no more copies.
    pub(super) fn was_answered(&mut self, from: NodeId, id: RequestId, ctx: &mut Ctx<'_, Self>) {
        let repeated = &mut self.data_sessions.repeated;
        if repeated.get(&id).is_some_and(|request| request.to == from)
            && let Some(request) = repeated.remove(&id)
        {
            ctx.cancel_timer(request.timer);
        }
    }

    /// The request or its answer may be lost.
    pub(crate) fn repeat(&mut self, id: RequestId, ctx: &mut Ctx<'_, Self>) {
        let repeated = &mut self.data_sessions.repeated;
        let Some(request) = repeated.get_mut(&id) else {
            return;
        };
        request.expiries += 1;
        if request.expiries == LAST_EXPIRY {
            if let Some(request) = repeated.remove(&id)
                && let Message::Nchf(message) = &request.message
                && let Some((charging, used)) = told_to_chf(message)
            {
                ctx.emit(|| Event::ChargeLost { charging, used });
            }
            return self.report_is_over(id, ctx);
        }
        let pause = FIRST_PAUSE * (1 << request.expiries);
        request.timer = ctx.set_timer(pause, Timer::Repeat(id));
        ctx.send(request.to, request.message.clone());
    }
}
