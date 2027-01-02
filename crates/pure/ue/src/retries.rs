//! The data sessions that a phone still wants after it gave up or lost them, and when it asks for
//! them again.
//!
//! TS 24.501 §6.4.1.6 a only says when the phone gives up, not what it does later. So the waits and
//! the failures after which it asks again are our choice, as §6.2.7 allows for some of them.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::nas::{GmmCause, sm::SmCause};
use rusty_core_node::TimerId;
use rusty_core_types::PduSessionId;
use serde::{Deserialize, Serialize};

use crate::{Ctx, Event, Phone, SessionFailure, State, Timer, data_session::Wanted};

/// The phone waits for up to this time the first time, and at least for half of it. Each further
/// wait is twice as long.
const FIRST_WAIT: Duration = Duration::from_secs(10);
/// The waits do not get longer than this.
const LONGEST_WAIT: Duration = Duration::from_mins(10);

/// The sessions that the phone asks for again.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Retries(Vec<Retry>);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Retry {
    wanted: Wanted,
    /// Absent until the phone has dealt with what made it lose the session, because only then it knows
    /// whether it still wants the session. And absent as long as it may not ask for anything.
    due: Option<TimerId>,
}

impl Retries {
    /// The phone does not have this session, for this reason. It asks again if that may pass.
    pub(crate) fn failed(&mut self, wanted: Wanted, reason: SessionFailure) {
        // Whoever told the phone to open the session learns that it has to wait.
        let is_told_to_wait = reason == SessionFailure::MustWait && wanted.tries == 0;
        if wanted.asks_again && may_pass(reason) && !is_told_to_wait {
            self.lost(wanted);
        }
    }

    /// The network released this open session.
    pub(crate) fn released(&mut self, wanted: Wanted, cause: SmCause) {
        if wanted.asks_again && passes(cause) {
            self.lost(wanted);
        }
    }

    /// The phone asks for this session again after a while.
    pub(crate) fn lost(&mut self, wanted: Wanted) {
        self.0.push(Retry { wanted, due: None });
    }

    /// Takes a session out, for which the phone does not ask again then.
    pub(crate) fn withdraw(&mut self, session: PduSessionId, ctx: &mut Ctx<'_>) -> Option<Wanted> {
        let Retry { wanted, due } = self.take(session)?;
        if let Some(timer) = due {
            ctx.cancel_timer(timer);
        }
        Some(wanted)
    }

    fn take(&mut self, session: PduSessionId) -> Option<Retry> {
        let index = (self.0.iter()).position(|retry| retry.wanted.session == session)?;
        Some(self.0.remove(index))
    }

    /// Takes all of them out, each with its session.
    fn take_all(&mut self, ctx: &mut Ctx<'_>) -> Vec<Wanted> {
        let all = core::mem::take(&mut self.0).into_iter();
        let all = all.map(|Retry { wanted, due }| {
            if let Some(timer) = due {
                ctx.cancel_timer(timer);
            }
            wanted
        });
        all.collect()
    }

    /// The phone wants none of them any more.
    pub(crate) fn forget(&mut self, ctx: &mut Ctx<'_>) {
        self.take_all(ctx);
    }
}

/// Whether the same request may succeed later, although it failed for this reason.
const fn may_pass(reason: SessionFailure) -> bool {
    match reason {
        SessionFailure::Rejected(cause) => passes(cause),
        // The others are about the area, the kind of phone, or a data network that is not there.
        SessionFailure::NotForwarded(cause) => matches!(
            cause,
            GmmCause::Congestion
                | GmmCause::InsufficientSliceAndDnnResources
                | GmmCause::InsufficientSliceResources
                | GmmCause::PayloadWasNotForwarded
        ),
        SessionFailure::NoAnswer
        | SessionFailure::Pausing
        | SessionFailure::ConnectionLost
        | SessionFailure::RegistrationEnded
        | SessionFailure::NotConnected
        | SessionFailure::ServiceRejected(_)
        | SessionFailure::UnknownToNetwork
        | SessionFailure::MustWait => true,
        SessionFailure::Unusable(_)
        | SessionFailure::Aborted(_)
        | SessionFailure::Withdrawn
        | SessionFailure::InUse
        | SessionFailure::NotOpen => false,
    }
}

/// Whether this cause says nothing against the phone or its request. With "regular deactivation", the
/// network closes the session on purpose.
const fn passes(cause: SmCause) -> bool {
    matches!(
        cause,
        SmCause::InsufficientResources
            | SmCause::InsufficientSliceAndDnnResources
            | SmCause::InsufficientSliceResources
            | SmCause::NetworkFailure
            | SmCause::RequestRejectedUnspecified
            | SmCause::ReactivationRequested
    )
}

/// The longest wait after so many earlier ones.
fn longest_wait(tries: u8) -> Duration {
    let factor = 1u32.checked_shl(u32::from(tries)).unwrap_or(u32::MAX);
    FIRST_WAIT.saturating_mul(factor).min(LONGEST_WAIT)
}

