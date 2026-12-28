//! What happens in a run: the steps of a scenario, and what they mean for each phone.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rusty_core_codec::session::{BitRate, FiveQi};
use rusty_core_types::{Snssai, Supi, Tac};
use serde::Serialize;

use crate::{
    Action, Group, MessageFault, Misbehavior, Name, OpenSession, Scenario, SessionType, Traffic,
    as_nanos, as_nanos_if_there,
    file::DEFAULT_SESSION,
    groups::{LAST_ANSWERS, is_real, random_time},
};

/// Something that happens, under its name in [`Scenario::timeline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Step {
    /// When it begins, as time since the start of the run.
    #[serde(serialize_with = "as_nanos")]
    pub at: Duration,
    /// After how long it is undone. Never if absent.
    #[serde(
        rename = "for",
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub lasts: Option<Duration>,
    /// Whether the recording marks what follows from it.
    pub fault: bool,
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
        /// A key of [`Scenario::every_phone`], or of [`Scenario::groups`] for all of a group.
        who: Name,
        /// What each of them does.
        action: Action,
        /// When each of them does it.
        spread: Spread,
    },
    /// Something happens to messages on their way.
    Messages(MessageFault),
    /// A core function or gNB loses its state and starts again.
    Restart(Name),
    /// The N2 association of this gNB is lost.
    Disconnect(Name),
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

/// What one phone does because of a step.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PhoneStep {
    /// Virtual time since the start of the run.
    pub at: Duration,
    /// The number of the step: its place among all names in [`Scenario::timeline`].
    pub step: u32,
    /// The phone it concerns: a key of [`Scenario::every_phone`].
    pub phone: Name,
    /// Whether no step says this, because phones of this group do it by themselves some time after
    /// they register.
    pub by_itself: bool,
    /// What happens.
    pub action: Action,
}

/// How the recording of a run calls a step.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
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
}

impl Step {
    /// When it is undone, as time since the start of the run.
    #[must_use]
    pub fn end(&self) -> Option<Duration> {
        self.lasts.map(|lasts| self.at.saturating_add(lasts))
    }

    /// Whether it gets in the way of nodes that do what they should, so that nobody can say what
    /// comes out of it.
    #[must_use]
    pub const fn interferes(&self) -> bool {
        match self.what {
            What::Messages(_) | What::Restart(_) | What::Disconnect(_) => true,
            What::Phones { .. }
            | What::WithdrawSlice(_)
            | What::ChangePolicy(_)
            | What::ChangePhoneRate(_) => false,
        }
    }
}

impl Spread {
    /// When the one with this position, from 0, begins, counted from the beginning of the step.
    fn delay(self, seed: u64, step: &Name, member: &Member<'_>) -> Duration {
        match self {
            Self::Together => Duration::ZERO,
            Self::Gap(gap) => gap.saturating_mul(member.index),
            Self::Over(time) => random_time(&format!("step {step}/over"), seed, member.supi, time),
        }
    }

    /// The latest possible [`delay`](Self::delay) among so many. The end of `over` itself is not a
    /// possible time.
    pub(crate) fn longest(self, count: u32) -> Duration {
        match self {
            Self::Together => Duration::ZERO,
            Self::Gap(gap) => gap.saturating_mul(count.saturating_sub(1)),
            Self::Over(time) => time.saturating_sub(Duration::from_nanos(1)),
        }
    }
}

/// A phone, as far as steps are concerned.
pub(crate) struct Member<'a> {
    name: &'a Name,
    supi: Supi,
    group: Option<(&'a Name, &'a Group)>,
    /// Its position in the group, from 0.
    index: u32,
}

impl<'a> Member<'a> {
    pub(crate) fn of(group_name: &'a Name, group: &'a Group, index: u32, name: &'a Name) -> Self {
        Self {
            name,
            supi: group.supi(index),
            group: Some((group_name, group)),
            index,
        }
    }
}

/// A step that phones do.
struct ByPhones<'a> {
    number: u32,
    name: &'a Name,
    at: Duration,
    /// Whether only one phone does it, which then waits for nobody.
    is_for_one: bool,
    spread: Spread,
    action: &'a Action,
}

