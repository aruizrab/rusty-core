//! The data that a contract includes, as written, and the steps about it.

use std::fmt;
use std::time::Duration;

use rusty_core_codec::session::FiveQi;
use rusty_core_types::{Gather as _, collections::BTreeMap};
use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::contracts::ContractFile;
use super::timeline::{ActionWord, For, RatesFile, StepFile};
use super::values::{FiveQiNumber, ServingPriority, Size};
use super::who::{Filter, Known};
use super::{File, Problems, Time, present, without_default};
use crate::{Contract, FirstRenewal, IncludedData, Rates, Then, spanned::Spanned};

/// The shortest period. This is our choice, so that a wrong unit does not keep the network busy with nothing but
/// new periods.
const SHORTEST_PERIOD: Duration = Duration::from_secs(1);

/// As [`RandomWord`] is written.
const RANDOM: &str = "random";

/// How a data session is treated if nothing says it.
const USUAL_FIVE_QI: FiveQi = FiveQi::new(9).expect("9 is a 5QI");

/// As [`StopWord`] is written.
const STOP: &str = "stop";

/// How much data a phone may use, all its data sessions together, and what comes then. Needs `pcf` in `network`.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "IncludedData")]
pub(super) struct DataFile {
    /// How much it may use before `then`, in both directions together, as the UPF counts it.
    included: Size,
    /// How much of that is gone when the run starts. At most `included`. Nothing if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Size", transform = without_default)]
    used_before: Option<Spanned<Size>>,
    /// After this time, a new period begins with the full amount. At least 1s. Never if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    renews_every: Option<Spanned<Time>>,
    /// When that happens first, since the start of the run. With `random`, each phone has a time of its own within one
    /// `renews_every`. If absent, after one `renews_every`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "FirstRenewalFile", transform = without_default)]
    first_renewal: Option<Spanned<FirstRenewalFile>>,
    /// What happens when all of it is used up.
    #[schemars(with = "ThenFile")]
    then: Spanned<ThenFile>,
}

/// When the first new period begins.
#[derive(Clone, Copy, JsonSchema)]
#[schemars(untagged, rename = "FirstRenewal")]
enum FirstRenewalFile {
    /// At the same time for all.
    At(Time),
    /// At a time within one `renews_every`, drawn once by each phone.
    Random(RandomWord),
}

/// The word for a time that each phone draws.
#[derive(Clone, Copy, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum RandomWord {
    Random,
}

/// What happens to a phone that has used up its data.
#[derive(Clone, JsonSchema)]
#[schemars(untagged, rename = "Then")]
enum ThenFile {
    /// All its traffic is dropped. It stays registered and keeps its data sessions.
    Stop(StopWord),
    /// It goes on in another way.
    Else(ElseFile),
}

/// The word for data after which nothing passes any more.
#[derive(Clone, Copy, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum StopWord {
    Stop,
}

/// How a phone goes on that has used up its data.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "ThenElse")]
struct ElseFile {
    /// Slower or less important, until a new period begins or data is added.
    slow_down: SlowDownFile,
}

/// What is different for a phone that has used up its data. At least one of these. What is absent stays as before.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SlowDown")]
struct SlowDownFile {
    /// The most that each data session may use then.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RatesFile", transform = without_default)]
    session_rate: Option<Spanned<RatesFile>>,
    /// The most that all data sessions of the phone may use together then.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RatesFile", transform = without_default)]
    phone_rate: Option<Spanned<RatesFile>>,
    /// How the ordinary flow of each data session is treated then (5QI).
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "FiveQiNumber", transform = without_default)]
    five_qi: Option<Spanned<FiveQiNumber>>,
    /// When it is the turn of that flow in a full cell then. The lowest number goes first.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ServingPriority", transform = without_default)]
    pub(super) serving_priority: Option<Spanned<ServingPriority>>,
}

/// An untagged enum of Serde would not say what is wrong.
impl<'de> Deserialize<'de> for FirstRenewalFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text == RANDOM {
            return Ok(Self::Random(RandomWord::Random));
        }
        let time = Time::try_from(text);
        time.map(Self::At).map_err(|error| {
            serde::de::Error::custom(format!(
                "{error}, or `{RANDOM}` for a time of its own for each phone"
            ))
        })
    }
}

