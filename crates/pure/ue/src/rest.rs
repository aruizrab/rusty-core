//! A phone that rests: 5GMM-CONNECTED mode with RRC inactive indication (TS 24.501 §5.3.1.4). Its gNB
//! lets it go of the radio while it is quiet. For the core it is still connected, and its data sessions
//! keep their user plane.
//!
//! As soon as the phone has something to send or its gNB calls it, it asks to come back. What it has to
//! say waits until it may. If the gNB does not know it, the phone goes on like one without a connection.

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{ngap::ChainingCount, rrc::InactiveRnti};
use rusty_core_node::{NodeId, TimerId};
use serde::{Deserialize, Serialize};

use crate::{
    Ctx, Downlink, Event, Failure, Message, Phone, Reach, Registered, ResumeCause, State, Timer,
    Uplink, unsent::Unsent,
};

/// T319: how long a gNB may take to answer (TS 38.331 §7.1.1). Our gNB would say so in what it broadcasts,
/// and 2 s is the longest that it can (`ue-TimersAndConstants`).
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Resting {
    /// With which the phone comes back.
    identity: InactiveRnti,
    /// The gNB that let it rest.
    last: NodeId,
    /// The other ones to which it can go without a word.
    neighbors: Vec<NodeId>,
    /// From which key it makes the one for any of these.
    chaining_count: ChainingCount,
    /// Whether the phone has asked to come back.
    is_resuming: bool,
    /// T319 if it has, otherwise T380.
    timer: TimerId,
    /// What it has to say to the core.
    held: Vec<Uplink>,
}

/// What the gNB says when it lets the phone rest, see [`Downlink::Rest`].
struct Rest {
    identity: InactiveRnti,
    update_every: Duration,
    neighbors: Vec<NodeId>,
    chaining_count: ChainingCount,
}

/// Why a phone that rested cannot come back.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lost {
    /// The gNB does not know it (a fallback indication in TS 24.501 §5.3.1.4).
    Unknown,
    /// The gNB does not answer, or ends the connection.
    Failed,
}

impl Phone {
    /// Whether the phone rests, also if it has asked to come back.
    pub(crate) const fn is_resting(&self) -> bool {
        self.resting.is_some()
    }

    /// Whether the phone rests and has not asked to come back.
    pub(crate) fn rests_quietly(&self) -> bool {
        self.resting.as_ref().is_some_and(|it| !it.is_resuming)
    }

    /// The phone does not come back. What it had to say is lost.
    pub(crate) fn stop_resting(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(resting) = self.resting.take() {
            ctx.cancel_timer(resting.timer);
        }
    }

    /// The gNB lets the phone rest, or go on doing so.
    fn rest(&mut self, rest: Rest, ctx: &mut Ctx<'_>) {
        let before = self.resting.take();
        if let Some(before) = &before {
            ctx.cancel_timer(before.timer);
            self.take_key_after_rest(before.last, before.chaining_count);
        } else if self.waits_for_release() {
            // The phone has no more use for this connection.
            return self.not_released(ctx);
        } else if self.has_radio() {
            self.forget_second(ctx);
            ctx.emit(|| Event::Rests);
        } else {
            let from = self.gnb;
            return ctx.emit(|| Event::Unexpected { from });
        }
        let resting = Resting {
            identity: rest.identity,
            last: self.gnb,
            neighbors: rest.neighbors,
            chaining_count: rest.chaining_count,
            is_resuming: false,
            timer: ctx.set_timer(rest.update_every, Timer::RestUpdate),
            held: before.map_or_default(|before| before.held),
        };
        let has_something_to_say = !resting.held.is_empty() || self.waits_for_answer();
        self.resting = Some(Box::new(resting));
        // TS 24.501 §5.3.1.4, NOTE 1.
        if has_something_to_say {
            self.resume(ResumeCause::Signaling, ctx);
        } else if !self.unsent.is_empty() {
            self.resume(ResumeCause::Data, ctx);
        }
    }

    /// Whether the core has not answered yet what the phone asked for.
    fn waits_for_answer(&self) -> bool {
        match &self.state {
            State::Registered(registered) => {
                registered.is_asking()
                    || registered.is_updating()
                    || registered.sessions.wait_for_answer()
            }
            State::Registering(_) | State::Leaving(_) => true,
            State::Deregistered(_) => false,
        }
    }

