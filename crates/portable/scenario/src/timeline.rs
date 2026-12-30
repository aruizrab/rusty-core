//! What happens in a run: the steps of a scenario.

use std::collections::BTreeSet;
use std::time::Duration;

use rusty_core_codec::session::{BitRate, FiveQi};
use rusty_core_types::{Snssai, Tac, below};
use serde::{Deserialize, Serialize};

use crate::{Action, MessageFault, Name, Scenario, Span, Start, as_nanos, chance, is_off};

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
    /// These gNBs start, if they were off. If the step is undone, they are switched off.
    SwitchOn(Who),
    /// These gNBs let their phones go and are off then. If the step is undone, they start again.
    SwitchOff(Who),
    /// The members of whole groups come and go by themselves, so that so many are there on average.
    KeepOnline(Average),
    /// A slice is not there. No two steps take the same one away in the same place at the same
    /// time.
    WithdrawSlice(Withdrawal),
    /// The data sessions of a slice may do something else. No two steps are about the same slice
    /// at the same time.
    ChangePolicy(PolicyChange),
    /// All phones may use something else in all their data sessions together. No two steps do that
    /// at the same time.
    ChangePhoneRate(PhoneRate),
}

/// How many phones or gNBs of some groups are there on average. Each of them comes and goes by itself,
/// after random times that follow an exponential distribution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Average {
    /// Whole groups. All steps that keep an average for one of them do so for the same ones.
    pub who: Who,
    /// The lowest average.
    pub from: Part,
    /// The highest one. Either both are shares, or both are numbers.
    pub to: Part,
    /// Whether they are gNBs, and not phones.
    pub are_gnbs: bool,
    /// How long one is there before it leaves, on average.
    #[serde(serialize_with = "as_nanos")]
    pub stay: Duration,
    /// How many percent of those who leave do so without a word.
    pub abrupt: u8,
    /// How long the average takes to get to a new value.
    #[serde(serialize_with = "as_nanos")]
    pub ramp: Duration,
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
    pub profiles: Vec<Name>,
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

/// How the recording of a run calls a step.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a question of its own about the step"
)]
pub struct NamedStep {
    /// Its name in the scenario.
    pub name: String,
    /// Whether it is a fault.
    pub fault: bool,
    /// Whether what it does says itself that something strikes or misbehaves. Otherwise, the step
    /// is all that says so.
    pub shows_itself: bool,
    /// As [`Step::interferes`].
    pub interferes: bool,
    /// Whether it keeps an average. Then only chance decides whether something fails because of it.
    /// That is a fault each time, although the step is none.
    pub keeps_average: bool,
}

impl Step {
    /// Whether it gets in the way of nodes that do what they should, so that nobody can say what
    /// comes out of it.
    #[must_use]
    pub const fn interferes(&self) -> bool {
        match self.what {
            What::KeepOnline(Average {
                are_gnbs, abrupt, ..
            }) => are_gnbs && abrupt > 0,
            What::Messages(_) | What::Restart(_) | What::Disconnect(_) | What::Fail(_) => true,
            What::Phones { .. }
            | What::HandOver { .. }
            | What::SwitchOn(_)
            | What::SwitchOff(_)
            | What::WithdrawSlice(_)
            | What::ChangePolicy(_)
            | What::ChangePhoneRate(_) => false,
        }
    }
}

impl Part {
    /// One from this one to the other, which is the same kind of part: the average of a round of this
    /// step. Rounds count from 1.
    #[must_use]
    pub fn draw(self, to: Self, seed: u64, step: &str, round: u32) -> Self {
        let purpose = match round {
            1 => format!("step {step}/average"),
            _ => format!("step {step}/average/{round}"),
        };
        let draw = |from: u32, to: u32| {
            let count = u64::from(to.saturating_sub(from)) + 1;
            let more = below(count, chance::bits(&purpose, seed, &"all"));
            from.saturating_add(u32::try_from(more).unwrap_or_default())
        };
        match (self, to) {
            (Self::Share(from), Self::Share(to)) => {
                let share = draw(from.into(), to.into());
                Self::Share(u8::try_from(share).unwrap_or(to))
            }
            (Self::Count(from), Self::Count(to)) => Self::Count(draw(from, to)),
            (from, _) => from,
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
    /// How the recording calls each step, at the place of its number.
    #[must_use]
    pub fn named_steps(&self) -> Vec<NamedStep> {
        let steps = self.timeline.iter();
        let steps = steps.map(|(name, step)| NamedStep {
            name: name.to_string(),
            fault: step.fault,
            interferes: step.interferes(),
            keeps_average: matches!(step.what, What::KeepOnline(_)),
            shows_itself: match step.what {
                What::KeepOnline(_) => false,
                _ => step.interferes(),
            } || matches!(
                step.what,
                What::Phones {
                    action: Action::Misbehave(_),
                    ..
                }
            ),
        });
        steps.collect()
    }
}
