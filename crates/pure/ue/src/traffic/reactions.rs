//! What an app does when its host does not answer.

use alloc::{boxed::Box, collections::VecDeque, sync::Arc};
use core::{ops::Range, time::Duration};

use rusty_core_node::{Time, TimerId};
use rusty_core_types::PduSessionId;
use serde::{Deserialize, Serialize};

use super::{Due, Line};
use crate::{
    Ctx, EachTry, Event, Misbehavior, Phone, Reach, Reaction, State, Timer, data_session::Wanted,
    unsent::What,
};

/// How many bursts can wait for an answer at once, each on its own. If there are more, the next ones only count
/// once there is room again. The oldest decides in any case. This is our choice.
const MOST_ASKED: usize = 64;

/// The bursts of a stream that wait for an answer, and what it does about one that had none.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Watch {
    /// The oldest first.
    asked: VecDeque<Asked>,
    failing: Option<Failing>,
    /// Time to look at the oldest one, or for the next step of a stream that fails. A stream has only this one
    /// for all its bursts, because nearly all of them are answered.
    timer: Option<TimerId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Asked {
    burst: u64,
    until: Time,
    /// The packets that it asked for, as its line numbers them. None as long as it was not sent.
    answer: Range<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Failing {
    /// The one that was not answered.
    burst: u64,
    /// How often the app has sent that again.
    tries: u32,
    /// How long it waits before the next time, without what is random.
    wait: Duration,
    next: Next,
    /// The data session, as long as the app has made it go away and it is not back. Then the stream has not ended,
    /// and the burst goes out when the session is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    away: Option<Box<Wanted>>,
}

/// What comes when the timer goes off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Next {
    Try,
    /// The same, but the network told the phone to wait for longer. It comes as soon as that is over.
    TryWhenAllowed,
    /// Then the last try had no answer.
    GiveUpTry,
    /// It goes on as if nothing had happened.
    GoOn,
}

impl Watch {
    /// A packet with this number arrived. Returns whether the stream was failing until now.
    pub(super) fn is_answered(&mut self, number: u64) -> bool {
        if self.failing.is_some() {
            return true;
        }
        let asked = self.asked.iter();
        let place = asked
            .take_while(|asked| asked.answer.start <= number)
            .position(|asked| asked.answer.contains(&number));
        if let Some(place) = place {
            self.asked.remove(place);
        }
        false
    }

    /// A burst went out, and asked for these packets.
    pub(super) fn is_sent(&mut self, burst: u64, answer: Range<u64>) {
        let mut asked = self.asked.iter_mut().rev();
        if let Some(asked) = asked.find(|asked| asked.burst == burst) {
            asked.answer = answer;
        }
    }

    fn ask(&mut self, burst: u64, within: Duration, ctx: &mut Ctx<'_>) -> bool {
        if self.asked.len() >= MOST_ASKED {
            return false;
        }
        self.asked.push_back(Asked {
            burst,
            until: ctx.now().after(within),
            answer: 0..0,
        });
        self.timer.is_none()
    }
}

impl Line {
    /// Whether the app itself made the data session go away that the stream uses.
    pub(super) fn is_away(&self) -> bool {
        let failing = self.watch.as_ref().and_then(|watch| watch.failing.as_ref());
        failing.is_some_and(|failing| failing.away.is_some())
    }

    /// The app does not wait for any answer any more.
    pub(super) fn forget_asked(&mut self, ctx: &mut Ctx<'_>) {
        let watch = self.watch.take();
        if let Some(timer) = watch.and_then(|watch| watch.timer) {
            ctx.cancel_timer(timer);
        }
    }
}

impl Reaction {
    /// A wait that is this long at most.
    fn draw(&self, wait: Duration, ctx: &mut Ctx<'_>) -> Duration {
        let most = u64::try_from(wait.as_nanos()).unwrap_or(u64::MAX);
        let random = most / 100 * u64::from(self.random_percent.min(100));
        let less = ctx.random_below(random.saturating_add(1));
        Duration::from_nanos(most - less)
    }

    /// The longest wait after this one.
    fn next_wait(&self, wait: Duration) -> Duration {
        let wait = wait.saturating_mul(self.grows_by_percent) / 100;
        wait.min(self.longest_wait)
    }
}

