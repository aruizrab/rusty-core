//! The scheduler: it runs state machines in one thread and in a defined order. On virtual
//! time it is the runtime of `sim` mode. A program that keeps its time at that of a clock, and
//! connects it to the outside, has `run` mode (ADR 15).
//!
//! # Order
//!
//! Every request for an input takes the next [`EventId`], whether a node makes it
//! through `Ctx` or the caller through [`Sim::insert`] and [`Sim::send`]. Inputs
//! are delivered by time, and those at the same time by the number of their
//! request. So at any instant, what was requested first happens first, and
//! messages from one node to another never overtake each other. A message is
//! delivered at the instant at which it was sent, after everything already
//! waiting for that instant, unless a [`Hook`] delays it. Later ones can then overtake it.
//!
//! # Events
//!
//! An [`Observer`] sees everything that happens as a [`RunEvent`], in order and
//! with rising numbers. A number is missing if a node was added, if a node
//! cancelled a timer that was already gone, or if a node reported something
//! while nobody listened. The numbers do not depend on whether anybody watches.
//! Observers get messages in a form that keeps keys out of what they store.
//!
//! # Randomness
//!
//! Each node has its own `ChaCha8` stream. The seed of the run is the key and the
//! [`NodeId`] selects the stream, so the numbers a node draws depend on nothing
//! else. They are predictable by design and protect no secret. A program that needs others
//! implements [`Randomness`].
//!
//! # The outside
//!
//! Nodes can be outside the program, behind a socket. Their groups are named with
//! [`Sim::open_group`]. A message to such a node waits in [`Sim::take_outbound`] for the
//! program to send it, and what the node sends comes in through [`Sim::send`]. Everything else
//! is the same: observers see both messages, and hooks can interfere.
//!
//! # Interference
//!
//! A [`Hook`] can lose, delay, change or copy each message between sending and delivery, and
//! restart nodes, switch them off and on, or cut their connections. It can also tell nodes something at a moment of its
//! choice. Without one, nothing of that happens. Everything it does is an event, and whatever
//! follows from it names that event as its cause. A delayed message arrives in the order of its new time.
//!
//! # Measuring
//!
//! A [`Hook`] can also see all events, and report what it makes of them at certain moments. These
//! reports are events too, with a number and a cause.
//!
//! # Saving a run
//!
//! [`Sim`] can be cloned and serialized between two steps, with everything in
//! it, the hook included. The copy continues exactly like the original. That includes the keys of
//! nodes and of messages under way, so treat a saved run as a secret.
//!
//! Loading does not check that the state makes sense, and a node may panic if it does not. So
//! never load what somebody else could have changed. A file for people is a place in a run
//! instead (ADR 17).

#![no_std]

extern crate alloc;

mod hook;
mod queue;
mod random;

use alloc::{boxed::Box, vec::Vec};
use core::{fmt, marker::PhantomData, mem, time::Duration};

use rusty_core_node::{
    Ctx, Effect, EventId, EventKind, FaultEffect, HideKeys, Input, Node, NodeId, Observed,
    Observer, RunEvent, Time, Underway,
};
use rusty_core_types::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};

pub use hook::{
    Action, Carried, Hook, Incident, Interference, Nodes, Released, Report, Reports, Sending,
    Tampering,
};
use queue::Queue;
pub use random::{RandomStream, Randomness, Seed};

/// What the hook keeps of the messages of one node.
struct Kept<'a, N, H> {
    hook: &'a H,
    now: Time,
    node: NodeId,
    off: &'a Off,
    nodes: PhantomData<N>,
}

impl<N: Node, H: Hook<N>> Underway for Kept<'_, N, H> {
    fn last_with(&self, peer: NodeId) -> Option<Time> {
        self.hook.last_kept(self.now, self.node, peer)
    }

    fn is_off(&self, peer: NodeId) -> bool {
        self.off.contains_key(&peer)
    }

    fn is_silent(&self, peer: NodeId) -> bool {
        self.is_off(peer) || self.hook.is_silent(peer)
    }

    fn weaker_by(&self, peer: NodeId) -> u16 {
        self.hook.weaker_by(self.now, peer)
    }
}

