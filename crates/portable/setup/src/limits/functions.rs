//! The core functions, which need time for messages.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    time::Duration,
};

use rusty_core_codec::traffic::Amount;
use rusty_core_limits::{Busy, Server};
use rusty_core_node::{EventId, HideKeys, NodeId, Time};
use rusty_core_sim::{Carried, Report, Reports};
use serde::{Deserialize, Serialize};

use super::{
    FunctionLimits, Limit, LimitEvent, UNLIMITED, UserPlaneLimits,
    changes::Changes,
    fullness::{self, Fullness, Where},
    links,
    load::Load,
    pipe::Pipe,
};
use crate::{AMF, Event, Message, core::SMF};

/// The functions that need time, and what waits in them.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Functions {
    usual: BTreeMap<NodeId, FunctionLimits>,
    /// How long they are busy with a message, if only some of the phones of a real place are there.
    busy: Busy,
    /// What holds now for those that have limits, or had some because of a step.
    now: BTreeMap<NodeId, FunctionLimits>,
    /// Those that had something to do.
    used: BTreeMap<NodeId, Function>,
    /// When which of them has to act next.
    wakes: BTreeSet<(Time, NodeId)>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Function {
    messages: Option<Messages>,
    /// Only a UPF has it.
    user_plane: Option<Pipe>,
    /// Its entry in the wakes.
    wake: Option<Time>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Messages {
    server: Server<Carried<Message>>,
    fullness: Fullness,
    /// After how long something that waits makes it full.
    full_after: Duration,
    /// When a step let everything go on, until that is said.
    freed: Option<Time>,
    /// What the function has to be told about this, and since when.
    news: Option<(Time, News)>,
}

/// Whether a function gets more messages than it can handle, and the event that says so.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct News {
    is_overloaded: bool,
    cause: EventId,
}

impl Functions {
    pub(super) fn new(usual: &BTreeMap<NodeId, FunctionLimits>, busy: Busy) -> Self {
        Self {
            usual: usual.clone(),
            now: usual.clone(),
            busy,
            ..Self::default()
        }
    }

    /// A message has reached a node. The answer is the message if the node handles it at once.
    pub(super) fn arrive(
        &mut self,
        now: Time,
        full_after: Duration,
        carried: Carried<Message>,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        let node = carried.to;
        let Some(limits) = self.now.get(&node) else {
            return Some(carried);
        };
        // Commands of a scenario are no messages of the network.
        if links::kind(&carried.message).is_none() {
            return Some(carried);
        }
        let function = self.used.entry(node).or_default();
        if is_user_plane(&carried.message) {
            let has_limit = limits.user_plane.is_limited();
            if !has_limit && function.user_plane.as_ref().is_none_or(Pipe::is_empty) {
                function.user_plane = None;
                return Some(carried);
            }
            let UserPlaneLimits { queue, .. } = limits.user_plane;
            let pipe = function.user_plane.get_or_insert_with(|| {
                Pipe::new((limits.user_plane.rate, limits.user_plane.packets), queue)
            });
            let (at, from) = (of_user_plane(node), carried.from);
            if !pipe.send(now, (at, from), full_after, carried, reports) {
                pipe.free(at, reports);
            }
        } else {
            let takes = limits.time_of(&carried.message);
            let is_idle = (function.messages.as_mut()).is_none_or(|it| it.server.is_idle(now));
            if takes.is_zero() && is_idle {
                return Some(carried);
            }
            let messages = function.messages.get_or_insert_with(|| Messages {
                server: Server::new(limits.at_once, self.busy),
                fullness: Fullness::default(),
                full_after,
                freed: None,
                news: None,
            });
            messages.push(now, (takes, limits.queue), carried, reports);
        }
        self.wake_later(node);
        None
    }

    pub(super) fn next_time(&self) -> Option<Time> {
        self.wakes.first().map(|&(time, _)| time)
    }

    /// Lets the first function act that has something to do. The answer is what it handles now.
    pub(super) fn act(
        &mut self,
        now: Time,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        let &(_, node) = self.wakes.first()?;
        let function = self.used.get_mut(&node)?;
        let handled = function.act(now, node, reports);
        self.wake_later(node);
        handled
    }