impl ByPhones<'_> {
    fn start(&self, seed: u64, member: &Member<'_>) -> Duration {
        let delay = match self.spread {
            Spread::Gap(_) if self.is_for_one => Duration::ZERO,
            spread => spread.delay(seed, self.name, member),
        };
        self.at.saturating_add(delay)
    }
}

/// The steps of phones by whom they name, each time in the order of their names.
pub(crate) struct StepsByWho<'a> {
    seed: u64,
    steps: BTreeMap<&'a Name, Vec<ByPhones<'a>>>,
}

impl<'a> StepsByWho<'a> {
    pub(crate) fn new(scenario: &'a Scenario) -> Self {
        Self::with_numbers(scenario, scenario.timeline.keys().zip(0..))
    }

    /// `numbers` has every step once, in the order of their names.
    fn with_numbers(
        scenario: &'a Scenario,
        numbers: impl IntoIterator<Item = (&'a Name, u32)>,
    ) -> Self {
        let mut steps = BTreeMap::<_, Vec<_>>::new();
        for (step, (name, number)) in scenario.timeline.values().zip(numbers) {
            if let What::Phones {
                who,
                action,
                spread,
            } = &step.what
            {
                steps.entry(who).or_default().push(ByPhones {
                    number,
                    name,
                    at: step.at,
                    is_for_one: !scenario.groups.contains_key(who),
                    spread: *spread,
                    action,
                });
            }
        }
        Self {
            seed: scenario.seed,
            steps,
        }
    }

    /// What this phone does and when, in order. Steps at the same time are in the order of their
    /// numbers.
    fn of(&self, member: &Member<'_>) -> Vec<(Duration, &ByPhones<'a>)> {
        let group = member.group.and_then(|(name, _)| self.steps.get(name));
        let own = self.steps.get(member.name);
        let steps = group.into_iter().chain(own).flatten();
        let mut steps: Vec<_> = steps
            .map(|step| (step.start(self.seed, member), step))
            .collect();
        steps.sort_by_key(|(at, step)| (*at, step.number));
        steps
    }

    /// When this phone registers for the first time, if it does.
    pub(crate) fn first_registration(&self, member: &Member<'_>) -> Option<Duration> {
        let steps = self.of(member).into_iter();
        let mut registrations = steps.filter(|(_, step)| *step.action == Action::Register);
        registrations.next().map(|(at, _)| at)
    }
}

impl Scenario {
    /// Everything that phones do, in order.
    ///
    /// What a phone does depends only on the seed, the step, its group and its own identity.
    ///
    /// # Panics
    ///
    /// Never for a scenario that comes unchanged from [`Scenario::parse`].
    #[must_use]
    pub fn every_step(&self) -> Vec<PhoneStep> {
        self.steps_of(&StepsByWho::new(self), |_| true)
    }

    /// The same for the phones that these steps name, by themselves or with their group. `numbers`
    /// has every step of the scenario, and says which one is first at the same time.
    pub(crate) fn steps_of_named(
        &self,
        numbers: &BTreeMap<Name, u32>,
        steps: &BTreeMap<Name, Step>,
    ) -> Vec<PhoneStep> {
        let numbers = numbers.iter().map(|(name, number)| (name, *number));
        let named = steps.values().filter_map(|step| match &step.what {
            What::Phones { who, .. } => Some(who),
            _ => None,
        });
        let named: BTreeSet<_> = named.collect();
        self.steps_of(&StepsByWho::with_numbers(self, numbers), |name| {
            named.contains(name)
        })
    }

    /// `is_named` gets the names of phones, and of groups if it is for all phones in them.
    fn steps_of(
        &self,
        by_who: &StepsByWho<'_>,
        is_named: impl Fn(&Name) -> bool,
    ) -> Vec<PhoneStep> {
        let mut steps = Vec::new();
        for (name, phone) in self.phones.iter().filter(|(name, _)| is_named(name)) {
            let member = Member {
                name,
                supi: phone.supi,
                group: None,
                index: 0,
            };
            self.add_steps(by_who, &member, &mut steps);
        }
        for (group_name, group) in &self.groups {
            let is_for_all = is_named(group_name);
            for index in 0..group.count {
                let name = group_name.of_phone(index);
                if is_for_all || is_named(&name) {
                    let member = Member::of(group_name, group, index, &name);
                    self.add_steps(by_who, &member, &mut steps);
                }
            }
        }
        // This keeps the order of phones, and of what one phone does in one step.
        steps.sort_by_key(|step| (step.at, step.step));
        steps
    }