/// As above.
impl<'de> Deserialize<'de> for ThenFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct WordOrRates;

        impl<'de> Visitor<'de> for WordOrRates {
            type Value = ThenFile;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "`stop`, or what is different then, such as {slow_down: {session_rate: {downlink: 1Mbps}}}",
                )
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<ThenFile, E> {
                if text == STOP {
                    return Ok(ThenFile::Stop(StopWord::Stop));
                }
                Err(E::invalid_value(serde::de::Unexpected::Str(text), &self))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<ThenFile, A::Error> {
                ElseFile::deserialize(MapAccessDeserializer::new(map)).map(ThenFile::Else)
            }
        }

        deserializer.deserialize_any(WordOrRates)
    }
}

impl SlowDownFile {
    fn rates(&self) -> [(&'static str, Option<&Spanned<RatesFile>>); 2] {
        [
            ("session_rate", self.session_rate.as_ref()),
            ("phone_rate", self.phone_rate.as_ref()),
        ]
    }

    /// Says if its traffic goes no later than before in a full cell, although something here is about that.
    fn add_hint_about_turn(&self, contract: &Contract, hints: &mut Problems) {
        let five_qi = self.five_qi.as_ref().map(|number| number.value.0);
        let place = self.serving_priority.as_ref().map(|it| it.referenced);
        let Some(place) = place.or(self.five_qi.as_ref().map(|it| it.referenced)) else {
            return;
        };
        let old = contract.five_qi.unwrap_or(USUAL_FIVE_QI);
        let of_contract = contract.serving_priority;
        let before = of_contract.unwrap_or(old.priority_level());
        let own = self.serving_priority.as_ref().map(|it| it.value.0);
        let after = own.or(of_contract);
        let after = after.unwrap_or(five_qi.unwrap_or(old).priority_level());
        if after <= before {
            let message = format!(
                "with this in `slow_down`, its traffic goes no later than before in a full cell, because its \
                 `serving_priority` was {} and is {} then",
                before.get(),
                after.get()
            );
            hints.add(place, message);
        }
    }
}

impl DataFile {
    /// What says who goes first in a full cell once the data is used up.
    pub(super) fn serving_priority(&self) -> Option<&Spanned<ServingPriority>> {
        match &self.then.value {
            ThenFile::Stop(_) => None,
            ThenFile::Else(ElseFile { slow_down }) => slow_down.serving_priority.as_ref(),
        }
    }

    /// Whether nothing passes any more once it is used up.
    pub(super) const fn stops(&self) -> bool {
        matches!(self.then.value, ThenFile::Stop(_))
    }

    pub(super) fn into_data(self) -> IncludedData {
        let rates = |rates: Option<Spanned<RatesFile>>| {
            rates.map_or_default(|rates| Rates::new(rates.value.into_rates()))
        };
        IncludedData {
            included: self.included.0,
            used_before: self.used_before.map_or(0, |used| used.value.0),
            renews_every: self.renews_every.map(|every| every.value.0),
            first_renewal: self.first_renewal.map(|first| match first.value {
                FirstRenewalFile::At(time) => FirstRenewal::At(time.0),
                FirstRenewalFile::Random(_) => FirstRenewal::Random,
            }),
            then: match self.then.value {
                ThenFile::Stop(_) => Then::Stop,
                ThenFile::Else(ElseFile { slow_down }) => Then::SlowDown {
                    session_rate: rates(slow_down.session_rate),
                    phone_rate: rates(slow_down.phone_rate),
                    five_qi: slow_down.five_qi.map(|number| number.value.0),
                    serving_priority: slow_down.serving_priority.map(|it| it.value.0),
                },
            },
        }
    }

    pub(super) fn check(&self, problems: &mut Problems) {
        if let Some(used) = &self.used_before
            && used.value.0 > self.included.0
        {
            let message = "`used_before` is more than `included`".to_owned();
            problems.add(used.referenced, message);
        }
        if let Some(every) = &self.renews_every
            && every.value.0 < SHORTEST_PERIOD
        {
            let message = "`renews_every` has to be at least `1s`".to_owned();
            problems.add(every.referenced, message);
        }
        if let Some(first) = &self.first_renewal {
            if self.renews_every.is_none() {
                let message = "`first_renewal` needs `renews_every`".to_owned();
                problems.add(first.referenced, message);
            }
            if matches!(first.value, FirstRenewalFile::At(time) if time.0.is_zero()) {
                let message = "`first_renewal` has to be more than zero, because a period begins with the run anyway";
                problems.add(first.referenced, message.to_owned());
            }
        }
        let ThenFile::Else(ElseFile { slow_down }) = &self.then.value else {
            return;
        };
        let mut rates = slow_down.rates().into_iter();
        if rates.all(|(_, rates)| rates.is_none())
            && slow_down.five_qi.is_none()
            && slow_down.serving_priority.is_none()
        {
            let message = "`slow_down` needs at least one of `session_rate`, `phone_rate`, `five_qi` and \
                           `serving_priority`";
            problems.add(self.then.referenced, message.to_owned());
        }
        for (key, rate) in slow_down.rates() {
            if let Some(rate) = rate
                && rate.value.is_empty()
            {
                let message = format!("`{key}` needs `uplink`, `downlink` or both");
                problems.add(rate.referenced, message);
            }
        }
    }