impl Phone {
    /// The app expects an answer to this burst from now on.
    pub(super) fn expect_answer(&mut self, stream: u8, burst: u64, ctx: &mut Ctx<'_>) {
        let Some((reaction, line)) = self.reaction(stream) else {
            return;
        };
        let watch = line.watch.get_or_insert_with(Box::default);
        if watch.ask(burst, reaction.answer_within, ctx) {
            let timer = ctx.set_timer(reaction.answer_within, Timer::Answer(stream));
            watch.timer = Some(timer);
        }
    }

    /// What a stream that is shown does without an answer, and its line.
    fn reaction(&mut self, stream: u8) -> Option<(Arc<Reaction>, &mut Line)> {
        let own = self.traffic.as_mut()?;
        let (app, progress) = own.layer().get(stream)?;
        let (reaction, line) = (app.on_failure.clone()?, progress.line);
        Some((reaction, own.lines.get_mut(usize::from(line))?))
    }

    /// Looks whether the answer that the stream has waited for the longest is there, or does the next step of a
    /// stream that fails.
    pub(crate) fn look_for_answer(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let Some((reaction, line)) = self.reaction(stream) else {
            return;
        };
        let Some(watch) = &mut line.watch else { return };
        watch.timer = None;
        let Some(failing) = watch.failing.take() else {
            let Some(oldest) = watch.asked.front() else {
                return;
            };
            if ctx.now() < oldest.until {
                let wait = oldest.until.since(ctx.now());
                watch.timer = Some(ctx.set_timer(wait, Timer::Answer(stream)));
                return;
            }
            let failing = Failing {
                burst: oldest.burst,
                tries: 0,
                wait: reaction.first_wait,
                next: Next::Try,
                away: None,
            };
            return self.wait_for_try(stream, &reaction, failing, ctx);
        };
        match failing.next {
            Next::Try | Next::TryWhenAllowed => {
                self.try_for_answer(stream, &reaction, failing, ctx);
            }
            Next::GiveUpTry => self.wait_for_try(stream, &reaction, failing, ctx),
            Next::GoOn => {
                line.watch = None;
                self.go_on_by_itself(stream, ctx);
            }
        }
    }

    /// The last burst had no answer. Nothing more is sent until the next try, or for longer if there were enough.
    fn wait_for_try(
        &mut self,
        stream: u8,
        reaction: &Reaction,
        failing: Failing,
        ctx: &mut Ctx<'_>,
    ) {
        self.drop_waiting(stream);
        let Some(own) = &mut self.traffic else { return };
        if let Some(progress) = own.progress(stream)
            && let Some(next) = progress.next.take()
        {
            ctx.cancel_timer(next);
        }
        let Some((app, _)) = own.layer().get(stream) else {
            return;
        };
        let (session, name) = (app.session, Arc::clone(&app.name));
        let tries = failing.tries;
        let gives_up = reaction.tries.is_some_and(|most| failing.tries >= most);
        let (after, failing) = if gives_up {
            let next = Next::GoOn;
            (reaction.rest_for, Failing { next, ..failing })
        } else {
            let after = reaction.draw(failing.wait, ctx);
            let wait = reaction.next_wait(failing.wait);
            let next = Next::Try;
            (
                after,
                Failing {
                    wait,
                    next,
                    ..failing
                },
            )
        };
        ctx.emit(|| Event::NoAnswer {
            session,
            stream: name,
            tries,
            after,
            gives_up,
        });
        self.keep_failing(stream, failing, Some(after), ctx);
    }

    /// Does what the reaction says to get an answer to the burst that had none.
    fn try_for_answer(
        &mut self,
        stream: u8,
        reaction: &Reaction,
        failing: Failing,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(own) = &self.traffic else { return };
        let Some((app, _)) = own.layer().get(stream) else {
            return;
        };
        let session = app.session;
        if ctx.now() >= own.layer().traffic.until {
            return;
        }
        let wanted = failing.away.clone().or_else(|| match &self.state {
            State::Registered(registered) => registered.sessions.wanted(session).map(Box::new),
            State::Deregistered(_) | State::Registering(_) | State::Leaving(_) => None,
        });
        let Some(wanted) = wanted else { return };
        if failing.away.is_none() && self.is_closed_by_others(session) {
            return self.keep_failing(stream, failing, Some(reaction.answer_within), ctx);
        }
        if self.is_told_to_wait(reaction.each_try, &wanted, ctx.now()) {
            if !reaction.ignores_waits {
                return self.wait_until_allowed(stream, failing, &wanted, ctx);
            }
            ctx.emit(|| Event::Misbehaves(Misbehavior::IgnoreWait));
            self.stop_waiting_for_core(ctx);
            self.stop_waiting_for_room(ctx);
            self.waits.ignore(wanted.dnn.as_ref());
        }
        if reaction.each_try == EachTry::RestartModem {
            ctx.emit(|| Event::Misbehaves(Misbehavior::RestartModem));
        }
        let goes_away = reaction.each_try != EachTry::SendAgain;
        let failing = Failing {
            tries: failing.tries.saturating_add(1),
            next: Next::GiveUpTry,
            away: goes_away.then(|| wanted.clone()),
            ..failing
        };
        self.drop_waiting(stream);
        let burst = failing.burst;
        self.keep_failing(stream, failing, Some(reaction.answer_within), ctx);
        match reaction.each_try {
            EachTry::SendAgain => self.repeat_burst(stream, burst, ctx),
            EachTry::ReopenSession => self.reopen(*wanted, ctx),
            EachTry::RestartModem => self.restart_modem(*wanted, ctx),
        }
    }

