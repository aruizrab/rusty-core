//! What a network can carry (ADR 22). What is absent has no limit, and takes no time.

use std::collections::BTreeMap;
use std::time::Duration;

use rusty_core_codec::session::BitRate;
use serde::{Serialize, Serializer};

use crate::{FaultInterface, Name, as_nanos, as_nanos_if_there};

/// After how long something that waits makes a limit full, if the scenario does not say it. This is our choice.
const FULL_AFTER: Duration = Duration::from_millis(100);

/// The limits of a scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct NetworkLimits {
    /// What holds for each gNB without [limits of its own](crate::Gnb::limits), and for the links between others.
    #[serde(flatten)]
    pub all: Limited,
    /// The core functions that need time.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub functions: BTreeMap<Name, FunctionLimits>,
    /// A limit is full when it drops something, or when something waits there for longer than this.
    #[serde(serialize_with = "as_nanos", skip_serializing_if = "is_usual")]
    pub full_after: Duration,
}

/// What a cell and links can carry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Limited {
    /// Each cell.
    #[serde(skip_serializing_if = "CellLimits::is_empty")]
    pub cell: CellLimits,
    /// Each link on these interfaces, and each of its directions for itself. Never [`FaultInterface::Radio`].
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<FaultInterface, LinkLimits>,
}

/// What a cell can carry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct CellLimits {
    /// The rate to phones with the best signal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downlink: Option<BitRate>,
    /// The rate from such phones.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uplink: Option<BitRate>,
    /// How long everything takes from when it is sent until it arrives.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub delay: Option<Duration>,
    /// How many octets of a phone can wait in each direction.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<u64>,
    /// The most phones that can be connected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phones: Option<u32>,
}

/// What each direction of a link can carry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct LinkLimits {
    /// Its rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<BitRate>,
    /// How long everything takes from when it is sent until it arrives.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub delay: Option<Duration>,
    /// How many octets can wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<u64>,
}

/// What a core function can do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct FunctionLimits {
    /// How many messages it handles at the same time. Any number if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_once: Option<u32>,
    /// How long it needs for each message.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub time: Option<Duration>,
    /// The same for those with one of these names in the event tables, in the order of the names.
    #[serde(
        serialize_with = "each_as_nanos",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub times: Vec<(String, Duration)>,
    /// How many messages can wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<u32>,
    /// What a UPF does with user packets.
    #[serde(skip_serializing_if = "UserPlaneLimits::is_empty")]
    pub user_plane: UserPlaneLimits,
}

/// What a UPF can do with user packets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct UserPlaneLimits {
    /// How many in a second.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packets: Option<u64>,
    /// How much.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<BitRate>,
    /// How many octets can wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<u64>,
}

/// What a step changes for a while. What is absent stays as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitChange {
    /// The cell of a gNB.
    Cell {
        /// The gNB.
        gnb: Name,
        /// What changes.
        #[serde(flatten)]
        change: CellChange,
    },
    /// Links.
    Links {
        /// Their interface. Never [`FaultInterface::Radio`].
        interface: FaultInterface,
        /// Only what this node sends. Any if absent.
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<Name>,
        /// Only what goes to this node. Any if absent.
        #[serde(skip_serializing_if = "Option::is_none")]
        to: Option<Name>,
        /// What changes.
        #[serde(flatten)]
        change: LinkChange,
    },
    /// A core function.
    Function {
        /// Its name.
        function: Name,
        /// What changes.
        #[serde(flatten)]
        change: FunctionChange,
    },
}

/// What changes in a cell. The keys are those of [`CellLimits`].
#[expect(missing_docs, reason = "the same as in the limits")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct CellChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downlink: Option<NewLimit<BitRate>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uplink: Option<NewLimit<BitRate>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay: Option<NewLimit<Duration>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<NewLimit<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phones: Option<NewLimit<u32>>,
}

/// What changes on a link. The keys are those of [`LinkLimits`].
#[expect(missing_docs, reason = "the same as in the limits")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct LinkChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<NewLimit<BitRate>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay: Option<NewLimit<Duration>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<NewLimit<u64>>,
}