    /// Says if a phone gets no slower and no less important than it was, with a contract that has this data.
    pub(super) fn add_hints(&self, contract: &Contract, hints: &mut Problems) {
        let ThenFile::Else(ElseFile { slow_down }) = &self.then.value else {
            return;
        };
        slow_down.add_hint_about_turn(contract, hints);
        let before = [
            contract.session_rate.or(Contract::USUAL_SESSION_RATE),
            contract.phone_rate.or(Contract::USUAL_PHONE_RATE),
        ];
        for ((key, rate), (uplink, downlink)) in slow_down.rates().into_iter().zip(before) {
            let Some(rate) = rate else { continue };
            let slow = rate.value.clone().into_rates();
            for (direction, slow, before) in
                [("uplink", slow.0, uplink), ("downlink", slow.1, downlink)]
            {
                if slow.is_some_and(|slow| slow >= before) {
                    let message = format!(
                        "`{direction}` in the `{key}` of `slow_down` is not less than before, so nothing gets slower"
                    );
                    hints.add(rate.referenced, message);
                }
            }
        }
    }
}

impl ActionWord {
    /// Whether it is about the data that a contract includes.
    const fn is_about_data(self) -> bool {
        matches!(self, Self::AddData | Self::UseUpData | Self::RenewData)
    }
}

impl File {
    /// Reports contracts with data in a network where nobody counts.
    pub(super) fn check_who_counts(&self, contract: &ContractFile, problems: &mut Problems) {
        if let Some(data) = &contract.data
            && self.network.pcf.is_none()
        {
            let message = "a contract with `data` needs `pcf: {}` in `network`, which decides what happens when the \
                           data is used up";
            problems.add(data.referenced, message.to_owned());
        }
    }

    /// Reports steps about data for phones of which none can have a contract with `data`. If the step is for some of
    /// many, it is right if one of them can have one.
    ///
    /// Many steps can be for the same phones, so what is found for one of them counts for the others.
    pub(super) fn check_data_steps(&self, problems: &mut Problems) {
        let steps = self.timeline.values();
        let steps: Vec<_> = steps.filter(|step| step.word().is_about_data()).collect();
        if steps.is_empty() {
            return;
        }
        let with_data = self.contracts.iter();
        let with_data = with_data.filter(|(_, contract)| contract.value.data.is_some());
        let with_data = Filter {
            contracts: with_data.map(|(name, _)| name.clone()).gather(),
            ..Filter::default()
        };
        let mut found = BTreeMap::new();
        for step in steps {
            let known = &*step.members.of;
            let has_somebody = found.entry(std::ptr::from_ref(known));
            let has_somebody = *has_somebody.or_insert_with(|| self.can_have(known, &with_data));
            if !has_somebody {
                let message = "none of these phones has a contract with `data`".to_owned();
                problems.add(step.action.referenced, message);
            }
        }
    }

    /// Whether one of these can have one of these contracts. If there is nobody at all, or a name is wrong, that is
    /// reported elsewhere.
    fn can_have(&self, known: &Known, contracts: &Filter) -> bool {
        let mut present = known.present().peekable();
        let is_wrong = |name| self.why_not(name, For::Phones, false).is_some();
        if present.peek().is_none() || known.names.iter().any(is_wrong) {
            return true;
        }
        if contracts.contracts.is_empty() {
            return false;
        }
        let Some(filter) = known.filter.and(contracts) else {
            return false;
        };
        present.any(|name| {
            self.fitting(name, &filter)
                .is_some_and(|fitting| fitting.count > 0)
        })
    }
}

impl StepFile {
    /// Reports an amount that is missing.
    pub(super) fn check_amount(&self, problems: &mut Problems) {
        if self.word() == ActionWord::AddData && self.amount.is_none() {
            problems.add(
                self.action.referenced,
                "this step needs the key `amount`".to_owned(),
            );
        }
    }
}