    /// Whether the phone is closing the data session, but not because an app opens it again. Then nobody wants it back, and
    /// the stream ends with it.
    fn is_closed_by_others(&self, session: PduSessionId) -> bool {
        let State::Registered(registered) = &self.state else {
            return false;
        };
        let own = self.traffic.as_ref();
        let is_taken = own.is_some_and(|own| own.taken.contains(&session));
        !is_taken && (registered.will_close(session) || registered.sessions.is_closing(session))
    }

    /// Remembers what a stream is doing that fails, and sets its timer.
    fn keep_failing(
        &mut self,
        stream: u8,
        failing: Failing,
        after: Option<Duration>,
        ctx: &mut Ctx<'_>,
    ) {
        let Some((_, line)) = self.reaction(stream) else {
            return;
        };
        let needs_look = failing.away.is_some() || failing.next == Next::TryWhenAllowed;
        let watch = line.watch.get_or_insert_with(Box::default);
        watch.asked.clear();
        watch.failing = Some(failing);
        watch.timer = after.map(|after| ctx.set_timer(after, Timer::Answer(stream)));
        if let Some(own) = &mut self.traffic {
            own.reacts |= needs_look;
        }
    }

    /// Whether the network told the phone not to ask yet for what this try needs (TS 24.501 §5.3.9 and §6.4.1.4, TS
    /// 38.331 §5.3.15).
    fn is_told_to_wait(&self, each_try: EachTry, wanted: &Wanted, now: Time) -> bool {
        let has_to_connect = each_try == EachTry::RestartModem || !self.has_radio();
        let is_barred = self.core_is_busy.is_some() || matches!(self.reach, Reach::Full(_));
        let has_to_ask = each_try != EachTry::SendAgain;
        let is_forbidden = match self.waits.end(wanted.dnn.as_ref(), now) {
            Some(end) => now < end,
            // What counts until the phone is switched off ends with a restart.
            None => each_try != EachTry::RestartModem,
        };
        has_to_connect && is_barred || has_to_ask && is_forbidden
    }

    fn wait_until_allowed(
        &mut self,
        stream: u8,
        failing: Failing,
        wanted: &Wanted,
        ctx: &mut Ctx<'_>,
    ) {
        let now = ctx.now();
        let end = self.waits.end(wanted.dnn.as_ref(), now);
        // The other waits have a timer of their own.
        let after = end.map(|end| end.since(now));
        let failing = Failing {
            next: Next::TryWhenAllowed,
            ..failing
        };
        let after = after.filter(|after| *after > Duration::ZERO);
        self.keep_failing(stream, failing, after, ctx);
    }

    /// Sends the burst again that had no answer.
    fn repeat_burst(&mut self, stream: u8, burst: u64, ctx: &mut Ctx<'_>) {
        let Some(own) = &self.traffic else { return };
        let layer = own.layer();
        let Some((app, _)) = layer.get(stream) else {
            return;
        };
        if ctx.now() >= layer.traffic.until {
            return;
        }
        let (session, shown) = (app.session, own.shown);
        let due = Due::Burst {
            shown,
            stream,
            burst,
        };
        self.send_in(session, What::Traffic(due), ctx);
    }

    /// Goes on with what the apps do about a failure, if that had to wait for the network.
    pub(crate) fn follow_reactions(&mut self, ctx: &mut Ctx<'_>) {
        let Some(own) = self.traffic.as_mut().filter(|own| own.reacts) else {
            return;
        };
        own.reacts = false;
        self.open_closed(ctx);
        self.close_unwanted(ctx);
        let streams = self.traffic.as_ref();
        let streams = streams.map_or(0, |own| own.layer().progress.len());
        for (stream, _) in (0..=u8::MAX).zip(0..streams) {
            self.follow_reaction(stream, ctx);
        }
    }

