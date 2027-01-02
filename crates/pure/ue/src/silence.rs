//! What a phone does when its gNB is off, or too weak.
//!
//! In real life, a phone notices that by itself. Here, it does so for one that is too weak, whenever it
//! measures. But whoever switches the gNB off tells the phones that use it ([`Downlink::Silence`]), because no message can say so, and the same when it is on again
//! ([`Downlink::Signal`]). All others see it when they look for a gNB.
//!
//! A phone that asks for a connection then has nobody to answer it, so its attempt ends at once (TS 38.331 §5.3.3.6 and
//! §5.3.13.6), also if the gNB was off for so short a time that the phone only hears that it is on again. It still wants
//! what it asked for. Nothing that the gNB sent before counts any more.
//!
//! A phone with a connection waits for T310 and then gives it up (TS 38.331 §5.3.10.3). A real one would
//! look for another gNB at once and ask that to go on with the connection (§5.3.7). This one asks for a
//! new connection when it needs one, as after a handover that failed. The time that it takes to count bad
//! signals before T310 starts (N310) is left out.
//!
//! One that rests looks for another gNB at once, like one without a connection, and goes on resting
//! without any (TS 38.304 §5.2.7). If it has something to say then, it cannot come back, and has no connection any more.
//!
//! A phone that hears no gNB keeps what it wants for later (TS 24.501 §5.2.2.3.6 and
//! §5.2.3.2.6). No attempt counts, because none was made.

use core::time::Duration;

use rusty_core_node::NodeId;

use crate::{
    Ctx, Departure, Downlink, Event, Failure, Message, Phone, Reach, State, Timer, Uplink,
    deregistration::gone,
};

/// T310. The value that applies if a gNB names none (TS 38.331 §9.2.3).
const T310: Duration = Duration::from_secs(1);

impl Phone {
    /// The gNBs of which the phone would notice that they go off, or are on again.
    pub fn noticed_gnbs(&self) -> impl Iterator<Item = NodeId> {
        let own = [Some(self.gnb), self.arriving_or_second()];
        own.into_iter().flatten().filter(|_| self.uses_radio())
    }

    /// Whether it hears a gNB that it can use, as far as it knows.
    #[must_use]
    pub const fn is_in_reach(&self) -> bool {
        !matches!(self.reach, Reach::Silent(_) | Reach::None)
    }

    /// Whether it is switched on and has something to do with the network.
    fn uses_radio(&self) -> bool {
        match &self.state {
            State::Deregistered(deregistered) => {
                self.waits_for_release()
                    || deregistered.vanished.is_none() && deregistered.will_register()
            }
            State::Registering(_) | State::Registered(_) | State::Leaving(_) => true,
        }
    }

    /// Whether the phone only listens, because it has no connection or rests.
    fn is_quiet(&self) -> bool {
        !self.has_radio() || self.rests_quietly()
    }

    pub(crate) fn hears_nothing_from(&mut self, gnb: NodeId, ctx: &mut Ctx<'_>) {
        if !ctx.is_silent(gnb) || !self.noticed_gnbs().any(|own| own == gnb) {
            return;
        }
        if self.gnb == gnb {
            self.stop_connecting(ctx);
            self.loses_signal(ctx);
        } else {
            self.lose_second(ctx);
        }
    }

    /// The phone has measured. It uses its gNB for as long as that is strong enough.
    pub(crate) fn follow_signal(&mut self, ctx: &mut Ctx<'_>) {
        if self.hears_gnb(ctx) {
            self.hears_its_gnb(ctx);
        } else if self.has_weak_gnb() && self.reach != Reach::None && self.uses_radio() {
            // One that has no cell has just looked for another.
            self.loses_signal(ctx);
        }
    }

    fn loses_signal(&mut self, ctx: &mut Ctx<'_>) {
        if self.is_quiet() {
            self.look_for_cell(ctx);
        } else if !matches!(self.reach, Reach::Silent(_) | Reach::None) {
            self.stop_waiting_for_room(ctx);
            self.reach = Reach::Silent(ctx.set_timer(T310, Timer::Silence));
        }
    }