/// A simulation of nodes of type `N`, with a hook of type `H` between them. `R` says where they
/// get their random numbers from.
#[derive(Clone, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct Sim<N: Node, H: Hook<N> = (), R: Randomness = Seed> {
    randomness: R,
    now: Time,
    next_id: EventId,
    #[serde(with = "pairs")]
    nodes: BTreeMap<NodeId, Box<Slot<N, R>>>,
    #[serde(with = "pairs", default)]
    off: Off,
    /// By time of delivery, then by the event that requested the input.
    queue: Queue<Pending<N::Message, N::Timer>>,
    /// The groups whose nodes are outside.
    outside: BTreeSet<u32>,
    /// Messages for them, in order.
    outbound: Vec<Outbound<N::Message>>,
    hook: H,
    /// Kept only to reuse its memory. Empty between steps.
    #[serde(skip)]
    effects: Vec<Effect<N::Message, N::Timer, N::Event>>,
}

/// The nodes that are off, with the fault that did it and its event.
type Off = BTreeMap<NodeId, Option<(u32, EventId)>>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(bound = "")]
struct Slot<N: Node, R: Randomness> {
    node: N,
    random: R::Stream,
    /// The event that led to its start, if there is one.
    start_cause: Option<EventId>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Pending<M, T> {
    to: NodeId,
    input: Input<M, T>,
}

impl<N: Node, R: Randomness> Nodes<N> for BTreeMap<NodeId, Box<Slot<N, R>>> {
    fn node(&self, id: NodeId) -> Option<&N> {
        self.get(&id).map(|slot| &slot.node)
    }

    fn all(&self) -> Box<dyn Iterator<Item = (NodeId, &N)> + '_> {
        Box::new(self.iter().map(|(&id, slot)| (id, &slot.node)))
    }
}

/// A message to a node outside.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outbound<M> {
    /// The node that sent it.
    pub from: NodeId,
    /// The node outside.
    pub to: NodeId,
    /// The message, with its keys.
    pub message: M,
}

/// The simulation already has a node with this identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DuplicateNode(pub NodeId);

impl fmt::Display for DuplicateNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "node {} already exists", self.0)
    }
}

impl core::error::Error for DuplicateNode {}

impl<N: Node> Sim<N> {
    /// An empty simulation at time zero, in which nothing interferes.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self::with_hook(seed, ())
    }
}

impl<N: Node, H: Hook<N>> Sim<N, H> {
    /// An empty simulation at time zero.
    #[must_use]
    pub fn with_hook(seed: u64, hook: H) -> Self {
        Self::with_randomness(Seed(seed), hook)
    }
}

impl<N: Node, H: Hook<N>, R: Randomness> Sim<N, H, R> {
    /// An empty simulation at time zero, whose nodes get their random numbers from
    /// `randomness`.
    #[must_use]
    pub fn with_randomness(randomness: R, hook: H) -> Self {
        Self {
            randomness,
            now: Time::ZERO,
            next_id: EventId::default(),
            nodes: BTreeMap::new(),
            off: Off::new(),
            queue: Queue::new(),
            outside: BTreeSet::new(),
            outbound: Vec::new(),
            hook,
            effects: Vec::new(),
        }
    }

    /// The current virtual time.
    #[must_use]
    pub fn now(&self) -> Time {
        self.now
    }

    /// When the next input is due or the hook acts, or `None` if nothing is left to do.
    #[must_use]
    pub fn next_time(&self) -> Option<Time> {
        let input = self.next_input();
        // Never in the past, whatever the hook says.
        let hook = self.hook.next_time().map(|time| time.max(self.now));
        let release = self.next_release();
        input.into_iter().chain(hook).chain(release).min()
    }