    /// A step changed the limits of a function. What waits goes on with the new ones.
    pub(super) fn change(&mut self, now: Time, node: NodeId, changes: &Changes) {
        let usual = self.usual.get(&node).cloned().unwrap_or_default();
        let limits = &*(self.now.entry(node))
            .insert_entry(changes.function(node, &usual))
            .into_mut();
        let Some(function) = self.used.get_mut(&node) else {
            return;
        };
        if let Some(messages) = &mut function.messages {
            let takes = |waiting: &Carried<Message>| limits.time_of(&waiting.message);
            messages.server.change(now, limits.at_once, takes);
            if messages.fullness.is_full() && messages.server.waiting() == 0 {
                messages.freed = Some(now);
            }
        }
        if let Some(pipe) = &mut function.user_plane {
            let UserPlaneLimits {
                rate,
                packets,
                queue,
            } = limits.user_plane;
            let rate = rate.or_else(|| packets.is_none().then_some(UNLIMITED));
            pipe.change(now, (rate, packets), queue);
        }
        self.wake_later(node);
    }

    /// How many messages are in functions.
    pub(super) fn keeps(&self) -> usize {
        let functions = self.used.values();
        functions
            .map(|function| {
                let messages = function.messages.as_ref().map_or(0, |it| it.server.count());
                messages + function.user_plane.as_ref().map_or(0, Pipe::count)
            })
            .sum()
    }

    /// A function starts again without what waited in it.
    pub(super) fn restarted(
        &mut self,
        now: Time,
        node: NodeId,
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        let Some(function) = self.used.get_mut(&node) else {
            return Vec::new();
        };
        let mut lost = Vec::new();
        if let Some(messages) = &mut function.messages {
            lost = messages.server.restart(now);
            messages.free(now, of_messages(node), reports);
        }
        if let Some(pipe) = &mut function.user_plane {
            lost.extend(pipe.take(now).into_iter().map(|(_, carried)| carried));
            pipe.free(of_user_plane(node), reports);
        }
        self.wake_later(node);
        lost
    }

    /// Two nodes lost their connection. Its messages mean nothing any more, also those that have arrived but wait.
    pub(super) fn give_up(
        &mut self,
        now: Time,
        ends: [NodeId; 2],
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        let mut lost = Vec::new();
        for node in ends {
            let function = self.used.get_mut(&node);
            let Some(messages) = function.and_then(|it| it.messages.as_mut()) else {
                continue;
            };
            let is_one = |carried: &Carried<Message>| ends.contains(&carried.from);
            lost.extend(messages.take(now, node, is_one, reports));
            self.wake_later(node);
        }
        lost
    }

    /// Notes when a function has to act next.
    fn wake_later(&mut self, node: NodeId) {
        let Some(function) = self.used.get_mut(&node) else {
            return;
        };
        let next = function.next_time();
        let before = std::mem::replace(&mut function.wake, next);
        if next != before {
            if let Some(time) = before {
                self.wakes.remove(&(time, node));
            }
            self.wakes.extend(next.map(|time| (time, node)));
        }
    }
}

impl Function {
    /// When it is done with something, or something has waited for too long.
    fn next_time(&self) -> Option<Time> {
        let of_messages = self.messages.as_ref().and_then(Messages::next_time);
        let of_packets = self.user_plane.as_ref().and_then(Pipe::next_time);
        of_messages.into_iter().chain(of_packets).min()
    }

    fn act(
        &mut self,
        now: Time,
        node: NodeId,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        if let Some(messages) = &mut self.messages
            && messages.next_time().is_some_and(|time| time <= now)
        {
            return messages.act(now, node, reports);
        }
        let (pipe, at) = (self.user_plane.as_mut()?, of_user_plane(node));
        let passed = pipe.act(now, at, reports);
        if passed.is_none() {
            pipe.wait_too_long(now, at, reports);
        }
        pipe.free(at, reports);
        passed
    }
}

