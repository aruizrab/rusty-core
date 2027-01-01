//! What a phone does when its gNB has no room for it (TS 38.331 §5.3.15 and §5.3.14.4), or when the core has too much
//! to do (TS 24.501 §5.3.9).
//!
//! The gNB turns the phone away with a time to wait. The phone has not sent its message to the core yet, so
//! nothing has failed and no attempt counts (TS 24.501 §5.5.1.2.7 b, §5.5.1.3.7 b and §5.6.1.7 b): it does
//! what it still wants once the time is over, or as soon as it finds another gNB. Until then, it only
//! connects if the network calls it.
//!
//! The core does the same with the cause "congestion", but then no other gNB helps. Other messages that would end that
//! wait (TS 24.501 §5.4.4.3 and §5.4.5.3.3) can't come: a phone that waits only connects to leave, or after a call,
//! which ends the wait itself. Only while it leaves, the core can tell it to register again (§5.5.2.3.2).

use core::{num::NonZeroU16, time::Duration};

use rusty_core_codec::nas::GmmCause;

use crate::{Ctx, Deregistered, Downlink, Event, Occasion, Phone, Reach, State, Timer};

/// T3346 runs for at least this time if nobody can trust what the network said (TS 24.008 table 11.3a).
const SHORTEST: Duration = Duration::from_mins(15);
/// T3346 runs for up to this time longer then.
const SPREAD: Duration = Duration::from_mins(15);

/// How long the phone has to wait, if a refusal says so. Otherwise it is one like any other (TS 24.501 §5.5.1.2.5,
/// §5.5.1.3.5, §5.6.1.5 and §5.5.2.3.2).
pub(crate) fn wait_for_core(cause: GmmCause, wait: Option<NonZeroU16>) -> Option<NonZeroU16> {
    wait.filter(|_| cause == GmmCause::Congestion)
}

impl Phone {
    /// Starts T3346. If the refusal was not protected, anyone could have sent it, so the phone takes a time of its
    /// own.
    pub(crate) fn start_waiting_for_core(
        &mut self,
        seconds: NonZeroU16,
        is_protected: bool,
        ctx: &mut Ctx<'_>,
    ) {
        self.stop_waiting_for_core(ctx);
        let after = if is_protected {
            Duration::from_secs(seconds.get().into())
        } else {
            let spread = u64::try_from(SPREAD.as_nanos()).expect("a quarter of an hour fits");
            SHORTEST + Duration::from_nanos(ctx.random_below(spread + 1))
        };
        self.core_is_busy = Some(ctx.set_timer(after, Timer::CoreIsBusy));
        ctx.emit(|| Event::CoreIsBusy { after });
    }

    pub(crate) fn stop_waiting_for_core(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(timer) = self.core_is_busy.take() {
            ctx.cancel_timer(timer);
        }
    }

    /// T3346 has expired.
    pub(crate) fn try_core_again(&mut self, ctx: &mut Ctx<'_>) {
        self.core_is_busy = None;
        // If an app restarts the modem now, the phone need not connect before that.
        self.follow_reactions(ctx);
        self.do_what_had_to_wait(ctx);
    }

    /// Whether the phone, which has no connection, may not ask for one to say what it wants.
    pub(crate) fn has_to_wait(&mut self, ctx: &mut Ctx<'_>) -> bool {
        self.core_is_busy.is_some() || self.has_to_wait_for_room(ctx)
    }

    /// Reads what an answer of the gNB says about its room. Returns whether that is all that it says.
    pub(crate) fn has_heard_about_room(&mut self, downlink: &Downlink, ctx: &mut Ctx<'_>) -> bool {
        match (downlink, &self.state) {
            (Downlink::Reject { wait: Some(wait) }, State::Registering(_)) => {
                self.wait_for_room(*wait, ctx);
                true
            }
            (Downlink::Reject { wait: Some(wait) }, State::Registered(registered))
                if !registered.connected && registered.has_radio() =>
            {
                self.wait_for_room(*wait, ctx);
                true
            }
            // It wants nothing more, and leaves without a word (TS 24.501 §5.5.2.2.6 b). But it has to wait before it
            // asks for anything else.
            (Downlink::Reject { wait: Some(wait) }, State::Leaving(_)) => {
                self.start_waiting_for_room(*wait, ctx);
                false
            }
            // The phone has a connection, so there was room (TS 38.331 §5.3.3.4). Without one, the message is late
            // and says nothing about that.
            (Downlink::Nas(_), _) if self.has_radio() => {
                self.stop_waiting_for_room(ctx);
                false
            }
            _ => false,
        }
    }

    /// Starts T302.
    fn start_waiting_for_room(&mut self, seconds: u8, ctx: &mut Ctx<'_>) {
        self.stop_waiting_for_room(ctx);
        let after = Duration::from_secs(seconds.into());
        self.reach = Reach::Full(ctx.set_timer(after, Timer::NoRoom));
        ctx.emit(|| Event::NoRoom { after });
    }

    /// Starts T302, and keeps what the phone wanted for later.
    fn wait_for_room(&mut self, seconds: u8, ctx: &mut Ctx<'_>) {
        self.start_waiting_for_room(seconds, ctx);
        self.advance(ctx, |phone, state, ctx| match state {
            State::Registering(registration) => State::Deregistered(Deregistered {
                known: registration.end(ctx),
                register_on: Some(Occasion::MayConnect),
                ..Deregistered::default()
            }),
            State::Registered(mut registered) => {
                registered.postpone_service(ctx);
                registered.postpone_update(ctx);
                let registered = phone.disconnected(registered, ctx);
                phone.stay(registered, ctx)
            }
            other => other,
        });
    }

    pub(crate) fn stop_waiting_for_room(&mut self, ctx: &mut Ctx<'_>) {
        if let Reach::Full(timer) = self.reach {
            ctx.cancel_timer(timer);
            self.reach = Reach::Open;
        }
    }

    /// Whether the phone, which has no connection, may not ask for one, or there is no gNB to ask. One that
    /// moves looks for a better gNB first, as it does whenever it connects.
    pub(crate) fn has_to_wait_for_room(&mut self, ctx: &mut Ctx<'_>) -> bool {
        let is_full = matches!(self.reach, Reach::Full(_));
        if !is_full && !ctx.is_off(self.gnb) {
            self.has_cell(ctx);
            return false;
        }
        let before = self.gnb;
        self.choose_gnb(ctx);
        if ctx.is_off(self.gnb) {
            self.lose_cell(ctx);
            return true;
        }
        if is_full && self.gnb == before {
            return true;
        }
        self.stop_waiting_for_room(ctx);
        self.has_cell(ctx);
        false
    }

    /// The phone may connect again, or can, and does what it could not do before.
    pub(crate) fn try_again(&mut self, ctx: &mut Ctx<'_>) {
        self.stop_waiting_for_room(ctx);
        self.follow_reactions(ctx);
        self.do_what_had_to_wait(ctx);
    }

    fn do_what_had_to_wait(&mut self, ctx: &mut Ctx<'_>) {
        self.advance(ctx, |phone, state, ctx| match state {
            State::Deregistered(Deregistered {
                known,
                register_on: Some(Occasion::MayConnect),
                ..
            }) => phone.register(known, ctx),
            State::Registered(registered) => phone.stay(registered, ctx),
            other => other,
        });
    }
}
