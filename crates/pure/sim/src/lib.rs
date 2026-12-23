//! The runtime of `sim` mode: it runs state machines on virtual time, in one
//! thread and in a defined order.
//!
//! # Order
//!
//! Every input has a time and an [`InputId`]. Identifiers are given out in the
//! order in which inputs are requested, by nodes through `Ctx` or by the caller
//! through [`Sim::insert`] and [`Sim::send`]. Inputs are delivered by time, and
//! those at the same time by identifier. So at any instant, what was requested
//! first happens first, and messages from one node to another never overtake
//! each other. A message is delivered at the instant at which it was sent, after
//! everything already waiting for that instant.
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
//! it. The copy continues exactly like the original.

#![no_std]

extern crate alloc;

mod random;

use alloc::{collections::BTreeMap, vec::Vec};
use core::fmt;

use rusty_core_node::{Ctx, Effect, Input, InputId, Node, NodeId, Time};
use serde::{Deserialize, Serialize};

use random::RandomStream;

/// A simulation of nodes of type `N`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(bound = "")]
pub struct Sim<N: Node> {
    seed: u64,
    now: Time,
    next_id: InputId,
    #[serde(with = "pairs")]
    nodes: BTreeMap<NodeId, Slot<N>>,
    #[serde(with = "pairs")]
    queue: Queue<N>,
    /// Kept only to reuse its memory. Empty between steps.
    #[serde(skip)]
    effects: Vec<Effect<N::Message, N::Timer, N::Event>>,
}

type Queue<N> = BTreeMap<(Time, InputId), Pending<<N as Node>::Message, <N as Node>::Timer>>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(bound = "")]
struct Slot<N: Node> {
    node: N,
    random: RandomStream,
}

#[derive(Clone, Serialize, Deserialize)]
struct Pending<M, T> {
    to: NodeId,
    cause: Option<InputId>,
    input: Input<M, T>,
}

/// Where and when an input is delivered, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delivery {
    /// Identifies the input.
    pub id: InputId,
    /// The input that the sender was handling when it requested this one. `None`
    /// if the request came from outside the simulation.
    pub cause: Option<InputId>,
    /// The time of delivery.
    pub time: Time,
    /// The receiver.
    pub node: NodeId,
}

/// Watches a simulation. It cannot influence it.
///
/// `()` watches nothing.
pub trait Observer<N: Node> {
    /// Whether to call [`Observer::event`]. If not, events are never built.
    fn wants_events(&self) -> bool {
        true
    }

    /// A node is about to handle an input.
    fn input(&mut self, delivery: &Delivery, input: &Input<N::Message, N::Timer>) {
        let _ = (delivery, input);
    }

    /// An input was discarded because its receiver does not exist.
    fn undeliverable(&mut self, delivery: &Delivery, input: &Input<N::Message, N::Timer>) {
        let _ = (delivery, input);
    }

    /// A node emitted an event while it handled the input of `delivery`.
    fn event(&mut self, delivery: &Delivery, event: N::Event) {
        let _ = (delivery, event);
    }
}

impl<N: Node> Observer<N> for () {
    fn wants_events(&self) -> bool {
        false
    }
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
            next_id: InputId::default(),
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
                cause: None,
                input: Input::Start,
            },
        );
        Ok(())
    }

    /// Sends a message from outside the simulation, in the name of `from`.
    pub fn send(&mut self, from: NodeId, to: NodeId, message: N::Message) -> InputId {
        let id = self.next_id.take_next();
        let input = Input::Message { from, message };
        self.queue.insert(
            (self.now, id),
            Pending {
                to,
                cause: None,
                input,
            },
        );
        id
    }

    /// Delivers the next input and advances the time to it. Returns `false` if
    /// nothing is left to do.
    pub fn step(&mut self, observer: &mut (impl Observer<N> + ?Sized)) -> bool {
        let Some(((time, id), Pending { to, cause, input })) = self.queue.pop_first() else {
            return false;
        };
        self.now = time;
        let delivery = Delivery {
            id,
            cause,
            time,
            node: to,
        };
        let Some(slot) = self.nodes.get_mut(&to) else {
            observer.undeliverable(&delivery, &input);
            return true;
        };

        observer.input(&delivery, &input);
        let mut ctx = Ctx::new(
            time,
            to,
            slot.random.rng(),
            &mut self.next_id,
            &mut self.effects,
            observer.wants_events(),
        );
        slot.node.handle(input, &mut ctx);

        let cause = Some(id);
        for effect in self.effects.drain(..) {
            match effect {
                Effect::Send {
                    id,
                    to: receiver,
                    message,
                } => {
                    let input = Input::Message { from: to, message };
                    self.queue.insert(
                        (time, id),
                        Pending {
                            to: receiver,
                            cause,
                            input,
                        },
                    );
                }
                Effect::SetTimer { id, timer } => {
                    let input = Input::Timer(timer);
                    self.queue
                        .insert((id.at(), id.input()), Pending { to, cause, input });
                }
                Effect::CancelTimer(id) => {
                    // Leave alone what is not a timer of this node. A node can
                    // only have such an identifier by mistake.
                    let key = (id.at(), id.input());
                    let own = |pending: &Pending<_, _>| {
                        pending.to == to && matches!(pending.input, Input::Timer(_))
                    };
                    if self.queue.get(&key).is_some_and(own) {
                        self.queue.remove(&key);
                    }
                }
                Effect::Emit(event) => observer.event(&delivery, event),
            }
        }
        true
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

/// Saves a map as a list of pairs. Formats such as JSON only allow text as keys,
/// and serde cannot always turn that back into a number.
mod pairs {
    use alloc::{collections::BTreeMap, vec::Vec};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<K: Serialize, V: Serialize, S: Serializer>(
        map: &BTreeMap<K, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(map)
    }

    pub fn deserialize<'de, K, V, D>(deserializer: D) -> Result<BTreeMap<K, V>, D::Error>
    where
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Ok(Vec::deserialize(deserializer)?.into_iter().collect())
    }
}
