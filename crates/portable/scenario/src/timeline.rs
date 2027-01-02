//! What happens in a run: the steps of a scenario.

use std::time::Duration;

use rusty_core_codec::session::{BitRate, FiveQi, PriorityLevel};
use rusty_core_types::{
    Snssai, Tac, below,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use crate::{
    Action, Flow, FunctionLimits, LimitChange, Limited, LinkLimits, MessageFault, Name,
    ProfileName, Scenario, Span, Start, as_nanos, chance, is_off, limits,
};

/// Something that happens, under its name in [`Scenario::timeline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Step {
    /// When it begins.
    pub start: Start,
    /// After how long it is undone. Never if absent.
    #[serde(rename = "for", skip_serializing_if = "Option::is_none")]
    pub lasts: Option<Span>,
    /// Whether the recording marks what follows from it.
    pub fault: bool,
    /// Whether it is fine if it never begins.
    #[serde(skip_serializing_if = "is_off")]
    pub optional: bool,
    /// When each of those who do it does so, if there are no stages.
    pub spread: Spread,
    /// The parts in which they do it, if there are any. Each has more of them than the one before.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<Stage>,
    /// How the whole step repeats. A phone that misbehaves does that by itself instead, see
    /// [`Misbehavior`](crate::Misbehavior).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat: Option<Repeat>,
    /// What happens, and to whom.
    #[serde(rename = "do")]
    pub what: What,
}

/// What a step does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// Phones do something, or something happens to them.
    Phones {
        /// Which phones: names are keys of [`Scenario::every_phone`] or [`Scenario::groups`].
        who: Who,
        /// What each of them does.
        action: Action,
    },
    /// The gNB of each phone hands it over to another one (TS 23.502 §4.9.1).
    HandOver {
        /// Which phones.
        who: Who,
        /// The other gNB: a key of [`Scenario::gnbs`].
        to: Name,
    },
    /// The gNB of each phone has another one serve it too (TS 37.340 §10.2.2), or in place of the
    /// second one that it has (§10.5.2).
    AddSecondGnb {
        /// Which phones.
        who: Who,
        /// The other gNB: a key of [`Scenario::gnbs`].
        gnb: Name,
    },
    /// The second gNB of each phone serves it no longer (TS 37.340 §10.4.2).
    ReleaseSecondGnb(Who),
    /// Something happens to messages on their way.
    Messages(MessageFault),
    /// Core functions or gNBs lose their state and start again.
    Restart(Who),
    /// The N2 associations of these gNBs are lost. If the step is undone after some time, they stay away
    /// until then.
    Disconnect(Who),
    /// These gNBs are off from one moment to the next. If the step is undone, they start again without
    /// their state.
    Fail(Who),
    /// The signal of these gNBs gets weaker. If the step is undone, it gets as strong as before.
    Weaken {
        /// Which gNBs.
        who: Who,
        /// How much weaker than usual it is then.
        by: Decibels,
        /// How long that takes, in a straight line.
        #[serde(serialize_with = "as_nanos")]
        ramp: Duration,
    },
    /// A slice is not there. No two steps take the same one away in the same place at the same
    /// time.
    WithdrawSlice(Withdrawal),
    /// The data sessions of a slice may do something else. No two steps are about the same slice
    /// at the same time.
    ChangePolicy(PolicyChange),
    /// All phones may use something else in all their data sessions together. No two steps do that
    /// at the same time.
    ChangePhoneRate(PhoneRate),
    /// Some streams of phones get flows of their own.
    ChangeFlows(FlowChange),
    /// A cell or links carry something else. If several steps change the same number, the one that began last counts.
    ChangeLimits(LimitChange),
}

/// How much weaker something gets, in whole dB, or a range from which the seed draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Decibels {
    /// The least.
    pub from: u8,
    /// The same, or what it always stays below.
    pub to: u8,
}

impl Decibels {
    /// Always so much.
    #[must_use]
    pub const fn fixed(number: u8) -> Self {
        Self {
            from: number,
            to: number,
        }
    }

    /// So much from the first up to the second.
    #[must_use]
    pub const fn between(from: u8, to: u8) -> Self {
        Self { from, to }
    }

    /// What the seed draws for this step, in hundredths of a dB. See [`Span::draw`].
    #[must_use]
    pub fn draw(self, purpose: &str, seed: u64, step: &str) -> u16 {
        let [from, to] = [self.from, self.to].map(|number| u64::from(number) * 100);
        let bits = chance::bits(&format!("step {step}/{purpose}"), seed, &"all");
        let drawn = from + below(to.saturating_sub(from), bits);
        u16::try_from(drawn).unwrap_or(u16::MAX)
    }
}