    /// Adds what the timeline tells one phone, and what it does by itself after that.
    fn add_steps(&self, by_who: &StepsByWho<'_>, member: &Member<'_>, all: &mut Vec<PhoneStep>) {
        let steps = by_who.of(member);
        let group = member.group.map(|(_, group)| group);
        let wait = group.and_then(|group| Some((group, group.open_session_after?)));
        for (position, &(at, step)) in steps.iter().enumerate() {
            let mut add = |at, action, by_itself| {
                all.push(PhoneStep {
                    at,
                    step: step.number,
                    phone: member.name.clone(),
                    by_itself,
                    action,
                });
            };
            let action = match step.action {
                Action::Misbehave(misbehavior) => Action::Misbehave(Misbehavior {
                    times: Some(misbehavior.times_until(at, self.stop.at)),
                    ..*misbehavior
                }),
                action => action.clone(),
            };
            add(at, action, false);
            let Some((group, wait)) = wait.filter(|_| *step.action == Action::Register) else {
                continue;
            };
            let opens_at = at.saturating_add(wait);
            // It does this only if it is still the same registration.
            let later = steps.get(position + 1..).unwrap_or_default().iter();
            let mut until_then = later.take_while(|(then, _)| *then <= opens_at);
            if until_then.any(|(then, step)| ends_registration(step.action, *then > at)) {
                continue;
            }
            if opens_at >= self.stop.at {
                continue;
            }
            add(
                opens_at,
                Action::OpenSession(OpenSession {
                    session: DEFAULT_SESSION,
                    session_type: SessionType::default(),
                    dnn: None,
                }),
                true,
            );
            // What they asked for still arrives then.
            let until = self.stop.at.saturating_sub(LAST_ANSWERS);
            if let Some(traffic) = group.traffic.as_ref().filter(|_| opens_at < until) {
                let traffic = Traffic {
                    session: DEFAULT_SESSION,
                    server: traffic.server.clone(),
                    every: traffic.every,
                    timing: traffic.timing,
                    uplink: traffic.uplink,
                    downlink: traffic.downlink,
                    real: is_real(self.seed, member.supi, traffic.real_percent),
                    until,
                };
                add(opens_at, Action::StartTraffic(traffic), true);
            }
        }
    }

    /// Whether something gets in the way of nodes that do what they should, so that nobody can say
    /// what comes out of the run.
    #[must_use]
    pub fn has_interference(&self) -> bool {
        self.timeline.values().any(Step::interferes)
    }

    /// How the recording calls each step, at the place of its number.
    #[must_use]
    pub fn named_steps(&self) -> Vec<NamedStep> {
        let steps = self.timeline.iter();
        let steps = steps.map(|(name, step)| NamedStep {
            name: name.to_string(),
            fault: step.fault,
            interferes: step.interferes(),
            shows_itself: step.interferes()
                || matches!(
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

/// Whether a phone that is registering or registered begins anew or leaves with this action.
/// A registration wins over a removal by the network at the same moment.
const fn ends_registration(action: &Action, is_later: bool) -> bool {
    match action {
        Action::Register | Action::Deregister | Action::SwitchOff => true,
        Action::NetworkDeregister => is_later,
        Action::OpenSession(_)
        | Action::CloseSession(_)
        | Action::NetworkCloseSession(_)
        | Action::Ping(_)
        | Action::StartTraffic(_)
        | Action::Misbehave(_) => false,
    }
}

impl Misbehavior {
    /// How many messages the phone sends if it starts at `start`.
    fn times_until(self, start: Duration, stop: Duration) -> u32 {
        self.times.unwrap_or_else(|| {
            let left = stop.saturating_sub(start).as_nanos();
            let times = left.div_ceil(self.every.as_nanos().max(1));
            u32::try_from(times).unwrap_or(u32::MAX)
        })
    }
}
