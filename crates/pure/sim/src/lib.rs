//! The runtime of `sim` mode: it runs state machines on virtual time, in one
//! thread and in a defined order.
//!
//! # Order
//!
//! Every request for an input takes the next [`EventId`], whether a node makes it
//! through `Ctx` or the caller through [`Sim::insert`] and [`Sim::send`]. Inputs
//! are delivered by time, and those at the same time by the number of their
//! request. So at any instant, what was requested first happens first, and
//! messages from one node to another never overtake each other. A message is
//! delivered at the instant at which it was sent, after everything already
//! waiting for that instant.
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
//! else. They are predictable by design and protect no secret.
//!
//! # Saving a run
//!
//! [`Sim`] can be cloned and serialized between two steps, with everything in
//! it. The copy continues exactly like the original. That includes the keys of
//! nodes and of messages under way, so treat a saved run as a secret.

#![no_std]

extern crate alloc;

mod random;

use alloc::{collections::BTreeMap, vec::Vec};
use core::{fmt, mem};

use rusty_core_node::{
    Ctx, Effect, EventId, EventKind, Input, Node, NodeId, Observed, Observer, RunEvent, Time,
};
use serde::{Deserialize, Serialize};

use random::RandomStream;

/// A simulation of nodes of type `N`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct Sim<N: Node> {
    seed: u64,
    now: Time,
    next_id: EventId,
    #[serde(with = "pairs")]
    nodes: BTreeMap<NodeId, Slot<N>>,
    #[serde(with = "pairs")]
    queue: Queue<N>,
    /// Kept only to reuse its memory. Empty between steps.
    #[serde(skip)]
    effects: Vec<Effect<N::Message, N::Timer, N::Event>>,
}

/// By time of delivery, then by the event that requested the input.
type Queue<N> = BTreeMap<(Time, EventId), Pending<<N as Node>::Message, <N as Node>::Timer>>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(bound = "")]
struct Slot<N: Node> {
    node: N,
    random: RandomStream,
}

#[derive(Clone, Serialize, Deserialize)]
struct Pending<M, T> {
    to: NodeId,
    input: Input<M, T>,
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
    /// An empty simulation at time zero.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            now: Time::ZERO,
            next_id: EventId::default(),
            nodes: BTreeMap::new(),
            queue: BTreeMap::new(),
            effects: Vec::new(),
        }
    }

    /// The current virtual time.
    #[must_use]
    pub fn now(&self) -> Time {
        self.now
    }

    /// When the next input is due, or `None` if nothing is left to do.
    #[must_use]
    pub fn next_time(&self) -> Option<Time> {
        self.queue.first_key_value().map(|(&(time, _), _)| time)
    }

    /// The state of a node.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&N> {
        self.nodes.get(&id).map(|slot| &slot.node)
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
        if self.nodes.contains_key(&id) {
            return Err(DuplicateNode(id));
        }
        self.nodes.insert(
            id,
            Slot {
                node,
                random: RandomStream::new(self.seed, id),
            },
        );
        let key = (start.max(self.now), self.next_id.take_next());
        self.queue.insert(
            key,
            Pending {
                to: id,
                input: Input::Start,
            },
        );
        Ok(())
    }

    /// Sends a message from outside the simulation, in the name of `from`.
    pub fn send(
        &mut self,
        from: NodeId,
        to: NodeId,
        message: N::Message,
        observer: &mut (impl Observer<N> + ?Sized),
    ) -> EventId {
        let id = self.next_id.take_next();
        self.apply(from, None, Effect::Send { id, to, message }, observer);
        id
    }

    /// Delivers the next input and advances the time to it. Returns `false` if
    /// nothing is left to do.
    pub fn step(&mut self, observer: &mut (impl Observer<N> + ?Sized)) -> bool {
        let Some(((time, request), Pending { to, input })) = self.queue.pop_first() else {
            return false;
        };
        self.now = time;
        let id = self.next_id.take_next();
        let cause = match input {
            Input::Start => None,
            Input::Message { .. } | Input::Timer(_) => Some(request),
        };
        let event = |kind| RunEvent {
            id,
            cause,
            time,
            node: to,
            kind,
        };
        let Some(slot) = self.nodes.get_mut(&to) else {
            publish(observer, &event(EventKind::Lost(input.observed())));
            return true;
        };

        publish(observer, &event(EventKind::Input(input.observed())));
        let mut effects = mem::take(&mut self.effects);
        let mut ctx = Ctx::new(
            time,
            to,
            slot.random.rng(),
            &mut self.next_id,
            &mut effects,
            observer.wants_events(),
        );
        slot.node.handle(input, &mut ctx);
        for effect in effects.drain(..) {
            self.apply(to, Some(id), effect, observer);
        }
        self.effects = effects;
        true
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
        };
        match effect {
            Effect::Send { id, to, message } => {
                let message_sent = EventKind::Sent {
                    to,
                    message: Observed::new(&message),
                };
                publish(observer, &event(id, message_sent));
                let input = Input::Message {
                    from: node,
                    message,
                };
                self.queue.insert((time, id), Pending { to, input });
            }
            Effect::SetTimer { id, timer } => {
                let timer_set = EventKind::TimerSet {
                    at: id.at(),
                    timer: &timer,
                };
                publish(observer, &event(id.event(), timer_set));
                let input = Input::Timer(timer);
                self.queue
                    .insert((id.at(), id.event()), Pending { to: node, input });
            }
            Effect::CancelTimer { id, timer } => {
                // Leave alone what is not a timer of this node. A node can only
                // have such an identifier by mistake.
                let key = (timer.at(), timer.event());
                let own = |pending: &Pending<_, _>| {
                    pending.to == node && matches!(pending.input, Input::Timer(_))
                };
                if self.queue.get(&key).is_some_and(own) {
                    self.queue.remove(&key);
                    let set = timer.event();
                    publish(observer, &event(id, EventKind::TimerCancelled { set }));
                }
            }
            Effect::Emit { id, event: report } => {
                publish(observer, &event(id, EventKind::Reported(&report)));
            }
        }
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
        self.now = self.now.max(end);
    }
}

fn publish<N: Node>(
    observer: &mut (impl Observer<N> + ?Sized),
    event: &RunEvent<'_, N::Message, N::Timer, N::Event>,
) {
    if observer.wants_events() {
        observer.event(event);
    }
}

/// Saves a map as a list of pairs. Formats such as JSON only allow text as keys,
/// and serde cannot always turn that back into a number.
mod pairs {
    use alloc::{collections::BTreeMap, vec::Vec};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(crate) fn serialize<K: Serialize, V: Serialize, S: Serializer>(
        map: &BTreeMap<K, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(map)
    }

    pub(crate) fn deserialize<'de, K, V, D>(deserializer: D) -> Result<BTreeMap<K, V>, D::Error>
    where
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Ok(Vec::deserialize(deserializer)?.into_iter().collect())
    }
}
