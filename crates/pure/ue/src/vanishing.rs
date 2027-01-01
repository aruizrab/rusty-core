//! A phone that is gone from one moment to the next, for example because its battery is empty.

use serde::{Deserialize, Serialize};

use rusty_core_node::NodeId;
use rusty_core_types::Guti;

use crate::{Command, Ctx, Deregistered, Downlink, Event, Known, Message, Phone, State, Uplink};

/// What a phone keeps in mind that vanished.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Vanished {
    /// Whether it was registered then, or about to be.
    was_registered: bool,
}

impl Phone {
    /// The temporary identity that it has from the network, whatever it is doing.
    #[must_use]
    pub const fn temporary_identity(&self) -> Option<Guti> {
        match &self.state {
            State::Registering(registration) => registration.guti(),
            State::Leaving(leaving) => leaving.guti(),
            State::Registered(registered) => registered.guti,
            State::Deregistered(deregistered) => deregistered.known.guti,
        }
    }

    /// Whether it is away since it vanished. It hears nothing then, and does nothing by itself.
    #[must_use]
    pub const fn has_vanished(&self) -> bool {
        self.vanished().is_some()
    }

    /// Whether it is away since it [vanished](Command::Vanish) while it was registered, or about to
    /// be.
    #[must_use]
    pub const fn has_vanished_from_network(&self) -> bool {
        matches!(
            self.vanished(),
            Some(Vanished {
                was_registered: true
            })
        )
    }

    const fn vanished(&self) -> Option<Vanished> {
        match &self.state {
            State::Deregistered(deregistered) => deregistered.vanished,
            State::Registering(_) | State::Registered(_) | State::Leaving(_) => None,
        }
    }

    /// Stops everything at once, and tells nobody.
    pub(crate) fn vanish(&mut self, keeps_keys: bool, ctx: &mut Ctx<'_>) {
        if self.has_vanished() {
            return;
        }
        ctx.emit(|| Event::Vanished);
        // Reads what the next lines forget.
        let was_registered = self.is_registered() || self.will_register(&self.state);
        self.behave(ctx);
        self.forget_wanted(ctx);
        self.stop_at_once(keeps_keys, Some(Vanished { was_registered }), ctx);
    }

    /// Ends all that the modem does, without a word. `vanished` says that it is away from now on.
    pub(crate) fn stop_at_once(
        &mut self,
        keeps_keys: bool,
        vanished: Option<Vanished>,
        ctx: &mut Ctx<'_>,
    ) {
        // Its state does not say whether it has a connection then. A gNB without one ignores it.
        let may_have_connection = self.has_misbehaved();
        self.unsent.clear();
        if let Some(own) = &mut self.traffic {
            own.forget_left();
        }
        self.pings.forget(ctx);
        self.stop_measuring(ctx);
        self.stop_resting(ctx);
        self.forget_until_switched_on(ctx);
        self.advance(ctx, |phone, state, ctx| {
            // One that left before stored its keys then. All others would store them only when they
            // leave (TS 24.501 §4.4.2.1), but not the temporary identity (§C.1).
            let has_stored_keys = matches!(state, State::Deregistered(_));
            let Known { guti, security } = phone.stop_silently(state, may_have_connection, ctx);
            State::Deregistered(Deregistered {
                known: Known {
                    guti,
                    security: security.filter(|_| keeps_keys || has_stored_keys),
                },
                vanished,
                ..Deregistered::default()
            })
        });
        self.reset_attempts(ctx);
    }

    /// Ends whatever goes on. If there is a connection, its gNB hears nothing from now on.
    fn stop_silently(
        &mut self,
        state: State,
        may_have_connection: bool,
        ctx: &mut Ctx<'_>,
    ) -> Known {
        let (has_connection, known) = match state {
            State::Deregistered(mut deregistered) => {
                deregistered.stop_waiting(ctx);
                (false, deregistered.known)
            }
            State::Registering(registration) => (true, registration.end(ctx)),
            State::Registered(registered) => (
                registered.has_radio(),
                registered.end(&mut self.retries, ctx),
            ),
            State::Leaving(leaving) => (true, leaving.end(ctx)),
        };
        // One that is only left over can be with another gNB.
        let left_over = self.forget_remainder(ctx);
        let used = (has_connection || may_have_connection).then_some(self.gnb);
        if let Some(gnb) = left_over.or(used) {
            self.attempt.drops(gnb);
            ctx.send(gnb, Message::Uplink(Uplink::Silence));
        }
        known
    }

    /// The phone does not hear this. If it is an answer, what the phone said last was still on its way
    /// when it vanished, or its gNB would not have a connection for it. So the gNB learned only then
    /// that there is a phone, and has to notice anew that it hears nothing of it. If the radio loses
    /// the answer too, the gNB never notices.
    pub(crate) fn miss(from: NodeId, downlink: &Downlink, ctx: &mut Ctx<'_>) {
        ctx.emit(|| Event::NotHeard);
        if matches!(downlink, Downlink::Nas(_) | Downlink::Arrived) {
            ctx.send(from, Message::Uplink(Uplink::Silence));
        }
    }

    /// Whoever uses the phone switches it on again, if it vanished.
    pub(crate) fn come_back(&mut self, command: &Command, ctx: &mut Ctx<'_>) {
        if !self.has_vanished() || !matches!(command, Command::Register | Command::Misbehave { .. })
        {
            return;
        }
        if let State::Deregistered(deregistered) = &mut self.state {
            deregistered.vanished = None;
        }
        ctx.emit(|| Event::CameBack);
    }
}