    /// The gNB is on again. It has forgotten its connections, but a phone learns that only when it uses its
    /// own.
    pub(crate) fn hears_again(&mut self, gnb: NodeId, ctx: &mut Ctx<'_>) {
        if self.gnb == gnb && !ctx.is_silent(gnb) {
            // The gNB does not know who listens.
            self.listening = None;
            self.stop_connecting(ctx);
            // It can have got weaker while it was off.
            self.look_again(ctx);
            if self.has_weak_gnb() {
                return;
            }
            self.hears_its_gnb(ctx);
            self.find_cell(ctx);
            self.try_again(ctx);
        }
    }

    /// The gNB has gone off, and is perhaps on again. Whatever the phone asked it is over (T300 and T319, TS 38.331 §7.1.1).
    /// The same is true if the gNB turned it away (T302), for which [`Self::try_again`] is enough.
    fn stop_connecting(&mut self, ctx: &mut Ctx<'_>) {
        if self.is_resting() && !self.rests_quietly() {
            self.not_resumed(ctx);
        } else if self.attempt.is_unanswered {
            self.attempt.is_unanswered = false;
            self.attempt.drops(self.gnb);
            self.advance(ctx, |phone, state, ctx| match state {
                State::Registering(registration) => {
                    phone.fail(registration, Failure::ConnectionLost, ctx)
                }
                State::Registered(mut registered) if !registered.connected => {
                    registered.postpone_service(ctx);
                    State::Registered(phone.disconnected(registered, ctx))
                }
                // TS 24.501 §5.5.2.2.6 a.
                State::Leaving(leaving) => gone(leaving.end(ctx), Departure::Wanted, ctx),
                other => other,
            });
        }
    }

    /// Stops T310.
    fn hears_its_gnb(&mut self, ctx: &mut Ctx<'_>) {
        if let Reach::Silent(timer) = self.reach {
            ctx.cancel_timer(timer);
            self.reach = Reach::Open;
        }
    }

    /// T310 expired.
    pub(crate) fn link_failed(&mut self, ctx: &mut Ctx<'_>) {
        self.reach = Reach::Open;
        let at = self.gnb;
        // The phone can have gone to another one meanwhile, or hear it again since its last measurement.
        self.look_again(ctx);
        if self.hears_gnb(ctx) {
            return;
        }
        if !self.is_quiet() {
            if !ctx.is_silent(at) {
                // It has the connection until it notices that nobody answers.
                ctx.send(at, Message::Uplink(Uplink::Silence));
            }
            ctx.emit(|| Event::RadioLinkFailed { at });
            self.stop_arriving(ctx);
            if self.waits_for_release() {
                self.not_released(ctx);
            } else {
                self.handle_downlink(Downlink::Release, ctx);
            }
        }
        if self.is_quiet() && !self.hears_gnb(ctx) && self.uses_radio() {
            self.look_for_cell(ctx);
        }
    }

    /// The gNB of a phone that only listens is off or too weak.
    fn look_for_cell(&mut self, ctx: &mut Ctx<'_>) {
        self.choose_gnb(ctx);
        if !self.hears_gnb(ctx) {
            self.lose_cell(ctx);
            return;
        }
        self.try_again(ctx);
        self.check_area(ctx);
        self.may_have_left(ctx);
    }

    /// There is no gNB that the phone can use.
    pub(crate) fn lose_cell(&mut self, ctx: &mut Ctx<'_>) {
        if self.reach == Reach::None {
            return;
        }
        self.stop_waiting_for_room(ctx);
        self.hears_its_gnb(ctx);
        self.reach = Reach::None;
        ctx.emit(|| Event::NoCell);
    }

    /// Goes on if there was no gNB, and there is one now.
    pub(crate) fn find_cell(&mut self, ctx: &mut Ctx<'_>) {
        if self.reach == Reach::None && self.hears_gnb(ctx) {
            self.has_cell(ctx);
            self.check_area(ctx);
            self.try_again(ctx);
        }
    }

    /// The phone hears its gNB.
    pub(crate) fn has_cell(&mut self, ctx: &mut Ctx<'_>) {
        if self.reach == Reach::None {
            self.reach = Reach::Open;
            let at = self.gnb;
            ctx.emit(|| Event::CellFound { at });
        }
    }
}