    /// Asks the gNB to let the phone come back (TS 38.331 §5.3.13.2), unless it has done so already. One
    /// that has moved asks where it is now.
    pub(crate) fn resume(&mut self, cause: ResumeCause, ctx: &mut Ctx<'_>) {
        if !self.rests_quietly() {
            return;
        }
        self.choose_gnb(ctx);
        let is_heard = self.hears_gnb(ctx);
        if !is_heard {
            self.lose_cell(ctx);
        }
        let known = self.resting.as_ref().map(|it| (it.last, it.identity));
        let code = known.and_then(|(last, identity)| self.proof_of_rest(last, identity));
        if let Some(resting) = &mut self.resting {
            ctx.cancel_timer(resting.timer);
            resting.timer = ctx.set_timer(ANSWER_TIMEOUT, Timer::Resume);
            resting.is_resuming = true;
            let resume = Uplink::Resume {
                identity: resting.identity,
                cause,
                code,
            };
            // Without a gNB, nobody answers.
            if is_heard {
                ctx.send(self.gnb, Message::Uplink(resume));
            }
        }
    }

    /// Keeps a message to the core until the phone has come back. Returns the message if it does not rest.
    pub(crate) fn hold_while_resting(
        &mut self,
        uplink: Uplink,
        ctx: &mut Ctx<'_>,
    ) -> Option<Uplink> {
        let Some(resting) = &mut self.resting else {
            return Some(uplink);
        };
        resting.held.push(uplink);
        self.resume(ResumeCause::Signaling, ctx);
        None
    }

    /// Does what the gNB says if it is about resting. A phone that rests hears nothing else. Returns the
    /// message if it does not rest.
    pub(crate) fn hear_while_resting(
        &mut self,
        downlink: Downlink,
        ctx: &mut Ctx<'_>,
    ) -> Option<Downlink> {
        let from = self.gnb;
        let known = self.resting.as_ref();
        let known = known.map(|it| (it.identity, it.is_resuming));
        match (downlink, known) {
            (
                Downlink::Rest {
                    identity,
                    update_every,
                    neighbors,
                    chaining_count,
                },
                None | Some((_, true)),
            ) => {
                let rest = Rest {
                    identity,
                    update_every,
                    neighbors,
                    chaining_count,
                };
                self.rest(rest, ctx);
            }
            // It may just have come back by itself, or is coming anyway.
            (Downlink::CallResting(_), None) | (Downlink::Page(_), Some((_, true))) => {}
            // Its gNB is too weak for the phone to hear the call.
            (Downlink::CallResting(_), Some((_, false))) if self.reach == Reach::None => {}
            (Downlink::CallResting(called), Some((identity, _))) if called == identity => {
                self.resume(ResumeCause::Called, ctx);
            }
            (Downlink::Resumed, Some((_, true))) => self.resumed(ctx),
            (Downlink::CannotResume, Some((_, true))) => self.lose_rest(Lost::Unknown, ctx),
            (
                Downlink::Release | Downlink::Reject { .. } | Downlink::NoConnection,
                Some((_, true)),
            )
            // What the phone sent just before it rested came too late, and its gNB let it go.
            | (Downlink::NoConnection, Some((_, false))) => self.lose_rest(Lost::Failed, ctx),
            (page @ Downlink::Page(_), Some((_, false))) => return Some(page),
            (Downlink::Resumed | Downlink::CannotResume, None) | (_, Some(_)) => {
                ctx.emit(|| Event::Unexpected { from });
            }
            (other, None) => return Some(other),
        }
        None
    }

    /// The gNB has let the phone come back, which now says and sends what it could not.
    fn resumed(&mut self, ctx: &mut Ctx<'_>) {
        let Some(resting) = self.resting.take() else {
            return;
        };
        ctx.cancel_timer(resting.timer);
        self.take_key_after_rest(resting.last, resting.chaining_count);
        ctx.emit(|| Event::Resumed);
        for uplink in resting.held {
            self.send_signaling(uplink, ctx);
        }
        // The gNB may have lost the user plane of some before the phone rested.
        let waiting: Vec<_> = self.unsent.iter().map(Unsent::session).collect();
        self.advance(ctx, |phone, state, ctx| match state {
            State::Registered(mut registered) => {
                for session in waiting {
                    if registered.sessions.lacks_user_plane(session) {
                        phone.wants_to_send(&mut registered, session, ctx);
                    }
                }
                phone.stay(registered, ctx)
            }
            state => state,
        });
    }

