//! What a network can carry (ADR 22). What is absent has no limit, and takes no time.

use std::iter;
use std::time::Duration;

use rusty_core_codec::session::BitRate;
use rusty_core_types::{Random, collections::BTreeMap};
use serde::{Serialize, Serializer};

use crate::{FaultInterface, Name, Scenario, UpfLimits, What, as_nanos, as_nanos_if_there};

/// After how long something that waits makes a limit full, if the scenario does not say it. This is our choice.
const FULL_AFTER: Duration = Duration::from_millis(100);

/// The octets that the queue of a link, a cell or a UPF has at least. Our choice: the longest packet, with the headers of a
/// tunnel, fits into any queue.
pub const MIN_QUEUE: u64 = 2_000;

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
    /// How much of the real place this is. All other numbers are already so much of what the file says.
    #[serde(skip_serializing_if = "Scale::is_whole")]
    pub scale: Scale,
}

/// How many of the phones of a real place a scenario has, from 0.001% to all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Scale(u32);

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
    /// How long everything takes from when it is sent until it arrives, in nanoseconds.
    #[serde(
        serialize_with = "delay_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub delay: Option<Random>,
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
    /// How long everything takes from when it is sent until it arrives, in nanoseconds.
    #[serde(
        serialize_with = "delay_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub delay: Option<Random>,
    /// How many octets can wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<u64>,
}

/// The most that phones stay away that a full AMF turns away, if the file does not say it. That is our choice: 15 to
/// 30 minutes is also what phones choose by themselves if nothing protects what they are told (TS 24.008 table 11.3a).
pub const BACK_OFF: Duration = Duration::from_mins(30);

/// How long the AMF waits before it asks the gNBs to turn away more or fewer phones, if the file does not say it. That
/// is our choice.
pub const ASK_GNBS: Duration = Duration::from_secs(1);

/// How long another function waits then before it asks others to hold back more or less, if a scenario does not say it.
/// Our choice.
pub const TELL_OTHERS: Duration = Duration::from_secs(1);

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
    /// The most that phones stay away that the AMF turns away while it is full, or wait for a data session that the SMF
    /// refuses then. Zero if it turns nobody away.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub back_off: Option<Duration>,
    /// How long the AMF waits, while it is full and until it has recovered, before it asks the gNBs to turn away more or
    /// fewer phones. Zero if it does not ask them.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub ask_gnbs: Option<Duration>,
    /// How long another function waits then before its answers ask others to hold back more or less. Zero if they do not
    /// ask that.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub tell_others: Option<Duration>,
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

impl Scenario {
    /// The most that any cell ever carries, up and down, in bits each second. `None` if one has no limit.
    pub(crate) fn largest_cell(&self) -> [Option<u64>; 2] {
        let steps = || {
            self.timeline.values().filter_map(|step| match &step.what {
                What::ChangeLimits(LimitChange::Cell { change, .. }) => Some(change),
                _ => None,
            })
        };
        let most = |usual: fn(&CellLimits) -> Option<BitRate>,
                    new: fn(&CellChange) -> Option<NewLimit<BitRate>>| {
            let limits = self.gnbs.values().map(|gnb| gnb.limits.as_ref());
            let limits = limits.map(|own| usual(&own.unwrap_or(&self.limits.all).cell));
            let usual = limits.reduce(|one, other| one.zip(other).map(|(a, b)| a.max(b)));
            let usual = usual??;
            steps().filter_map(new).try_fold(usual.get(), |most, new| {
                Some(most.max(match new {
                    NewLimit::Share(percent) => usual.share(percent).get(),
                    NewLimit::Is(rate) => rate.get(),
                    NewLimit::None => return None,
                }))
            })
        };
        [
            most(|cell| cell.uplink, |change| change.uplink),
            most(|cell| cell.downlink, |change| change.downlink),
        ]
    }

    /// Whether some cell has a rate, at least for a while.
    pub(crate) fn has_limited_cell(&self) -> bool {
        let gnbs = self.gnbs.values().filter_map(|gnb| gnb.limits.as_ref());
        let mut limits = iter::once(&self.limits.all).chain(gnbs);
        let mut steps = self.timeline.values();
        limits.any(|limits| limits.cell.downlink.is_some() || limits.cell.uplink.is_some())
            || steps.any(|step| match &step.what {
                What::ChangeLimits(LimitChange::Cell { change, .. }) => {
                    change.downlink.is_some() || change.uplink.is_some()
                }
                _ => false,
            })
    }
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
    #[serde(
        serialize_with = "new_delay_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub delay: Option<NewLimit<Random>>,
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
    #[serde(
        serialize_with = "new_delay_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub delay: Option<NewLimit<Random>>,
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
            scale: Scale::WHOLE,
        }
    }
}