/// Who does a step. They are chosen when it begins, and have to fit to everything here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Who {
    /// One of these, or a phone of one of these groups. Any phone if empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub of: Vec<Name>,
    /// A phone with one of these profiles, sorted. Any if empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<ProfileName>,
    /// A phone with one of these contracts, sorted. Any if empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<Name>,
    /// A phone that uses one of these gNBs at that moment. Any if empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub at_gnb: Vec<Name>,
    /// Somebody who has begun this other step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<Name>,
    /// Somebody who has not begun this other step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub except: Option<Name>,
    /// How many of all those. All if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<Part>,
}

/// How many of several phones or nodes. The seed and the name of the step decide which ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// Each one with this chance in percent.
    Share(u8),
    /// Exactly so many, or all if there are fewer.
    Count(u32),
}

/// How a step spreads over those who do it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Spread {
    /// All at once.
    #[default]
    Together,
    /// One after the other, always with this time in between.
    Gap(#[serde(serialize_with = "as_nanos")] Duration),
    /// Each at a random time of its own before this much has passed.
    Over(#[serde(serialize_with = "as_nanos")] Duration),
}

/// One of the parts in which a step happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Stage {
    /// How many have done the step once this stage is over, with those of the stages before.
    pub until: Part,
    /// How long after the stage before it begins. Zero for the first one.
    pub wait: Span,
    /// When each of those who are new does it.
    pub spread: Spread,
}

/// How a step repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Repeat {
    /// The time from the beginning of one round to that of the next.
    #[serde(serialize_with = "as_nanos")]
    pub every: Duration,
    /// How many rounds there are. Until the end of the run if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<u32>,
}

/// A slice that is not there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Withdrawal {
    /// The slice, one of [`Network::slices`](crate::Network::slices).
    pub slice: Snssai,
    /// The tracking areas where it goes away. Everywhere if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracking_areas: Option<BTreeSet<Tac>>,
}

/// What the data sessions of a slice may do instead. What is absent stays as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct PolicyChange {
    /// The slice, one of [`Network::slices`](crate::Network::slices).
    pub slice: Snssai,
    /// The most that a data session may send.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uplink: Option<BitRate>,
    /// The most that it may receive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downlink: Option<BitRate>,
    /// How its traffic is treated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_qi: Option<FiveQi>,
    /// When it is its turn in a full cell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serving_priority: Option<PriorityLevel>,
}

/// What all data sessions of a phone may use together instead. What is absent stays as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct PhoneRate {
    /// The most that they may send.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uplink: Option<BitRate>,
    /// The most that they may receive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downlink: Option<BitRate>,
}

/// Which streams have flows of their own instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct FlowChange {
    /// Only in data sessions of this slice, one of [`Network::slices`](crate::Network::slices). In all if
    /// absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slice: Option<Snssai>,
    /// These are added, or replace those with the same name. A stream in one of them is in no other
    /// flow any more.
    pub flows: BTreeMap<Name, Flow>,
}

/// A rate that a step sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RateChange {
    /// That of each data session of a slice.
    Sessions(PolicyChange),
    /// That of all data sessions of a phone together.
    Phones(PhoneRate),
    /// Those of flows of their own.
    Flows(FlowChange),
}

/// How the recording of a run calls a step.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a question of its own, and all combinations can occur"
)]
pub struct NamedStep {
    /// Its name in the scenario.
    pub name: String,
    /// Whether it is a fault.
    pub fault: bool,
    /// Whether what it does says itself that something strikes or misbehaves. Otherwise, the step
    /// is all that says so.
    pub shows_itself: bool,
    /// The limit that it changes, if it does that.
    pub limits: Option<LimitChange>,
    /// The rate that it sets, if it does that.
    pub rates: Option<RateChange>,
    /// As [`Step::interferes`], but not if it changes a limit.
    pub interferes: bool,
    /// Whether it gives phones other traffic.
    pub changes_traffic: bool,
}

impl Step {
    /// The rate that it sets, if it does that.
    #[must_use]
    pub fn sets_rate(&self) -> Option<RateChange> {
        match &self.what {
            What::ChangePolicy(change) if change.uplink.is_some() || change.downlink.is_some() => {
                Some(RateChange::Sessions(change.clone()))
            }
            What::ChangePhoneRate(rate) => Some(RateChange::Phones(rate.clone())),
            What::ChangeFlows(change) => Some(RateChange::Flows(change.clone())),
            _ => None,
        }
    }