impl Phone {
    /// Decides when to ask again for the sessions that the phone has just lost. It wants them only
    /// as long as it is registered, or registers by itself.
    pub(crate) fn plan_retries(&mut self, ctx: &mut Ctx<'_>) {
        if self.retries.0.is_empty() {
            return;
        }
        if !self.is_registered() && !self.will_register(&self.state) {
            self.retries.forget(ctx);
            return;
        }
        if !self.may_ask_again() {
            return;
        }
        // It asks for all of them when its attack is over.
        if self.misbehaves_in().is_some() && !self.is_registered() {
            return;
        }
        let (waits, now) = (&self.waits, ctx.now());
        self.retries.0.retain_mut(|retry| {
            if retry.due.is_some() {
                return true;
            }
            let Wanted {
                session,
                dnn,
                tries,
                ..
            } = &retry.wanted;
            // As long as the network said, and then some time more. Else all phones that it told
            // the same would ask at the same moment.
            let Some(allowed) = waits.end(dnn.as_ref(), now) else {
                return false;
            };
            let longest = longest_wait(*tries);
            let half = longest / 2;
            let spread = u64::try_from(half.as_nanos()).expect("minutes fit");
            let own = half + Duration::from_nanos(ctx.random_below(spread));
            let after = allowed.since(now) + own;
            retry.due = Some(ctx.set_timer(after, Timer::OpenAgain(*session)));
            let session = *session;
            ctx.emit(|| Event::WillOpenAgain { session, after });
            true
        });
    }

    /// Whether the phone could ask for a session now, or as soon as it is registered. After the network
    /// refused to update its registration, it could only lose that by asking for something else.
    fn may_ask_again(&self) -> bool {
        match &self.state {
            State::Registered(registered) => registered.may_ask() && !registered.is_pausing(),
            state => self.will_register(state),
        }
    }

    /// The phone does not ask by itself any more for this session, or for any if absent. If it has not
    /// asked for one before, it still makes its first attempt.
    pub(crate) fn stop_wanting(&mut self, session: Option<PduSessionId>, ctx: &mut Ctx<'_>) {
        let is_meant = |it: &Wanted| session.is_none_or(|session| session == it.session);
        let mut stopped = Vec::new();
        // What waits for a registration or a connection.
        let mut stop = |wanted: &mut Wanted| {
            if !is_meant(wanted) {
                return true;
            }
            wanted.asks_again = false;
            if wanted.tries > 0 {
                stopped.push(wanted.session);
            }
            wanted.tries == 0
        };
        self.wanted.retain_mut(&mut stop);
        if let State::Registered(registered) = &mut self.state {
            registered.retain_opening(&mut stop);
            registered.sessions.stop_wanting(session);
        }
        let planned = self.retries.0.iter().map(|retry| &retry.wanted);
        stopped.extend(planned.filter(|it| is_meant(it)).map(|it| it.session));
        for session in stopped {
            self.retries.withdraw(session, ctx);
            let reason = SessionFailure::Withdrawn;
            ctx.emit(|| Event::SessionNotOpened { session, reason });
        }
    }

    /// The phone wants this session again, if it is not done with it yet.
    pub(crate) fn want_again(&mut self, session: PduSessionId) {
        // What waits for a registration or a connection.
        let mut want = |wanted: &mut Wanted| {
            wanted.asks_again |= wanted.session == session;
            true
        };
        self.wanted.retain_mut(&mut want);
        if let State::Registered(registered) = &mut self.state {
            registered.retain_opening(&mut want);
            registered.sessions.want_again(session);
        }
    }

    /// The phone asks for all sessions that it lost as soon as it is registered, and does not wait longer.
    pub(crate) fn open_all_once_registered(&mut self, ctx: &mut Ctx<'_>) {
        for wanted in self.retries.take_all(ctx) {
            self.open_later(wanted, self.will_register(&self.state), ctx);
        }
    }

    /// Time to ask for a session again.
    pub(crate) fn open_again(&mut self, session: PduSessionId, ctx: &mut Ctx<'_>) {
        let Some(Retry { mut wanted, .. }) = self.retries.take(session) else {
            return;
        };
        if !self.may_ask_again() {
            self.retries.lost(wanted);
            return;
        }
        wanted.tries = wanted.tries.saturating_add(1);
        self.advance(ctx, |phone, state, ctx| match state {
            State::Registered(mut registered) => {
                phone.open_session(&mut registered, wanted, ctx);
                phone.stay(registered, ctx)
            }
            state => {
                phone.open_later(wanted, phone.will_register(&state), ctx);
                state
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_wait_is_twice_as_long_up_to_ten_minutes() {
        let seconds = [0, 1, 2, 5, 6, 31, 32, 255].map(|tries| longest_wait(tries).as_secs());
        assert_eq!(seconds, [10, 20, 40, 320, 600, 600, 600, 600]);
    }
}