impl NetworkLimits {
    /// The hash of a scenario without limits does not have them.
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Scale {
    /// All of them.
    pub const WHOLE: Self = Self(100_000);

    /// So many of 100,000. `None` if that is nothing, or more than all.
    #[must_use]
    pub const fn new(parts: u32) -> Option<Self> {
        if parts == 0 || parts > Self::WHOLE.0 {
            return None;
        }
        Some(Self(parts))
    }

    /// How many of 100,000 it is.
    #[must_use]
    pub const fn parts(self) -> u32 {
        self.0
    }

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde calls it like this"
    )]
    fn is_whole(&self) -> bool {
        *self == Self::WHOLE
    }

    /// So much of a number, rounded down, but never nothing.
    fn of(self, number: u64) -> u64 {
        let part = u128::from(number) * u128::from(self.0) / u128::from(Self::WHOLE.0);
        u64::try_from(part).unwrap_or(u64::MAX).max(1)
    }

    fn count(self, count: u32) -> u32 {
        u32::try_from(self.of(count.into())).unwrap_or(u32::MAX)
    }

    fn rate(self, rate: BitRate) -> BitRate {
        BitRate::new(self.of(rate.get())).unwrap_or(BitRate::MAX)
    }

    /// The longest packet still fits.
    fn queue(self, octets: u64) -> u64 {
        self.of(octets).max(MIN_QUEUE).min(octets)
    }
}

/// Makes a limit of a real place smaller, for fewer phones.
pub(crate) trait Scaled {
    /// Everything that all phones share.
    fn scale(&mut self, scale: Scale);
}

impl<T: Copy> NewLimit<T> {
    /// A share is of something that is smaller already.
    fn map(self, change: impl FnOnce(T) -> T) -> Self {
        match self {
            Self::Is(value) => Self::Is(change(value)),
            Self::Share(_) | Self::None => self,
        }
    }
}

impl Scaled for NetworkLimits {
    fn scale(&mut self, scale: Scale) {
        self.scale = scale;
        self.all.scale(scale);
        for limits in self.functions.values_mut() {
            limits.queue = limits.queue.map(|queue| scale.count(queue));
            let packets = &mut limits.user_plane;
            packets.packets = packets.packets.map(|packets| scale.of(packets));
            packets.rate = packets.rate.map(|rate| scale.rate(rate));
            packets.queue = packets.queue.map(|queue| scale.queue(queue));
        }
    }
}

impl Scaled for Limited {
    fn scale(&mut self, scale: Scale) {
        let cell = &mut self.cell;
        cell.downlink = cell.downlink.map(|rate| scale.rate(rate));
        cell.uplink = cell.uplink.map(|rate| scale.rate(rate));
        cell.phones = cell.phones.map(|phones| scale.count(phones));
        for link in self.links.values_mut() {
            link.scale(scale);
        }
    }
}

impl Scaled for UpfLimits {
    fn scale(&mut self, scale: Scale) {
        for link in self.links.values_mut().chain(self.n3_to.values_mut()) {
            link.scale(scale);
        }
    }
}

impl Scaled for LinkLimits {
    fn scale(&mut self, scale: Scale) {
        self.rate = self.rate.map(|rate| scale.rate(rate));
        self.queue = self.queue.map(|queue| scale.queue(queue));
    }
}

impl Scaled for LimitChange {
    fn scale(&mut self, scale: Scale) {
        let rate = |new: Option<NewLimit<_>>| new.map(|new| new.map(|rate| scale.rate(rate)));
        let queue = |new: Option<NewLimit<_>>| new.map(|new| new.map(|queue| scale.queue(queue)));
        let count = |new: Option<NewLimit<_>>| new.map(|new| new.map(|count| scale.count(count)));
        match self {
            Self::Cell { change, .. } => {
                change.downlink = rate(change.downlink);
                change.uplink = rate(change.uplink);
                change.phones = count(change.phones);
            }
            Self::Links { change, .. } => {
                change.rate = rate(change.rate);
                change.queue = queue(change.queue);
            }
            Self::Function { change, .. } => {
                change.queue = count(change.queue);
                let packets = &mut change.user_plane;
                packets.packets = packets
                    .packets
                    .map(|new| new.map(|packets| scale.of(packets)));
                packets.rate = rate(packets.rate);
                packets.queue = queue(packets.queue);
            }
        }
    }
}

impl Limited {
    /// Whether it says nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether it can change how a run ends. [Short](LONGEST_SHORT) delays do not.
    #[must_use]
    pub(crate) fn limits_something(&self) -> bool {
        self.cell.limits_something() || self.links.values().any(LinkLimits::limits_something)
    }

    pub(crate) fn delays(&self) -> impl Iterator<Item = Random> {
        let links = self.links.values().map(|link| link.delay);
        links.chain([self.cell.delay]).flatten()
    }
}

