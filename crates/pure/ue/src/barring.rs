//! What a phone does when its gNB has no room for it (TS 38.331 §5.3.15 and §5.3.14.4).
//!
//! The gNB turns the phone away with a time to wait. The phone has not sent its message to the core yet, so
//! nothing has failed and no attempt counts (TS 24.501 §5.5.1.2.7 b, §5.5.1.3.7 b and §5.6.1.7 b): it does
//! what it still wants once the time is over, or as soon as it finds another gNB. Until then, it only
//! connects if the network calls it.

use core::time::Duration;

use crate::{Ctx, Deregistered, Downlink, Event, Occasion, Phone, Reach, State, Timer};

impl Phone {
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
                register_on: Some(Occasion::Reach),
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
    pub(crate) fn has_to_wait(&mut self, ctx: &mut Ctx<'_>) -> bool {
        let is_full = matches!(self.reach, Reach::Full(_));
        if !is_full && !ctx.is_silent(self.gnb) {
            self.has_cell(ctx);
            return false;
        }
        let before = self.gnb;
        self.choose_gnb(ctx);
        if ctx.is_silent(self.gnb) {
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
        self.advance(ctx, |phone, state, ctx| match state {
            State::Deregistered(Deregistered {
                known,
                register_on: Some(Occasion::Reach),
                ..
            }) => phone.register(known, ctx),
            State::Registered(registered) => phone.stay(registered, ctx),
            other => other,
        });
    }
}