    fn follow_reaction(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let Some((app, progress)) = own.layer().get(stream) else {
            return;
        };
        let (session, line) = (app.session, usize::from(progress.line));
        let reaction = app.on_failure.clone();
        let watch = own.lines.get_mut(line).and_then(|it| it.watch.as_mut());
        let Some(watch) = watch else { return };
        let Some(failing) = &mut watch.failing else {
            return;
        };
        let is_back = matches!(&self.state, State::Registered(registered)
            if !registered.will_close(session)
                && registered.sessions.open().any(|(open, _)| open == session));
        if failing.away.is_some() && is_back {
            failing.away = None;
            let burst = failing.burst;
            if failing.next != Next::GoOn {
                self.repeat_burst(stream, burst, ctx);
            }
            return;
        }
        if failing.next != Next::TryWhenAllowed {
            own.reacts |= failing.away.is_some();
            return;
        }
        own.reacts = true;
        // Without its timer, this is the only one that looks.
        let failing = failing.clone();
        let wanted = failing.away.clone().map(|away| *away);
        let wanted = wanted.or_else(|| match &self.state {
            State::Registered(registered) => registered.sessions.wanted(session),
            State::Deregistered(_) | State::Registering(_) | State::Leaving(_) => None,
        });
        let (Some(wanted), Some(reaction)) = (wanted, reaction) else {
            return;
        };
        if self.is_told_to_wait(reaction.each_try, &wanted, ctx.now()) {
            return;
        }
        let (_, line) = self.reaction(stream).expect("it is shown");
        line.forget_asked(ctx);
        self.try_for_answer(stream, &reaction, failing, ctx);
    }

    /// Closes a data session, and opens it again after that. If it is not open, it only opens it.
    fn reopen(&mut self, wanted: Wanted, ctx: &mut Ctx<'_>) {
        let session = wanted.session;
        self.retries.withdraw(session, ctx);
        if let Some(own) = &mut self.traffic {
            own.reopening.retain(|other| other.session != session);
            own.reopening.push(wanted);
            own.reacts = true;
            if !own.taken.contains(&session) {
                own.taken.push(session);
            }
        }
        self.advance(ctx, |phone, state, ctx| match state {
            State::Registered(mut registered) if !registered.will_close(session) => {
                if registered.sessions.open().any(|(open, _)| open == session) {
                    phone.close_session(&mut registered, session, ctx);
                    // If it ends in another way, the phone still wants it.
                    registered.sessions.want_again(session);
                }
                phone.stay(registered, ctx)
            }
            state => state,
        });
        self.open_closed(ctx);
    }

