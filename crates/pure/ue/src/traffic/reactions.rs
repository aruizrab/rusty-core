//! What an app does when its host does not answer.

use alloc::{boxed::Box, collections::VecDeque, sync::Arc};
use core::{ops::Range, time::Duration};

use rusty_core_node::{Time, TimerId};
use serde::{Deserialize, Serialize};

use super::{Due, Line};
use crate::{Ctx, Event, Phone, Reaction, Timer, unsent::What};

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

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Failing {
    /// The one that was not answered.
    burst: u64,
    /// How often the app has sent that again.
    tries: u32,
    /// How long it waits before the next time, without what is random.
    wait: Duration,
    next: Next,
}

/// What comes when the timer goes off.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Next {
    Try,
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
        match watch.failing {
            None => {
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
                };
                self.wait_for_try(stream, &reaction, failing, ctx);
            }
            Some(failing) => match failing.next {
                Next::Try => self.repeat_burst(stream, &reaction, failing, ctx),
                Next::GiveUpTry => self.wait_for_try(stream, &reaction, failing, ctx),
                Next::GoOn => {
                    line.watch = None;
                    self.go_on(stream, ctx);
                }
            },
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
        let Some((app, progress)) = own.layer().get(stream) else {
            return;
        };
        let (session, name) = (app.session, Arc::clone(&app.name));
        let line = usize::from(progress.line);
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
            tries: failing.tries,
            after,
            gives_up,
        });
        if let Some(line) = own.lines.get_mut(line) {
            let watch = line.watch.get_or_insert_with(Box::default);
            watch.asked.clear();
            watch.failing = Some(failing);
            watch.timer = Some(ctx.set_timer(after, Timer::Answer(stream)));
        }
    }

    /// Sends the burst again that had no answer.
    fn repeat_burst(
        &mut self,
        stream: u8,
        reaction: &Reaction,
        failing: Failing,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(own) = &mut self.traffic else { return };
        let (shown, until) = (own.shown, own.layer().traffic.until);
        let Some((app, progress)) = own.layer().get(stream) else {
            return;
        };
        let (session, line) = (app.session, usize::from(progress.line));
        if ctx.now() >= until {
            return;
        }
        let Some(watch) = own.lines.get_mut(line).and_then(|it| it.watch.as_mut()) else {
            return;
        };
        watch.failing = Some(Failing {
            tries: failing.tries.saturating_add(1),
            next: Next::GiveUpTry,
            ..failing
        });
        watch.timer = Some(ctx.set_timer(reaction.answer_within, Timer::Answer(stream)));
        self.drop_waiting(stream);
        let burst = failing.burst;
        let due = Due::Burst {
            shown,
            stream,
            burst,
        };
        self.send_in(session, What::Traffic(due), ctx);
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
            self.go_on(stream, ctx);
        }
    }

    /// Forgets the bursts of a stream that wait for a connection.
    fn drop_waiting(&mut self, stream: u8) {
        self.unsent.retain_mut(|unsent| {
            !matches!(unsent.traffic(), Some(Due::Burst { stream: its, .. }) if *its == stream)
        });
    }
}