impl LimitChange {
    /// Whether it can change how a run ends where nothing had a limit. A share only is of a limit that there is, but
    /// a larger share of a short delay can be a long one.
    #[must_use]
    pub fn sets_limit(&self) -> bool {
        let limits_something = match self {
            Self::Cell { change, .. } => CellLimits::default().changed(change).limits_something(),
            Self::Links { change, .. } => LinkLimits::default().changed(change).limits_something(),
            Self::Function { change, .. } => {
                let new_time = match change.time {
                    Some(NewLimit::Is(time)) => Some(time),
                    _ => None,
                };
                new_time.is_some_and(|time| !time.is_zero())
                    || is_new(change.user_plane.packets)
                    || is_new(change.user_plane.rate)
            }
        };
        let is_longer = matches!(self.delay(), Some(NewLimit::Share(percent)) if percent > 100);
        limits_something || is_longer
    }

    const fn delay(&self) -> Option<NewLimit<Random>> {
        match self {
            Self::Cell { change, .. } => change.delay,
            Self::Links { change, .. } => change.delay,
            Self::Function { .. } => None,
        }
    }

    /// The delay that it sets.
    pub(crate) const fn new_delay(&self) -> Option<Random> {
        match self.delay() {
            Some(NewLimit::Is(delay)) => Some(delay),
            _ => None,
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

    /// Whether it can make a difference. Nothing waits in a queue without a rate.
    fn limits_something(&self) -> bool {
        let has_rate = self.downlink.is_some() || self.uplink.is_some();
        has_rate || self.phones.is_some() || is_long(self.delay)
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
    /// See [`CellLimits::limits_something`].
    pub(crate) fn limits_something(&self) -> bool {
        self.rate.is_some() || is_long(self.delay)
    }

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

impl FunctionLimits {
    /// Whether it can make a difference. Without time for messages, it handles them all at once.
    pub(crate) fn limits_something(&self) -> bool {
        let mut times = self.times.iter();
        self.time.is_some_and(|time| !time.is_zero())
            || times.any(|(_, time)| !time.is_zero())
            || self.user_plane.packets.is_some()
            || self.user_plane.rate.is_some()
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

/// Delays that are practically never longer than this do not change how a run ends. It is far below every timer that
/// changes something: the shortest are 1 s, of the AMF and the AUSF, for up to six messages in a row. A satellite in
/// a geostationary orbit needs more.
const LONGEST_SHORT: Duration = Duration::from_millis(100);

fn is_long(delay: Option<Random>) -> bool {
    delay.is_some_and(|delay| longest(delay) > LONGEST_SHORT)
}

/// What only one of three million is longer than.
fn longest(delay: Random) -> Duration {
    Duration::from_nanos(delay.of_normal(5.0))
}

/// How long it can take until everything is done that follows from an order, such as to register, with these delays on
/// every interface. [Longer](LONGEST_SHORT) ones do not count. That is a generous estimate for 64 messages in a row, of which 16 are very late.
pub(crate) fn settles_within(delays: impl Iterator<Item = Random>) -> Duration {
    let of_one = |delay: Random| {
        let usual = Duration::from_nanos(delay.average()).saturating_mul(64);
        usual.saturating_add(longest(delay).saturating_mul(16))
    };
    let short = delays.filter(|delay| !is_long(Some(*delay)));
    short.map(of_one).max().unwrap_or_default()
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

/// Each number becomes this share. So does the average, and how much it varies.
impl Quantity for Random {
    fn share(self, percent: u16) -> Self {
        let of = |nanos| {
            let share = u128::from(nanos) * u128::from(percent) / 100;
            u64::try_from(share).unwrap_or(u64::MAX)
        };
        match self {
            Self::Fixed(nanos) => Self::Fixed(of(nanos)),
            Self::Uniform { from, to } => Self::Uniform {
                from: of(from),
                to: of(to),
            },
            Self::Exponential { average, at_most } => Self::Exponential {
                average: of(average),
                at_most: at_most.map(of),
            },
            Self::LogNormal {
                median,
                average,
                at_most,
            } => Self::LogNormal {
                median: of(median),
                average: of(average),
                at_most: at_most.map(of),
            },
        }
    }
}

/// One that is always the same is only a number, as in files from before others were possible, so their hash stays.
#[expect(clippy::ref_option, reason = "serde calls it like this")]
fn delay_if_there<S: Serializer>(delay: &Option<Random>, serializer: S) -> Result<S::Ok, S::Error> {
    match delay {
        Some(Random::Fixed(nanos)) => serializer.serialize_u64(*nanos),
        delay => delay.serialize(serializer),
    }
}

/// See [`delay_if_there`].
#[expect(clippy::ref_option, reason = "serde calls it like this")]
fn new_delay_if_there<S: Serializer>(
    delay: &Option<NewLimit<Random>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match delay {
        Some(NewLimit::Is(Random::Fixed(nanos))) => {
            NewLimit::Is(Duration::from_nanos(*nanos)).serialize(serializer)
        }
        delay => delay.serialize(serializer),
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