    /// Whether it gets in the way of nodes that do what they should, so that nobody can say what
    /// comes out of it.
    #[must_use]
    pub const fn interferes(&self) -> bool {
        match self.what {
            What::Messages(_)
            | What::Restart(_)
            | What::Disconnect(_)
            | What::Fail(_)
            | What::Weaken { .. }
            | What::ChangeLimits(_) => true,
            What::Phones { .. }
            | What::HandOver { .. }
            | What::AddSecondGnb { .. }
            | What::ReleaseSecondGnb(_)
            | What::WithdrawSlice(_)
            | What::ChangePolicy(_)
            | What::ChangePhoneRate(_)
            | What::ChangeFlows(_) => false,
        }
    }
}

impl Spread {
    /// The latest possible moment at which one of so many begins, counted from the beginning of
    /// the step. The end of `over` itself is not one.
    pub(crate) fn longest(self, count: u32) -> Duration {
        match self {
            Self::Together => Duration::ZERO,
            Self::Gap(gap) => gap.saturating_mul(count.saturating_sub(1)),
            Self::Over(time) => time.saturating_sub(Duration::from_nanos(1)),
        }
    }
}

impl Who {
    /// All of these.
    #[must_use]
    pub fn all_of(of: Vec<Name>) -> Self {
        Self {
            of,
            ..Self::default()
        }
    }
}

impl Scenario {
    /// Whether something in the network has a limit or a long delay, from the start or because of a step, so that nobody
    /// can say how a run ends. Short delays change only when things happen.
    #[must_use]
    pub fn has_limits(&self) -> bool {
        let mut steps = self.timeline.values();
        self.starts_with_limits()
            || steps
                .any(|step| matches!(&step.what, What::ChangeLimits(change) if change.sets_limit()))
    }

    /// Whether phones, gNBs and UPFs keep to the rates that the core tells them, and drop what is more (ADR 23). In
    /// a scenario that says nothing about rates, nobody does.
    #[must_use]
    pub fn enforces_rates(&self) -> bool {
        let mut steps = self.timeline.values();
        !self.contracts.is_empty() || steps.any(|step| step.sets_rate().is_some())
    }

    /// The same as [`Self::has_limits`], but only from the start.
    #[must_use]
    pub fn starts_with_limits(&self) -> bool {
        let own = self.gnbs.values().filter_map(|gnb| gnb.limits.as_ref());
        let mut limits = own.chain([&self.limits.all]);
        limits.any(Limited::limits_something)
            || self.links_of_upfs().any(LinkLimits::limits_something)
            || (self.limits.functions.values()).any(FunctionLimits::limits_something)
    }

    /// What the links of UPFs with limits of their own can carry. What a gNB says about them is among its own limits.
    fn links_of_upfs(&self) -> impl Iterator<Item = &LinkLimits> {
        let upfs = self.network.upfs.values();
        let own = upfs.filter_map(|upf| upf.limits.as_ref());
        own.flat_map(|own| own.links.values())
    }

    /// How long it can take, because of short [delays](crate::LinkLimits::delay), until everything is done that follows
    /// from an order to a phone. Zero without them, and also if other limits hold from the start, because then nobody can
    /// say what happens. If a step sets one, this is about the time before it.
    #[must_use]
    pub fn settles_within(&self) -> Duration {
        if self.starts_with_limits() {
            return Duration::ZERO;
        }
        let own = self.gnbs.values().filter_map(|gnb| gnb.limits.as_ref());
        let usual = own.chain([&self.limits.all]).flat_map(Limited::delays);
        let steps = self.timeline.values();
        let new = steps.filter_map(|step| match &step.what {
            What::ChangeLimits(change) => change.new_delay(),
            _ => None,
        });
        let of_upfs = self.links_of_upfs().filter_map(|link| link.delay);
        limits::settles_within(usual.chain(of_upfs).chain(new))
    }

    /// How the recording calls each step, at the place of its number.
    #[must_use]
    pub fn named_steps(&self) -> Vec<NamedStep> {
        let steps = self.timeline.iter();
        let steps = steps.map(|(name, step)| NamedStep {
            name: name.to_string(),
            fault: step.fault,
            limits: match &step.what {
                What::ChangeLimits(change) => Some(change.clone()),
                _ => None,
            },
            rates: step.sets_rate(),
            interferes: step.interferes() && !matches!(step.what, What::ChangeLimits(_)),
            changes_traffic: matches!(
                step.what,
                What::Phones {
                    action: Action::ChangeTraffic(_) | Action::Behave(_),
                    ..
                }
            ),
            shows_itself: match step.what {
                What::Phones {
                    action: Action::Misbehave(_),
                    ..
                } => true,
                What::ChangeLimits(_) => false,
                _ => step.interferes(),
            },
        });
        steps.collect()
    }
}