impl Messages {
    fn push(
        &mut self,
        now: Time,
        (takes, queue): (Duration, Option<u32>),
        carried: Carried<Message>,
        reports: &mut Reports<'_, Event>,
    ) {
        let at = of_messages(carried.to);
        let room = queue.map_or(usize::MAX, |queue| {
            usize::try_from(queue).unwrap_or(usize::MAX)
        });
        if self.server.is_busy(now) && self.server.waiting() >= room {
            let Amount { octets, .. } = Load::of(&carried.message).amount;
            reports.add(Report {
                node: at.node,
                cause: Some(carried.cause),
                event: Event::Limit(LimitEvent::Dropped {
                    limit: at.limit,
                    peer: carried.from,
                    amount: Amount { packets: 1, octets },
                    before: 0,
                    rest: None,
                }),
            });
            self.fill(now, at, reports);
            self.free(now, at, reports);
            return;
        }
        self.server.push(now, takes, carried);
    }

    fn next_time(&self) -> Option<Time> {
        let too_long = self.too_long().filter(|_| !self.fullness.is_full());
        let done = self.server.next_time().into_iter();
        let news = self.news.map(|(since, _)| since);
        done.chain(too_long).chain(self.freed).chain(news).min()
    }

    /// When something has waited for too long, if it still waits then. What is handled does not wait any more.
    fn too_long(&self) -> Option<Time> {
        let since = self.server.waits_since()?;
        Some(since.after(self.full_after))
    }

    fn act(
        &mut self,
        now: Time,
        node: NodeId,
        reports: &mut Reports<'_, Event>,
    ) -> Option<Carried<Message>> {
        let at = of_messages(node);
        if let Some((_, news)) = self.news.take() {
            return Some(Carried {
                cause: news.cause,
                from: node,
                to: node,
                message: Message::Overloaded(news.is_overloaded),
            });
        }
        let Some(done) = self.server.pop(now) else {
            if self.too_long().is_some_and(|time| time <= now) {
                self.fill(now, at, reports);
            }
            self.free(now, at, reports);
            return None;
        };
        let carried = done.item;
        fullness::went_on(at, &carried, done.waited, (0, false), reports);
        self.free(now, at, reports);
        Some(carried)
    }

    /// Takes these away.
    fn take(
        &mut self,
        now: Time,
        node: NodeId,
        is_one: impl Fn(&Carried<Message>) -> bool,
        reports: &mut Reports<'_, Event>,
    ) -> Vec<Carried<Message>> {
        let removed = self.server.remove(now, is_one);
        self.free(now, of_messages(node), reports);
        removed
    }

    /// Says that it is full.
    fn fill(&mut self, now: Time, at: Where, reports: &mut Reports<'_, Event>) {
        let cause = self.fullness.fill(at, reports);
        self.tell(now, at.node, true, cause);
    }

    /// Says that it is not full any more, once nothing has to wait.
    fn free(&mut self, now: Time, at: Where, reports: &mut Reports<'_, Event>) {
        self.freed = None;
        if self.server.waiting() == 0 {
            let cause = self.fullness.empty(at, reports);
            self.tell(now, at.node, false, cause);
        }
    }

    /// Lets a function know if it can do something about that.
    fn tell(&mut self, now: Time, node: NodeId, is_overloaded: bool, cause: Option<EventId>) {
        if [AMF, SMF].contains(&node)
            && let Some(cause) = cause
        {
            let news = News {
                is_overloaded,
                cause,
            };
            self.news = Some((now, news));
        }
    }
}

impl FunctionLimits {
    /// How long a function needs for a message.
    fn time_of(&self, message: &Message) -> Duration {
        if self.times.is_empty() {
            return self.time;
        }
        let name = message.without_keys().name();
        let own = name.and_then(|name| self.times.get(name));
        own.copied().unwrap_or(self.time)
    }
}

impl UserPlaneLimits {
    const fn is_limited(&self) -> bool {
        self.packets.is_some() || self.rate.is_some()
    }
}

impl Default for FunctionLimits {
    fn default() -> Self {
        Self {
            at_once: NonZeroU32::MIN,
            time: Duration::ZERO,
            times: BTreeMap::new(),
            queue: None,
            user_plane: UserPlaneLimits::default(),
        }
    }
}

/// Whether a UPF handles this apart from its signaling.
const fn is_user_plane(message: &Message) -> bool {
    matches!(message, Message::N3(_) | Message::N6(_))
}

const fn of_messages(node: NodeId) -> Where {
    Where {
        node,
        limit: Limit::Function,
        peer: None,
    }
}

const fn of_user_plane(node: NodeId) -> Where {
    Where {
        node,
        limit: Limit::UserPlane,
        peer: None,
    }
}
