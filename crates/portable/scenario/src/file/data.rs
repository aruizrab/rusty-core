//! The data that a contract includes, as written, and the steps about it.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use rusty_core_types::Money;
use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::charging::PayFile;
use super::contracts::ContractFile;
use super::timeline::{ActionWord, For, RatesFile, StepFile};
use super::values::{Amount, Price, Size};
use super::who::{Filter, Known};
use super::{File, Problems, Time, present, without_default};
use crate::{Contract, FirstRenewal, IncludedData, Rates, Then, spanned::Spanned};

/// The shortest period. This is our choice, so that a wrong unit does not keep the network busy with nothing but
/// new periods.
const SHORTEST_PERIOD: Duration = Duration::from_secs(1);

/// As [`RandomWord`] is written.
const RANDOM: &str = "random";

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

/// How a phone goes on that has used up its data, until a new period begins or data is added. Exactly one of these.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "ThenElse", extend("minProperties" = 1, "maxProperties" = 1))]
struct ElseFile {
    /// Slower.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "SlowDownFile", transform = without_default)]
    slow_down: Option<SlowDownFile>,
    /// It pays. Needs `chf` in `network`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "PayFile", transform = without_default)]
    pay: Option<Box<PayFile>>,
}

/// The rates of a phone that has used up its data. At least one of them. What is absent stays as before.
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
                    "`stop`, {slow_down: {session_rate: {downlink: 1Mbps}}} or {pay: {price: 0.01, per: 1MB}}",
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
}

impl DataFile {
    const fn is_paid(&self) -> bool {
        matches!(
            &self.then.value,
            ThenFile::Else(ElseFile { pay: Some(_), .. })
        )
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
                ThenFile::Else(ElseFile { pay: Some(pay), .. }) => pay.into_then(),
                ThenFile::Else(ElseFile { slow_down, .. }) => {
                    let [session_rate, phone_rate] = slow_down.map_or_default(|slow_down| {
                        [slow_down.session_rate, slow_down.phone_rate].map(rates)
                    });
                    Then::SlowDown {
                        session_rate,
                        phone_rate,
                    }
                }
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
        let ThenFile::Else(ElseFile { slow_down, pay }) = &self.then.value else {
            return;
        };
        if slow_down.is_some() == pay.is_some() {
            let message = "`then` needs either `slow_down` or `pay`".to_owned();
            problems.add(self.then.referenced, message);
        }
        if let Some(pay) = pay {
            pay.check(problems);
        }
        let Some(slow_down) = slow_down else { return };
        let mut rates = slow_down.rates().into_iter();
        if rates.all(|(_, rates)| rates.is_none()) {
            let message = "`slow_down` needs `session_rate`, `phone_rate` or both".to_owned();
            problems.add(self.then.referenced, message);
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

    /// Says if a phone gets no slower than it was, with a contract that has this data.
    pub(super) fn add_hints(&self, contract: &Contract, hints: &mut Problems) {
        let ThenFile::Else(ElseFile {
            slow_down: Some(slow_down),
            ..
        }) = &self.then.value
        else {
            return;
        };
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

/// What a step can be about.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum InContract {
    Data,
    Pay,
}

impl InContract {
    fn is_in(self, contract: &ContractFile) -> bool {
        let data = contract.data.as_ref();
        data.is_some_and(|data| match self {
            Self::Data => true,
            Self::Pay => data.value.is_paid(),
        })
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Data => "data",
            Self::Pay => "pay",
        }
    }
}

impl ActionWord {
    /// What a contract has to have for this. `None` if it is about nothing in a contract.
    const fn needs_in_contract(self) -> Option<InContract> {
        match self {
            Self::AddData | Self::UseUpData | Self::RenewData => Some(InContract::Data),
            Self::AddMoney => Some(InContract::Pay),
            _ => None,
        }
    }
}

impl File {
    /// Reports contracts with data in a network where nobody counts.
    pub(super) fn check_who_counts(&self, contract: &ContractFile, problems: &mut Problems) {
        let Some(data) = &contract.data else { return };
        if data.value.is_paid() && self.network.chf.is_none() {
            let message = "a contract with `pay` needs `chf: {}` in `network`, which knows how much money is left";
            problems.add(data.value.then.referenced, message.to_owned());
        }
        if self.network.pcf.is_none() {
            let message = "a contract with `data` needs `pcf: {}` in `network`, which decides what happens when the \
                           data is used up";
            problems.add(data.referenced, message.to_owned());
        }
    }

    /// Reports steps about data or money for phones of which none can have a contract with `data` or `pay`. If the step
    /// is for some of many, it is right if one of them can have one.
    ///
    /// Many steps can be for the same phones, so what is found for one of them counts for the others.
    pub(super) fn check_data_steps(&self, problems: &mut Problems) {
        let steps = self.timeline.values();
        let steps = steps.filter_map(|step| Some((step, step.word().needs_in_contract()?)));
        let mut with = BTreeMap::new();
        let mut found = BTreeMap::new();
        for (step, needed) in steps {
            let with = with.entry(needed).or_insert_with(|| {
                let fitting = self.contracts.iter();
                let fitting = fitting.filter(|(_, contract)| needed.is_in(&contract.value));
                Filter {
                    contracts: fitting.map(|(name, _)| name.clone()).collect(),
                    ..Filter::default()
                }
            });
            let known = &*step.members.of;
            let has_somebody = found.entry((std::ptr::from_ref(known), needed));
            let has_somebody = *has_somebody.or_insert_with(|| self.can_have(known, with));
            if !has_somebody {
                let key = needed.key();
                let message = format!("none of these phones has a contract with `{key}`");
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
    /// Reports an amount that is missing, or no amount of what the step is about.
    pub(super) fn check_amount(&self, problems: &mut Problems) {
        let word = self.word();
        let Some(amount) = &self.amount else {
            if matches!(word, ActionWord::AddData | ActionWord::AddMoney) {
                let message = "this step needs the key `amount`".to_owned();
                problems.add(self.action.referenced, message);
            }
            return;
        };
        let message = match (word.needs_in_contract(), amount.value) {
            (Some(InContract::Data), Amount::Money(_)) => {
                "this step is about data, so `amount` needs a unit (B, kB, MB, GB), such as 2MB"
            }
            (Some(InContract::Pay), Amount::Data(_)) => {
                "this step is about money, so `amount` is a number without a unit, such as 5"
            }
            (Some(InContract::Pay), Amount::Money(Price(Money(0)))) => {
                "`amount` has to be more than zero, or nothing happens"
            }
            _ => return,
        };
        problems.add(amount.referenced, message.to_owned());
    }

    pub(super) fn amount_of_data(&self) -> Option<u64> {
        match self.amount.as_ref()?.value {
            Amount::Data(size) => Some(size.0),
            Amount::Money(_) => None,
        }
    }

    pub(super) fn amount_of_money(&self) -> Option<Money> {
        match self.amount.as_ref()?.value {
            Amount::Money(price) => Some(price.0),
            Amount::Data(_) => None,
        }
    }
}
