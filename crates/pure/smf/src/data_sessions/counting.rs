//! Asks the NSACF whether a slice has room for a data session (TS 23.502 §4.2.11.4).

use core::time::Duration;

use rusty_core_codec::{
    nas::{Timer as BackOff, sm::SmCause},
    sbi::{
        Request,
        nnsacf::{self, Change, Error, Refusal as Full, UpdateSessions},
        nsmf::{self, SmContextRef},
    },
};
use rusty_core_node::{Ctx, NodeId};

use super::{Asker, Stage};
use crate::{
    Event, Smf,
    policy::{Refusal, Wish},
};

/// How long the NSACF may take. Our choice: together with the time for the UDM and the PCF, it is shorter
/// than a phone waits for the network (T3580, 16 seconds).
const NSACF_TIMEOUT: Duration = Duration::from_secs(3);

impl Smf {
    /// The beginning of an establishment. If the slice can be full, the NSACF comes first.
    pub(super) fn count_or_check(
        &mut self,
        id: SmContextRef,
        create: Asker,
        wish: Wish,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get_mut(&id);
        let choice = self.config.nsacf.as_ref();
        let (Some(session), Some(choice)) = (session, choice) else {
            return self.check(id, create, wish, ctx);
        };
        if !choice.slices.contains(&session.slice) {
            return self.check(id, create, wish, ctx);
        }
        session.is_counted = true;
        let operation = UpdateSessions {
            supi: session.supi,
            session: session.session,
            slice: session.slice,
            change: Change::Enter,
            recovery_time: self.recovery_time,
        };
        let nsacf = choice.nsacf;
        let stage = Stage::Counting { create, wish };
        self.enter(id, stage, Some(NSACF_TIMEOUT), ctx);
        let request = |id| nnsacf::Message::UpdateSessions(Request { id, operation }).into();
        self.ask(id, nsacf, request, ctx);
    }

    pub(crate) fn receive_nnsacf(
        &mut self,
        from: NodeId,
        message: nnsacf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.peers.learn(from, message.overload(), ctx.now());
        let nnsacf::Message::UpdateSessionsResponse(response) = message else {
            return ctx.emit(|| Event::Ignored);
        };
        self.was_answered(from, response.id, ctx);
        // The answer matters to nobody after a session ended.
        if let Some(context) = self.answer_to(from, response.id) {
            self.nsacf_answered(context, response.result, ctx);
        }
    }

    fn nsacf_answered(
        &mut self,
        id: SmContextRef,
        result: Result<Option<Full>, Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let Stage::Counting { create, wish } = session.stage else {
            return;
        };
        match result {
            Ok(Some(Full::TooManySessions)) => {
                session.is_counted = false;
                let error = nsmf::Error::InsufficientSliceResources;
                let mut refusal = Refusal::new(error, SmCause::InsufficientSliceResources);
                refusal.reject.back_off = Some(back_off(ctx));
                self.refuse(id, refusal, ctx);
            }
            // The slice has no limit there.
            Ok(Some(Full::UnknownSlice | Full::TooManyPhones)) => {
                session.is_counted = false;
                self.check(id, create, wish, ctx);
            }
            // An NSACF that knows this SMF only from a later life has no use for the answer either.
            Ok(None) | Err(Error::SystemFailure) => self.check(id, create, wish, ctx),
        }
    }

    /// Goes on without an answer of the NSACF, as if there was room. This is our choice: a function
    /// that fails should not keep everyone out.
    pub(super) fn skip_counting(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let Stage::Counting { create, wish } = session.stage else {
            return;
        };
        let (supi, session) = (session.supi, session.session);
        ctx.emit(|| Event::DataSessionNotCounted { supi, session });
        self.check(id, create, wish, ctx);
    }
}

/// How long a phone waits before it asks for a session in a full slice again: between 32 and 62 seconds,
/// like the AMF says for the slice itself. That is our choice. It differs between phones, so that they do
/// not all come back at once.
fn back_off(ctx: &mut Ctx<'_, Smf>) -> BackOff {
    let mut random = [0];
    ctx.fill_random(&mut random);
    let [random] = random;
    BackOff::Seconds(32 + 2 * u64::from(random % 16))
}