    /// Opens the sessions again that an app has closed, as soon as they are.
    fn open_closed(&mut self, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        for wanted in core::mem::take(&mut own.reopening) {
            let session = wanted.session;
            let (is_closing, is_there) = match &self.state {
                State::Registered(registered) => (
                    registered.sessions.is_closing(session) || registered.will_close(session),
                    registered.sessions.has(session) || registered.will_open(session),
                ),
                State::Deregistered(_) | State::Registering(_) | State::Leaving(_) => {
                    let mut others = self.wanted.iter();
                    (false, others.any(|other| other.session == session))
                }
            };
            if is_closing {
                if let Some(own) = &mut self.traffic {
                    own.reopening.push(wanted);
                    own.reacts = true;
                }
                continue;
            }
            if is_there {
                continue;
            }
            self.retries.withdraw(session, ctx);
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

    /// The timeline closes a data session that an app is just closing or opening again. Returns whether it is, because then
    /// it can't be closed yet, and the timeline can't know that.
    pub(crate) fn closes_once_open(&mut self, session: PduSessionId) -> bool {
        let State::Registered(registered) = &mut self.state else {
            return false;
        };
        let Some(own) = &mut self.traffic else {
            return false;
        };
        let will_close = registered.will_close(session);
        let sessions = &mut registered.sessions;
        let is_open = sessions.open().any(|(open, _)| open == session);
        if !own.taken.contains(&session) || !sessions.has(session) || is_open && !will_close {
            return false;
        }
        let is_closing = will_close || sessions.is_closing(session);
        sessions.stop_wanting(Some(session));
        if !is_closing {
            own.unwanted.push(session);
            own.reacts = true;
        }
        true
    }

    /// Closes the sessions that the timeline wanted to close while an app opened them.
    fn close_unwanted(&mut self, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        for session in core::mem::take(&mut own.unwanted) {
            let State::Registered(registered) = &self.state else {
                return;
            };
            if registered.sessions.open().any(|(open, _)| open == session) {
                self.advance(ctx, |phone, state, ctx| match state {
                    State::Registered(mut registered) => {
                        phone.close_session(&mut registered, session, ctx);
                        phone.stay(registered, ctx)
                    }
                    state => state,
                });
            } else if registered.sessions.has(session)
                && let Some(own) = &mut self.traffic
            {
                own.unwanted.push(session);
                own.reacts = true;
            }
        }
    }

    /// Everything that the modem does ends without a word. Then it registers, and opens the data sessions that the
    /// phone had or wanted, this one at any rate.
    fn restart_modem(&mut self, wanted: Wanted, ctx: &mut Ctx<'_>) {
        let mut others = core::mem::take(&mut self.wanted);
        if let Some(own) = &mut self.traffic {
            others.append(&mut own.reopening);
        }
        others.push(wanted);
        self.stop_at_once(false, None, ctx);
        self.register_anew(ctx);
        self.open_all_once_registered(ctx);
        for other in others {
            if !self.wanted.iter().any(|it| it.session == other.session) {
                self.wanted.push(other);
            }
        }
        if let Some(own) = &mut self.traffic {
            own.taken = self.wanted.iter().map(|wanted| wanted.session).collect();
        }
    }

    /// The timeline decides about this data session, or about all. Apps do nothing for it any more.
    pub(crate) fn stop_reacting(&mut self, session: Option<PduSessionId>, ctx: &mut Ctx<'_>) {
        let Some(own) = self.traffic.as_mut().filter(|own| own.reacts) else {
            return;
        };
        let is_meant = |other: PduSessionId| session.is_none_or(|session| session == other);
        own.reopening.retain(|wanted| !is_meant(wanted.session));
        own.unwanted.retain(|other| !is_meant(*other));
        let lines = own.lines.iter_mut();
        for line in lines.filter(|line| is_meant(line.session) && line.is_away()) {
            line.forget_asked(ctx);
        }
    }

    /// Starts a stream whose session is open now. `taken` are those that an app made go away.
    pub(super) fn start_again(&mut self, stream: u8, taken: &[PduSessionId], ctx: &mut Ctx<'_>) {
        let own = self.traffic.as_ref();
        let app = own.and_then(|own| own.layer().get(stream));
        if app.is_some_and(|(app, _)| taken.contains(&app.session)) {
            self.go_on_by_itself(stream, ctx);
        } else {
            self.go_on(stream, ctx);
        }
    }

    /// Goes on with a stream as planned. What it sends from then on is no part of the failure.
    fn go_on_by_itself(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let progress = self.traffic.as_mut().and_then(|own| own.progress(stream));
        let Some(progress) = progress.filter(|progress| progress.runs) else {
            return;
        };
        if let Some(before) = progress.next.take() {
            ctx.cancel_timer(before);
        }
        progress.next = Some(ctx.set_own_timer(Duration::ZERO, Timer::GoOn(stream)));
    }

    /// The host of a stream that was failing answers, and the stream goes on.
    pub(super) fn answers_again(&mut self, line: u8, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let layer = own.layer();
        let of_line = |place: &usize| {
            let progress = layer.progress.get(*place);
            progress.is_some_and(|progress| progress.line == line)
        };
        let Some(place) = (0..layer.progress.len()).find(of_line) else {
            return;
        };
        let Some(app) = layer.traffic.apps.get(place) else {
            return;
        };
        let (session, stream) = (app.session, Arc::clone(&app.name));
        ctx.emit(|| Event::AnswersAgain { session, stream });
        if let Some(line) = own.lines.get_mut(usize::from(line)) {
            line.forget_asked(ctx);
        }
        if let Ok(stream) = u8::try_from(place) {
            self.go_on_by_itself(stream, ctx);
        }
    }

    /// Forgets the bursts of a stream that wait for a connection.
    fn drop_waiting(&mut self, stream: u8) {
        self.unsent.retain_mut(|unsent| {
            !matches!(unsent.traffic(), Some(Due::Burst { stream: its, .. }) if *its == stream)
        });
    }
}