    /// T319 expired.
    pub(crate) fn not_resumed(&mut self, ctx: &mut Ctx<'_>) {
        self.attempt.drops(self.gnb);
        self.lose_rest(Lost::Failed, ctx);
    }

    /// The phone cannot come back, so it has no connection any more. It goes on with what it was about to do, or
    /// tells the core that it is still there (TS 24.501 §5.3.1.4).
    fn lose_rest(&mut self, why: Lost, ctx: &mut Ctx<'_>) {
        let had_something_to_say = self.resting.as_ref().is_some_and(|it| !it.held.is_empty());
        self.stop_resting(ctx);
        ctx.emit(|| Event::NotResumed);
        let wants_to_send: Vec<_> = self.unsent.iter().map(Unsent::session).collect();
        self.advance(ctx, |phone, state, ctx| match state {
            State::Registering(registration) => {
                phone.fail(registration, Failure::ConnectionLost, ctx)
            }
            State::Registered(registered) => {
                let was_asking = registered.is_asking();
                let had_user_plane: Vec<_> = registered.sessions.with_user_plane().collect();
                let mut registered = phone.become_idle(registered, ctx);
                if why == Lost::Failed {
                    // Case f of §5.5.1.3.2, before anything else.
                    registered.is_outdated = true;
                    registered.needs_update();
                }
                let has_more = had_something_to_say || was_asking || !wants_to_send.is_empty();
                let needed = if has_more { had_user_plane } else { Vec::new() };
                for session in needed.into_iter().chain(wants_to_send) {
                    phone.wants_to_send(&mut registered, session, ctx);
                }
                if !registered.wants_service() {
                    // Case o.
                    registered.needs_update();
                }
                phone.stay(registered, ctx)
            }
            State::Leaving(leaving) => phone.connect_to_leave(leaving.end(ctx), false, ctx),
            // It is switched off, and only waits for the end of its connection.
            State::Deregistered(deregistered) => phone.say_goodbye_again(deregistered, ctx),
        });
    }

    /// The phone has no connection any more, but still wants what it asked for.
    fn become_idle(&mut self, mut registered: Registered, ctx: &mut Ctx<'_>) -> Registered {
        registered.postpone_service(ctx);
        registered.postpone_update(ctx);
        self.disconnected(registered, ctx)
    }

    /// The core looks for the phone, which rests. So the core does not take it for connected any more
    /// (TS 24.501 §5.3.1.4).
    pub(crate) fn give_up_rest(&mut self, registered: Registered, ctx: &mut Ctx<'_>) -> Registered {
        self.stop_resting(ctx);
        self.become_idle(registered, ctx)
    }

    /// The phone wants to send something in this session, which can carry packets as soon as the phone has come
    /// back. Returns whether the phone rests.
    pub(crate) fn resumes_to_send(&mut self, ctx: &mut Ctx<'_>) -> bool {
        self.resume(ResumeCause::Data, ctx);
        self.is_resting()
    }

    /// A phone that rests has measured. If the gNB that it hears best now cannot call it, it says there that it has
    /// come (TS 38.300 §9.2.2.5).
    pub(crate) fn may_have_left(&mut self, ctx: &mut Ctx<'_>) {
        let resting = self.resting.as_ref();
        if resting.is_some_and(|it| it.last != self.gnb && !it.neighbors.contains(&self.gnb)) {
            self.resume(ResumeCause::Update, ctx);
        }
    }

    /// Has the gNB know that the phone rests there if another one let it rest. That one knows it anyway, and one
    /// that is off hears nothing.
    pub(crate) fn listen_for_call(&mut self, ctx: &mut Ctx<'_>) {
        let resting = self.resting.as_ref().filter(|it| !it.is_resuming);
        let elsewhere = resting.filter(|it| it.last != self.gnb && !ctx.is_off(self.gnb));
        let wanted = elsewhere.map(|it| (self.gnb, it.identity));
        // Only a phone that moves can be somewhere else.
        let Some(moving) = self.moving.as_mut() else {
            return;
        };
        if wanted == moving.listening_for_call {
            return;
        }
        if let Some((gnb, identity)) = moving.listening_for_call
            && !ctx.is_off(gnb)
        {
            ctx.send(gnb, Message::Uplink(Uplink::StopListeningForCall(identity)));
        }
        if let Some((gnb, identity)) = wanted {
            ctx.send(gnb, Message::Uplink(Uplink::ListenForCall(identity)));
        }
        moving.listening_for_call = wanted;
    }
}