    /// How many messages and timers are on their way.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.queue.len() + self.hook.keeps()
    }

    /// The messages and timers on their way, without what the hook keeps.
    pub fn inputs(&self) -> impl Iterator<Item = &Input<N::Message, N::Timer>> {
        self.queue.values().map(|pending| &pending.input)
    }

    /// The number that the next event gets. Every event so far has a lower one.
    #[must_use]
    pub const fn next_event(&self) -> EventId {
        self.next_id
    }

    fn next_release(&self) -> Option<Time> {
        self.hook.next_release().map(|time| time.max(self.now))
    }

    fn next_input(&self) -> Option<Time> {
        self.queue.next_time()
    }

    /// The hook.
    #[must_use]
    pub fn hook(&self) -> &H {
        &self.hook
    }

    /// The hook, to change what it does from now on.
    pub fn hook_mut(&mut self) -> &mut H {
        &mut self.hook
    }

    /// The state of a node.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&N> {
        self.nodes.get(&id).map(|slot| &slot.node)
    }

    /// The state of a node, to change what somebody configured in it. What a node does by itself
    /// needs an input.
    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut N> {
        self.nodes.get_mut(&id).map(|slot| &mut slot.node)
    }

    /// All nodes, ordered by identifier.
    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &N)> {
        self.nodes.iter().map(|(&id, slot)| (id, &slot.node))
    }

    /// Adds a node that receives [`Input::Start`] at `start`, or now if that is
    /// in the past.
    ///
    /// # Errors
    ///
    /// Fails if the identifier is taken, and changes nothing.
    pub fn insert(&mut self, id: NodeId, node: N, start: Time) -> Result<(), DuplicateNode> {
        self.insert_because(id, node, start, None)
    }

    /// Adds a node that receives [`Input::Start`] now, because of an event.
    ///
    /// # Errors
    ///
    /// Fails if the identifier is taken, and changes nothing.
    pub fn join(&mut self, id: NodeId, node: N, cause: EventId) -> Result<(), DuplicateNode> {
        self.insert_because(id, node, self.now, Some(cause))
    }

    /// Adds a node that is off until [`Incident::Start`].
    ///
    /// # Errors
    ///
    /// Fails if the identifier is taken, and changes nothing.
    pub fn insert_off(&mut self, id: NodeId, node: N) -> Result<(), DuplicateNode> {
        if self.nodes.contains_key(&id) {
            return Err(DuplicateNode(id));
        }
        let slot = Slot {
            node,
            random: self.randomness.stream(id),
            start_cause: None,
        };
        self.nodes.insert(id, Box::new(slot));
        self.off.insert(id, None);
        Ok(())
    }

    /// Whether this node is off.
    #[must_use]
    pub fn is_off(&self, id: NodeId) -> bool {
        self.off.contains_key(&id)
    }

    fn insert_because(
        &mut self,
        id: NodeId,
        node: N,
        start: Time,
        start_cause: Option<EventId>,
    ) -> Result<(), DuplicateNode> {
        if self.nodes.contains_key(&id) {
            return Err(DuplicateNode(id));
        }
        self.nodes.insert(
            id,
            Box::new(Slot {
                node,
                random: self.randomness.stream(id),
                start_cause,
            }),
        );
        let key = (start.max(self.now), self.next_id.take_next());
        let pending = Pending {
            to: id,
            input: Input::Start,
        };
        self.queue.insert(self.now, key, pending);
        Ok(())
    }

    /// Says that the nodes of this group are outside, except for those that are inserted.
    ///
    /// There is no need to name them one by one, because a node can hear of one before the
    /// program does.
    pub fn open_group(&mut self, group: u32) {
        self.outside.insert(group);
    }

    /// The messages that have arrived at nodes outside since the last call, in order. Whoever
    /// opened a group has to call this again and again, because they are kept until then.
    #[must_use]
    pub fn take_outbound(&mut self) -> Vec<Outbound<N::Message>> {
        mem::take(&mut self.outbound)
    }

    /// Sends a message from outside the simulation, in the name of `from`.
    pub fn send(
        &mut self,
        from: NodeId,
        to: NodeId,
        message: N::Message,
        observer: &mut (impl Observer<N> + ?Sized),
    ) -> EventId {
        self.send_because(None, [from, to], message, observer)
    }

    /// The same, because of an event if there is one.
    pub fn send_because(
        &mut self,
        cause: Option<EventId>,
        [from, to]: [NodeId; 2],
        message: N::Message,
        observer: &mut (impl Observer<N> + ?Sized),
    ) -> EventId {
        let id = self.next_id.take_next();
        self.apply(from, cause, Effect::Send { id, to, message }, observer);
        id
    }

    /// Says something about a node from outside the simulation. The node need not exist.
    pub fn announce(
        &mut self,
        Report { node, cause, event }: Report<N::Event>,
        observer: &mut (impl Observer<N> + ?Sized),
    ) -> EventId {
        let id = self.next_id.take_next();
        self.apply(node, cause, Effect::Emit { id, event }, observer);
        id
    }

    /// Delivers the next input, or lets the hook act, and advances the time to that.
    /// Returns `false` if nothing is left to do.
    pub fn step(&mut self, observer: &mut (impl Observer<N> + ?Sized)) -> bool {
        if let Some(next) = self.next_time() {
            while let Some(time) = self.hook.next_report().filter(|time| *time < next) {
                self.report(time, observer);
            }
        }
        let others = self.next_input().into_iter().chain(self.next_release());
        if let Some(time) = self.hook.next_time().map(|time| time.max(self.now))
            && others
                .min()
                .is_none_or(|other| time < other || (time == other && !self.hook.gives_way()))
        {
            self.now = time;
            if let Some(action) = self.hook.act(self.now, &self.nodes) {
                self.act(action, observer);
            }
            return true;
        }
        if let Some(time) = self.next_release()
            && self.next_input().is_none_or(|input| time <= input)
        {
            self.now = time;
            match self.with_reports(observer, |hook, nodes, reports| {
                hook.release(time, nodes, reports)
            }) {
                Some(Released::Left(at, carried)) => self.enqueue(at, carried),
                Some(Released::Arrived(carried)) => self.hand_over(carried, observer),
                None => {}
            }
            return true;
        }
        let Some(((time, request), Pending { to, input })) = self.queue.pop_first() else {
            return false;
        };
        self.now = time;
        match input {
            Input::Message { from, message } => {
                let carried = Carried {
                    cause: request,
                    from,
                    to,
                    message,
                };
                let arrived = self.with_reports(observer, |hook, _, reports| {
                    hook.arrive(time, carried, reports)
                });
                if let Some(carried) = arrived {
                    self.hand_over(carried, observer);
                }
            }
            input => self.handle(request, Pending { to, input }, observer),
        }
        true
    }

    /// Lets a node handle a message that has reached it.
    fn hand_over(
        &mut self,
        Carried {
            cause,
            from,
            to,
            message,
        }: Carried<N::Message>,
        observer: &mut (impl Observer<N> + ?Sized),
    ) {
        let input = Input::Message { from, message };
        self.handle(cause, Pending { to, input }, observer);
    }

    /// Lets a node handle an input.
    fn handle(
        &mut self,
        request: EventId,
        Pending { to, input }: Pending<N::Message, N::Timer>,
        observer: &mut (impl Observer<N> + ?Sized),
    ) {
        let off = self.off.get(&to).copied();
        let input = match (input, off) {
            (Input::Message { from, message }, Some(Some(by))) => {
                let lost = Carried {
                    cause: request,
                    from,
                    to,
                    message,
                };
                return self.publish_lost(Vec::from([lost]), by, observer);
            }
            (input, _) => input,
        };
        let time = self.now;
        let id = self.next_id.take_next();
        let cause = match input {
            Input::Start => self.nodes.get(&to).and_then(|slot| slot.start_cause),
            Input::Message { .. } | Input::Timer(_) => Some(request),
        };
        let event = |kind| RunEvent {
            id,
            cause,
            time,
            node: to,
            kind,
            is_excused: false,
        };
        let slot = self.nodes.get_mut(&to).filter(|_| off.is_none());
        let Some(slot) = slot else {
            let is_outside = off.is_none() && self.outside.contains(&to.group());
            let shown = input.observed();
            let kind = if is_outside {
                EventKind::Input(shown)
            } else {
                EventKind::Lost(shown)
            };
            publish(&mut self.hook, observer, event(kind));
            if is_outside && let Input::Message { from, message } = input {
                self.outbound.push(Outbound { from, to, message });
            }
            return;
        };

        publish(
            &mut self.hook,
            observer,
            event(EventKind::Input(input.observed())),
        );
        let mut effects = mem::take(&mut self.effects);
        let kept = Kept {
            hook: &self.hook,
            now: time,
            node: to,
            off: &self.off,
            nodes: PhantomData,
        };
        let mut ctx = Ctx::new(
            time,
            to,
            R::draw(&mut slot.random),
            &mut self.next_id,
            &mut effects,
            observer.wants_events() || self.hook.observes(),
        )
        .with_underway(&kept);
        slot.node.handle(input, &mut ctx);
        for effect in effects.drain(..) {
            self.apply(to, Some(id), effect, observer);
        }
        self.effects = effects;
    }

    /// Asks the hook something, and publishes what it reports about it, also to the hook itself.
    fn with_reports<A>(
        &mut self,
        observer: &mut (impl Observer<N> + ?Sized),
        ask: impl FnOnce(&mut H, &dyn Nodes<N>, &mut Reports<'_, N::Event>) -> A,
    ) -> A {
        let mut reports = Vec::new();
        let answer = ask(
            &mut self.hook,
            &self.nodes,
            &mut Reports {
                next_id: &mut self.next_id,
                reports: &mut reports,
            },
        );
        for (id, report) in reports {
            publish(&mut self.hook, observer, reported(id, self.now, &report));
        }
        answer
    }

    /// Does what `node` asked for, and publishes it.
    fn apply(
        &mut self,
        node: NodeId,
        cause: Option<EventId>,
        effect: Effect<N::Message, N::Timer, N::Event>,
        observer: &mut (impl Observer<N> + ?Sized),
    ) {
        let time = self.now;
        let event = |id, kind| RunEvent {
            id,
            cause,
            time,
            node,
            kind,
            is_excused: false,
        };
        match effect {
            Effect::Send { id, to, message } => {
                let message_sent = EventKind::Sent {
                    to,
                    message: Observed::new(&message),
                };
                publish(&mut self.hook, observer, event(id, message_sent));
                self.transmit(id, [node, to], message, observer);
            }
            Effect::SetTimer { id, timer, is_own } => {
                let timer_set = EventKind::TimerSet {
                    at: id.at(),
                    timer: &timer,
                };
                let timer_set = RunEvent {
                    cause: cause.filter(|_| !is_own),
                    ..event(id.event(), timer_set)
                };
                publish(&mut self.hook, observer, timer_set);
                let input = Input::Timer(timer);
                self.queue
                    .insert(time, (id.at(), id.event()), Pending { to: node, input });
            }
            Effect::CancelTimer { id, timer } => {
                // Leave alone what is not a timer of this node. A node can only
                // have such an identifier by mistake.
                let key = (timer.at(), timer.event());
                let own = |pending: &Pending<_, _>| {
                    pending.to == node && matches!(pending.input, Input::Timer(_))
                };
                if self.queue.remove_if(&key, own).is_some() {
                    let set = timer.event();
                    publish(
                        &mut self.hook,
                        observer,
                        event(id, EventKind::TimerCancelled { set }),
                    );
                }
            }
            Effect::Emit { id, event: report } => {
                publish(
                    &mut self.hook,
                    observer,
                    event(id, EventKind::Reported(&report)),
                );
            }
        }
    }

    /// Queues a message that was sent, after the hook had its way with it.
    fn transmit(
        &mut self,
        sent: EventId,
        [from, to]: [NodeId; 2],
        mut message: N::Message,
        observer: &mut (impl Observer<N> + ?Sized),
    ) {
        let now = self.now;
        let interferences = self.hook.sending(&Sending {
            now,
            from,
            to,
            message: &message,
        });
        // The last thing that happened to the message, which causes its arrival.
        let mut last = sent;
        let mut delay = Duration::ZERO;
        let mut is_dropped = false;
        let mut copies = Vec::new();
        for Interference { fault, tampering } in interferences {
            if let Tampering::Duplicate(after) = tampering {
                copies.push((fault, last, delay, after, message.clone()));
                continue;
            }
            let id = self.next_id.take_next();
            let effect = match &tampering {
                Tampering::Drop => FaultEffect::Dropped,
                Tampering::Delay(by) => FaultEffect::Delayed { by: *by },
                Tampering::Replace(other) => FaultEffect::Changed(Observed::new(other)),
                Tampering::Duplicate(after) => FaultEffect::Duplicated { after: *after },
            };
            let kind = EventKind::Fault { fault, effect };
            publish(&mut self.hook, observer, event(id, last, from, now, kind));
            match tampering {
                Tampering::Drop => {
                    is_dropped = true;
                    break;
                }
                Tampering::Delay(by) => delay = delay.saturating_add(by),
                Tampering::Replace(other) => message = other,
                // They are set apart above.
                Tampering::Duplicate(_) => {}
            }
            last = id;
        }
        if !is_dropped {
            self.deliver((now.after(delay), last), [from, to], message, observer);
        }
        // What is due at the same time arrives in the order of the numbers. So the copies get
        // theirs last, or they would overtake the original.
        for (fault, cause, delay, after, copy) in copies {
            let id = self.next_id.take_next();
            let effect = FaultEffect::Duplicated { after };
            let kind = EventKind::Fault { fault, effect };
            publish(&mut self.hook, observer, event(id, cause, from, now, kind));
            let time = now.after(delay.saturating_add(after));
            self.deliver((time, id), [from, to], copy, observer);
        }
    }

    /// Sends a message on its way, unless the hook keeps it.
    fn deliver(
        &mut self,
        (at, cause): (Time, EventId),
        [from, to]: [NodeId; 2],
        message: N::Message,
        observer: &mut (impl Observer<N> + ?Sized),
    ) {
        let carried = Carried {
            cause,
            from,
            to,
            message,
        };
        let now = self.now;
        let left = self.with_reports(observer, |hook, nodes, reports| {
            hook.leave(now, at, carried, nodes, reports)
        });
        if let Some((at, carried)) = left {
            self.enqueue(at, carried);
        }
    }

    fn enqueue(&mut self, at: Time, carried: Carried<N::Message>) {
        let Carried {
            cause,
            from,
            to,
            message,
        } = carried;
        let input = Input::Message { from, message };
        let mut key = (at.max(self.now), cause);
        // A hook can send a message on in parts, which have one cause. Two of them at the same time come
        // one after the other.
        while self.queue.contains(&key) {
            if key.0 == Time::MAX {
                // The run never gets there.
                return;
            }
            key.0 = key.0.after(Duration::from_nanos(1));
        }
        self.queue.insert(self.now, key, Pending { to, input });
    }

    /// Discards the messages between two nodes that are under way, because of a fault.
    fn lose_messages_between(
        &mut self,
        ends: [NodeId; 2],
        (fault, cause): (u32, EventId),
        observer: &mut (impl Observer<N> + ?Sized),
    ) {
        let is_between = |pending: &Pending<N::Message, N::Timer>| {
            let Input::Message { from, .. } = pending.input else {
                return false;
            };
            let [one, other] = ends;
            [from, pending.to] == [one, other] || [from, pending.to] == [other, one]
        };
        let under_way = self.queue.extract_if(is_between).into_iter();
        let under_way = under_way.filter_map(|((_, cause), Pending { to, input })| {
            let Input::Message { from, message } = input else {
                return None;
            };
            Some(Carried {
                cause,
                from,
                to,
                message,
            })
        });
        let mut lost: Vec<_> = under_way.collect();
        let now = self.now;
        let kept = self.with_reports(observer, |hook, _, reports| {
            hook.give_up(now, ends, reports)
        });
        lost.extend(kept);
        self.publish_lost(lost, (fault, cause), observer);
    }

    fn publish_lost(
        &mut self,
        lost: Vec<Carried<N::Message>>,
        (fault, cause): (u32, EventId),
        observer: &mut (impl Observer<N> + ?Sized),
    ) {
        for Carried {
            cause: request,
            from,
            to,
            message,
        } in lost
        {
            let effect = FaultEffect::LostUnderWay {
                to,
                message: Observed::new(&message),
                request,
            };
            let kind = EventKind::Fault { fault, effect };
            let id = self.next_id.take_next();
            publish(
                &mut self.hook,
                observer,
                event(id, cause, from, self.now, kind),
            );
        }
    }

    /// Does what the hook wants, and publishes it.
    fn act(&mut self, action: Action<N>, observer: &mut (impl Observer<N> + ?Sized)) {
        match action {
            Action::Strike {
                fault,
                cause,
                node,
                event,
            } => self.strike((fault, cause), node, event, observer),
            Action::Report(report) => {
                self.announce(report, observer);
            }
            Action::Send {
                cause,
                from,
                to,
                message,
            } => {
                self.send_because(cause, [from, to], message, observer);
            }
        }
    }

    /// Does something to a node, and publishes it.
    fn strike(
        &mut self,
        (fault, cause): (u32, Option<EventId>),
        node: NodeId,
        event: Incident<N>,
        observer: &mut (impl Observer<N> + ?Sized),
    ) {
        let was_off = self.off.contains_key(&node);
        let fits = match event {
            Incident::Restart(_) | Incident::Fail | Incident::SwitchOff => !was_off,
            Incident::Start(_) => was_off,
            Incident::Disconnect { .. } | Incident::Weaken { .. } => true,
        };
        if !fits {
            return;
        }
        let is_planned = matches!(event, Incident::SwitchOff);
        let fault_id = self.next_id.take_next();
        let mut happened = |effect| {
            let event = RunEvent {
                id: fault_id,
                cause,
                time: self.now,
                node,
                kind: EventKind::Fault { fault, effect },
                is_excused: false,
            };
            publish(&mut self.hook, observer, event);
        };
        match event {
            Incident::Restart(mut state) | Incident::Start(mut state) => {
                let Some(slot) = self.nodes.get_mut(&node) else {
                    return;
                };
                if was_off {
                    happened(FaultEffect::Started);
                    state.start_after(&slot.node);
                } else {
                    happened(FaultEffect::Restarted);
                    state.restart_after(&slot.node);
                }
                slot.node = state;
                slot.start_cause = Some(fault_id);
                self.off.remove(&node);
                if !was_off {
                    self.lose_what_it_keeps(node, (fault, fault_id), observer);
                }
                let input = Input::Start;
                self.queue
                    .insert(self.now, (self.now, fault_id), Pending { to: node, input });
            }
            Incident::Fail | Incident::SwitchOff => {
                if !self.nodes.contains_key(&node) {
                    return;
                }
                happened(if is_planned {
                    FaultEffect::SwitchedOff
                } else {
                    FaultEffect::Failed
                });
                self.off.insert(node, Some((fault, fault_id)));
                self.lose_what_it_keeps(node, (fault, fault_id), observer);
            }
            Incident::Weaken { by, over } => happened(FaultEffect::Weakened { by, over }),
            Incident::Disconnect {
                from,
                tells_other,
                notice,
            } => {
                happened(FaultEffect::Disconnected { from });
                self.lose_messages_between([from, node], (fault, fault_id), observer);
                let other = tells_other.then_some([node, from]);
                let own = (!was_off).then_some([from, node]);
                for [sender, to] in own.into_iter().chain(other) {
                    let id = self.next_id.take_next();
                    let event = RunEvent {
                        id,
                        cause: Some(fault_id),
                        time: self.now,
                        node: sender,
                        kind: EventKind::Sent {
                            to,
                            message: Observed::new(&notice),
                        },
                        is_excused: false,
                    };
                    publish(&mut self.hook, observer, event);
                    // It tells of a loss and is no message on the wire, so nothing holds it.
                    self.enqueue(
                        self.now,
                        Carried {
                            cause: id,
                            from: sender,
                            to,
                            message: notice.clone(),
                        },
                    );
                }
            }
        }
    }

    /// The timers of a node that loses its state, a start that is still to come, and the messages that the
    /// hook keeps for it or from it.
    fn lose_what_it_keeps(
        &mut self,
        node: NodeId,
        by: (u32, EventId),
        observer: &mut (impl Observer<N> + ?Sized),
    ) {
        self.queue.extract_if(|pending| {
            pending.to == node && !matches!(pending.input, Input::Message { .. })
        });
        let now = self.now;
        let lost = self.with_reports(observer, |hook, _, reports| {
            hook.restarted(now, node, reports)
        });
        self.publish_lost(lost, by, observer);
    }

    /// Delivers everything due up to and including `end`, then advances the time
    /// to `end`.
    ///
    /// This does not return if nodes keep causing inputs for the same instant, by
    /// answering each other or with timers that have no delay, because time then
    /// stands still. Call [`Sim::step`] to limit the number of inputs instead.
    pub fn run_until(&mut self, end: Time, observer: &mut (impl Observer<N> + ?Sized)) {
        while self.next_time().is_some_and(|time| time <= end) {
            self.step(observer);
        }
        while let Some(time) = self.hook.next_report().filter(|time| *time <= end) {
            self.report(time, observer);
        }
        self.now = self.now.max(end);
    }

    /// Publishes what the hook reports about everything up to `time`.
    fn report(&mut self, time: Time, observer: &mut (impl Observer<N> + ?Sized)) {
        self.now = self.now.max(time);
        for report in self.hook.report() {
            // It takes a number even if nobody watches.
            let id = self.next_id.take_next();
            // The hook itself is not told.
            if observer.wants_events() {
                observer.event(&reported(id, self.now, &report));
            }
        }
    }
}

