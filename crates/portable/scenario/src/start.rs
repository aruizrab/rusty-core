//! When a step begins.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::time::Duration;

use serde::{Serialize, Serializer, ser::SerializeStruct};
use sha2::{Digest, Sha256};

use crate::{EventPattern, Name, Scenario, Spread, Step, What, as_nanos, as_nanos_if_there};

/// When a step begins: at some moment, or once something happens after it, and then
/// [`wait`](Self::wait) later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Start {
    /// The moment.
    pub from: Anchor,
    /// What has to happen from then on. The step begins at the moment itself if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    /// How much later it begins.
    #[serde(skip_serializing_if = "Span::is_nothing")]
    pub wait: Span,
}

/// The moment from which a step counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    /// This time since the start of the run.
    At(Span),
    /// Another step is over: the time that the file gives it has passed.
    After(Name),
    /// Another step begins.
    With(Name),
    /// For each one on its own, their part of another step is over.
    EachAfter(Name),
}

/// Something for which a step waits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct When {
    /// What has to happen.
    pub event: EventPattern,
    /// How many times. At least once.
    pub nth: u32,
    /// How long the step waits for it. Until the end of the run if absent.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub within: Option<Duration>,
}

/// A time, or a range from which the seed draws one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Span {
    /// The shortest.
    pub from: Duration,
    /// All are shorter than this, unless it is the same as [`from`](Self::from). Then there is only
    /// that one.
    pub to: Duration,
}

/// A time that was drawn from a range has to be told, and others are in the file.
impl Serialize for Span {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.is_fixed() {
            return as_nanos(&self.from, serializer);
        }
        let mut span = serializer.serialize_struct("Span", 2)?;
        span.serialize_field("from", &self.from.as_nanos())?;
        span.serialize_field("to", &self.to.as_nanos())?;
        span.end()
    }
}

impl Anchor {
    /// The step that has to begin first.
    #[must_use]
    pub const fn step(&self) -> Option<&Name> {
        match self {
            Self::At(_) => None,
            Self::After(step) | Self::With(step) | Self::EachAfter(step) => Some(step),
        }
    }
}

impl Span {
    /// Always this time.
    #[must_use]
    pub const fn fixed(time: Duration) -> Self {
        Self {
            from: time,
            to: time,
        }
    }

    /// Whether there is only one time in it.
    #[must_use]
    pub fn is_fixed(self) -> bool {
        self.from == self.to
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes a reference"
    )]
    fn is_nothing(&self) -> bool {
        self.to.is_zero()
    }

    /// The longest time in it.
    #[must_use]
    pub fn longest(self) -> Duration {
        if self.is_fixed() {
            self.to
        } else {
            self.to.saturating_sub(Duration::from_nanos(1))
        }
    }

    /// The time that the seed draws for this step. `purpose` tells the times of one step apart.
    ///
    /// It comes from a hash, so that it depends on nothing else in the scenario.
    #[must_use]
    pub fn draw(self, purpose: &str, seed: u64, step: &Name) -> Duration {
        if self.is_fixed() {
            return self.from;
        }
        let hash = Sha256::digest(format!("rusty-core step {step}/{purpose}/{seed}"));
        let bits = u64::from_be_bytes(std::array::from_fn(|i| hash[i]));
        let length = self.to.saturating_sub(self.from).as_nanos();
        let drawn = (u128::from(bits) * length) >> 64;
        let drawn = Duration::from_nanos(u64::try_from(drawn).unwrap_or(u64::MAX));
        self.from.saturating_add(drawn)
    }
}

/// The places of steps in an order in which each comes after the one that it names, and the lowest
/// numbers come first otherwise. `named` has the number of that step for each step. Those that wait
/// for each other in a circle, and those that wait for them, are missing.
pub(crate) fn in_order(named: &[Option<usize>]) -> Vec<usize> {
    let mut waiting = vec![Vec::new(); named.len()];
    let mut ready = BinaryHeap::new();
    for (number, other) in named.iter().enumerate() {
        match other.and_then(|other| waiting.get_mut(other)) {
            Some(behind) => behind.push(number),
            None => ready.push(Reverse(number)),
        }
    }
    let mut order = Vec::with_capacity(named.len());
    while let Some(Reverse(number)) = ready.pop() {
        order.push(number);
        ready.extend(
            std::mem::take(&mut waiting[number])
                .into_iter()
                .map(Reverse),
        );
    }
    order
}

impl Start {
    /// Whether a step that begins like this can do something at a moment at which the one that it
    /// names does something too, if that one spreads in this way.
    pub(crate) fn can_meet(&self, named: Spread) -> bool {
        let begins_with_it = matches!(self.from, Anchor::With(_) | Anchor::EachAfter(_));
        self.wait.from.is_zero() || (begins_with_it && named != Spread::Together)
    }
}

impl Step {
    const fn spread(&self) -> Spread {
        match &self.what {
            What::Phones { spread, .. } => *spread,
            _ => Spread::Together,
        }
    }
}

impl Scenario {
    /// Which step goes first if several do something at the same moment: the one with the lowest
    /// rank. It is the rank of each step, at the place of its number.
    ///
    /// A step comes after the one that it names, and others are in the order of their names.
    #[must_use]
    pub fn ranks(&self) -> Vec<u32> {
        let numbers = self.timeline.keys().zip(0..);
        let numbers: BTreeMap<&Name, usize> = numbers.collect();
        let named = self.timeline.values().map(|step| {
            let name = step.start.from.step()?;
            let other = self.timeline.get(name)?;
            // Otherwise, it would come after steps with which it has nothing to do.
            step.start
                .can_meet(other.spread())
                .then(|| numbers.get(name).copied())?
        });
        let order = in_order(&named.collect::<Vec<_>>());
        let mut ranks = vec![0; self.timeline.len()];
        for (rank, number) in (0..).zip(order) {
            ranks[number] = rank;
        }
        ranks
    }
}