/// What changes in a core function. The keys are those of [`FunctionLimits`].
#[expect(missing_docs, reason = "the same as in the limits")]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct FunctionChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_once: Option<NewLimit<u32>>,
    /// A share also counts for the messages that have a time of their own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<NewLimit<Duration>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<NewLimit<u32>>,
    #[serde(skip_serializing_if = "UserPlaneChange::is_empty")]
    pub user_plane: UserPlaneChange,
}

/// What changes for the user packets in a UPF. The keys are those of [`UserPlaneLimits`].
#[expect(missing_docs, reason = "the same as in the limits")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct UserPlaneChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packets: Option<NewLimit<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<NewLimit<BitRate>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<NewLimit<u64>>,
}

/// What a limit is while a step holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NewLimit<T> {
    /// So many percent of what holds without any step.
    Share(u16),
    /// This.
    Is(T),
    /// There is no limit.
    None,
}

/// A number that can have a limit.
pub trait Quantity: Copy {
    /// This many percent of it, rounded down, but never nothing.
    #[must_use]
    fn share(self, percent: u16) -> Self;
}

impl Default for NetworkLimits {
    fn default() -> Self {
        Self {
            all: Limited::default(),
            functions: BTreeMap::new(),
            full_after: FULL_AFTER,
        }
    }
}

impl NetworkLimits {
    /// The hash of a scenario without limits does not have them.
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Limited {
    /// Whether nothing has a limit.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl LimitChange {
    /// Whether it limits something that had no limit. A share only is of a limit that there is.
    #[must_use]
    pub fn sets_limit(&self) -> bool {
        match self {
            Self::Cell { change, .. } => !CellLimits::default().changed(change).is_empty(),
            Self::Links { change, .. } => {
                LinkLimits::default().changed(change) != LinkLimits::default()
            }
            Self::Function { change, .. } => {
                let FunctionChange {
                    at_once,
                    time,
                    queue,
                    user_plane,
                } = change;
                is_new(*at_once)
                    || is_new(*time)
                    || is_new(*queue)
                    || is_new(user_plane.packets)
                    || is_new(user_plane.rate)
                    || is_new(user_plane.queue)
            }
        }
    }
}

const fn is_new<T: Copy>(change: Option<NewLimit<T>>) -> bool {
    matches!(change, Some(NewLimit::Is(_)))
}

impl CellLimits {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// What holds instead while a step changes this.
    #[must_use]
    pub fn changed(self, by: &CellChange) -> Self {
        Self {
            downlink: change(self.downlink, by.downlink),
            uplink: change(self.uplink, by.uplink),
            delay: change(self.delay, by.delay),
            queue: change(self.queue, by.queue),
            phones: change(self.phones, by.phones),
        }
    }
}

impl LinkLimits {
    /// What holds instead while a step changes this.
    #[must_use]
    pub fn changed(self, by: &LinkChange) -> Self {
        Self {
            rate: change(self.rate, by.rate),
            delay: change(self.delay, by.delay),
            queue: change(self.queue, by.queue),
        }
    }
}

impl UserPlaneLimits {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl UserPlaneChange {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

fn change<T: Quantity>(usual: Option<T>, by: Option<NewLimit<T>>) -> Option<T> {
    match by {
        None => usual,
        Some(NewLimit::Share(percent)) => usual.map(|usual| usual.share(percent)),
        Some(NewLimit::Is(new)) => Some(new),
        Some(NewLimit::None) => None,
    }
}

impl Quantity for u64 {
    fn share(self, percent: u16) -> Self {
        let share = u128::from(self) * u128::from(percent) / 100;
        Self::try_from(share).unwrap_or(Self::MAX).max(1)
    }
}

impl Quantity for u32 {
    fn share(self, percent: u16) -> Self {
        Self::try_from(u64::from(self).share(percent)).unwrap_or(Self::MAX)
    }
}

impl Quantity for BitRate {
    fn share(self, percent: u16) -> Self {
        Self::new(self.get().share(percent)).unwrap_or(Self::MAX)
    }
}

impl Quantity for Duration {
    fn share(self, percent: u16) -> Self {
        self * u32::from(percent) / 100
    }
}

fn each_as_nanos<S: Serializer>(
    times: &[(String, Duration)],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(times.iter().map(|(name, time)| (name, time.as_nanos())))
}

fn is_usual(full_after: &Duration) -> bool {
    *full_after == FULL_AFTER
}