/// The event of something that the hook reports.
const fn reported<M: HideKeys, T, E>(
    id: EventId,
    time: Time,
    Report { node, cause, event }: &Report<E>,
) -> RunEvent<'_, M, T, E> {
    RunEvent {
        id,
        cause: *cause,
        time,
        node: *node,
        kind: EventKind::Reported(event),
        is_excused: false,
    }
}

/// An event with a cause.
const fn event<M: HideKeys, T, E>(
    id: EventId,
    cause: EventId,
    node: NodeId,
    time: Time,
    kind: EventKind<'_, M, T, E>,
) -> RunEvent<'_, M, T, E> {
    RunEvent {
        id,
        cause: Some(cause),
        time,
        node,
        kind,
        is_excused: false,
    }
}

/// Tells the hook and whoever watches. They also learn whether the hook has an excuse for it.
fn publish<N: Node>(
    hook: &mut impl Hook<N>,
    observer: &mut (impl Observer<N> + ?Sized),
    mut event: RunEvent<'_, N::Message, N::Timer, N::Event>,
) {
    if hook.observes() {
        event.is_excused = hook.observe(&event);
    }
    if observer.wants_events() {
        observer.event(&event);
    }
}

/// Saves a map as a list of pairs. Formats such as JSON only allow text as keys,
/// and serde cannot always turn that back into a number.
pub mod pairs {
    use alloc::vec::Vec;

    use rusty_core_types::collections::BTreeMap;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    /// Saves the pairs.
    ///
    /// # Errors
    ///
    /// If the format cannot save one.
    pub fn serialize<K: Serialize, V: Serialize, S: Serializer>(
        map: &BTreeMap<K, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(map)
    }

    /// Reads what [`serialize`] saved.
    ///
    /// # Errors
    ///
    /// If there is something else.
    pub fn deserialize<'de, K, V, D>(deserializer: D) -> Result<BTreeMap<K, V>, D::Error>
    where
        K: Deserialize<'de> + Ord + Clone,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Ok(Vec::deserialize(deserializer)?.into_iter().collect())
    }
}
