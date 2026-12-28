//! Who does a step, as written.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use schemars::JsonSchema;
use serde::de::value::{MapAccessDeserializer, StringDeserializer};
use serde::de::{DeserializeSeed, IntoDeserializer as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::{Location, Spanned};

use super::start::Windows;
use super::timeline::{For, StepFile};
use super::{File, Percent, Problems, Word, no_gnb, present, without_default};
use crate::{FaultInterface, Name, Part, Who, events::Kind, faults::DATA_NETWORK};

/// Who does a step.
#[derive(JsonSchema)]
#[schemars(untagged, rename = "Who")]
pub(super) enum WhoFile {
    /// These.
    Named(Names),
    /// Some of them.
    Choice(Box<ChoiceFile>),
    /// All messages between some nodes.
    Link(Link),
}

/// A name, or several.
#[derive(JsonSchema)]
#[schemars(untagged)]
pub(super) enum Names {
    /// One phone, group of phones, gNB or core function.
    One(Name),
    /// All of these. With `gap`, they queue in this order.
    Several(
        #[schemars(with = "Vec<Name>", length(min = 1), extend("uniqueItems" = true))]
        Vec<Spanned<Name>>,
    ),
}

/// Some of many. They are chosen when the step begins, and stay the same if it repeats.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Choice")]
pub(super) struct ChoiceFile {
    /// Only these: phones, groups of phones, gNBs or core functions by their names.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Names", transform = without_default)]
    of: Option<Spanned<Names>>,
    /// Only phones that use one of these gNBs when the step begins.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Names", transform = without_default)]
    at_gnb: Option<Spanned<Names>>,
    /// Only those who have begun this other step.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    step: Option<Spanned<Name>>,
    /// Only those who have not begun this other step.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    except: Option<Spanned<Name>>,
    /// The chance of each one to be among them, such as "80%". More than zero. The seed and the
    /// name of the step decide it, for each one alone.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Percent", transform = without_default)]
    share: Option<Spanned<Percent>>,
    /// Exactly so many of them. The seed and the name of the step decide which ones.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    count: Option<Spanned<u32>>,
}

/// Messages on one interface.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Link {
    /// The interface that they are on.
    #[schemars(with = "FaultInterface")]
    pub(super) interface: Spanned<Word<FaultInterface>>,
    /// Only messages that this node sends: a gNB, a phone, `amf`, `ausf`, `udm`, `smf`, `upf`,
    /// `nssf`, `pcf` or `internet`. Any if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    pub(super) from: Option<Spanned<Name>>,
    /// Only messages to this node. Any if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Name", transform = without_default)]
    pub(super) to: Option<Spanned<Name>>,
}

/// An untagged enum of Serde would lose the places of what is in it.
impl<'de> Deserialize<'de> for WhoFile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Any;

        impl<'de> Visitor<'de> for Any {
            type Value = WhoFile;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "a name in text, a list of names, a choice such as {of: fans, share: 80%}, or \
                     a link such as {interface: n2, to: amf}",
                )
            }

            fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<WhoFile, E> {
                ReadNames.visit_str(name).map(WhoFile::Named)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, names: A) -> Result<WhoFile, A::Error> {
                ReadNames.visit_seq(names).map(WhoFile::Named)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<WhoFile, A::Error> {
                let first = map.next_key::<String>()?;
                let is_link = matches!(first.as_deref(), Some("interface" | "from" | "to"));
                let map = MapAccessDeserializer::new(WithFirst { first, map });
                if is_link {
                    Link::deserialize(map).map(WhoFile::Link)
                } else {
                    let choice = ChoiceFile::deserialize(map)?;
                    Ok(WhoFile::Choice(Box::new(choice)))
                }
            }
        }

        deserializer.deserialize_any(Any)
    }
}

/// A map whose first key was read already.
struct WithFirst<A> {
    first: Option<String>,
    map: A,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for WithFirst<A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        let Some(first) = self.first.take() else {
            return self.map.next_key_seed(seed);
        };
        let first: StringDeserializer<A::Error> = first.into_deserializer();
        seed.deserialize(first).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, A::Error> {
        self.map.next_value_seed(seed)
    }
}

impl<'de> Deserialize<'de> for Names {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ReadNames)
    }
}

struct ReadNames;

impl<'de> Visitor<'de> for ReadNames {
    type Value = Names;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a name in text, or a list of names")
    }

    fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<Names, E> {
        let name = Name::try_from(name.to_owned()).map_err(E::custom)?;
        Ok(Names::One(name))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut names: A) -> Result<Names, A::Error> {
        let mut found = Vec::new();
        while let Some(name) = names.next_element()? {
            found.push(name);
        }
        Ok(Names::Several(found))
    }
}

/// Who a step may concern, as far as the file says it.
#[derive(Clone)]
pub(super) struct Members<'a> {
    /// The phones, groups or nodes, in the order in which they queue.
    pub(super) of: Vec<&'a Name>,
    /// Whether all of them do it for sure.
    pub(super) is_sure: bool,
    /// Whether what happens in the run decides who does it.
    pub(super) depends: bool,
    /// Whether the file names them. Otherwise, it can be any phone.
    pub(super) is_named: bool,
}

impl Names {
    fn all(&self) -> Vec<&Name> {
        match self {
            Self::One(name) => vec![name],
            Self::Several(names) => names.iter().map(|name| &name.value).collect(),
        }
    }

    /// Each with its place in the file. One alone is at `place`.
    fn places(&self, place: Location) -> Vec<(Location, &Name)> {
        match self {
            Self::One(name) => vec![(place, name)],
            Self::Several(names) => names
                .iter()
                .map(|name| (name.referenced, &name.value))
                .collect(),
        }
    }
}

impl Names {
    pub(super) fn into_who(self) -> Who {
        Who::all_of(self.into_names())
    }

    fn into_names(self) -> Vec<Name> {
        match self {
            Self::One(name) => vec![name],
            Self::Several(names) => names.into_iter().map(|name| name.value).collect(),
        }
    }
}

impl ChoiceFile {
    pub(super) fn into_who(self) -> Who {
        let names = |of: Option<Spanned<Names>>| of.map_or_default(|of| of.value.into_names());
        let share = self.share.map(|share| Part::Share(share.value.0));
        let count = self.count.map(|count| Part::Count(count.value));
        Who {
            of: names(self.of),
            at_gnb: names(self.at_gnb),
            step: self.step.map(|step| step.value),
            except: self.except.map(|step| step.value),
            part: share.or(count),
        }
    }
}

impl StepFile {
    fn choice(&self) -> Option<&ChoiceFile> {
        match self.who.as_ref().map(|who| &who.value) {
            Some(WhoFile::Choice(choice)) => Some(choice),
            _ => None,
        }
    }

    /// How many do it at most, if the step says that.
    pub(super) fn most_members(&self) -> Option<u32> {
        let count = self.choice()?.count.as_ref();
        count.map(|count| count.value)
    }
}

impl File {
    /// How many this name stands for.
    pub(super) fn count_of(&self, name: &Name) -> u32 {
        self.groups.get(name).map_or(1, |group| group.count.value)
    }

    /// How many all of these are.
    pub(super) fn total(&self, names: &[&Name]) -> u32 {
        let counts = names.iter().map(|name| self.count_of(name));
        counts.fold(0, u32::saturating_add)
    }

    /// The most who can do this step. `None` if that depends on the run.
    pub(super) fn most(&self, step: &StepFile) -> Option<u32> {
        let members = self.members(step);
        let total = self.total(&members.of);
        let count = step.most_members().unwrap_or(u32::MAX);
        (!members.depends).then(|| count.min(total))
    }

    /// Whether the file says exactly how many do this step.
    pub(super) fn has_exact_number(&self, step: &StepFile) -> bool {
        let is_by_chance = step.choice().is_some_and(|choice| choice.share.is_some());
        let members = self.members(step);
        !members.depends && !is_by_chance && step.reaches_all(self.total(&members.of))
    }

    /// Who may do this step.
    pub(super) fn members<'a>(&'a self, step: &'a StepFile) -> Members<'a> {
        let mut members = Members {
            of: Vec::new(),
            is_sure: true,
            depends: false,
            is_named: true,
        };
        let mut is_found = false;
        let mut next = Some(step);
        // Steps that name each other in a circle are wrong, and this ends then too.
        for _ in 0..=self.timeline.len() {
            let Some(step) = next else { break };
            let of = match step.who.as_ref().map(|who| &who.value) {
                None => None,
                Some(WhoFile::Link(_)) => return members,
                Some(WhoFile::Named(names)) => Some(names),
                Some(WhoFile::Choice(choice)) => {
                    members.depends |=
                        choice.at_gnb.is_some() || choice.step.is_some() || choice.except.is_some();
                    let share = choice.share.as_ref();
                    members.is_sure &=
                        !members.depends && share.is_none_or(|share| share.value.0 == 100);
                    if let (Some(count), Some(of)) = (&choice.count, &choice.of) {
                        members.is_sure &= count.value >= self.total(&of.value.all());
                    }
                    choice.of.as_ref().map(|of| &of.value)
                }
            };
            if let Some(of) = of {
                let of = of.all();
                if is_found {
                    members.is_sure &= self.are_among(&members.of, &of);
                } else {
                    members.of = of;
                    is_found = true;
                }
            }
            // Only those who did that step do this one.
            let is_each = step.each_after.is_some();
            let before = step.each_after.as_ref().or_else(|| {
                let choice = step.choice().filter(|choice| choice.of.is_none());
                choice.and_then(|choice| choice.step.as_ref())
            });
            next = before.and_then(|before| self.timeline.get(&before.value));
            if let Some(before) = next.filter(|_| is_each) {
                // There can be fewer than the names say.
                let is_all = before.choice().is_none() && before.stages.is_none();
                members.depends |= !is_all;
                members.is_sure &= is_all;
            }
        }
        if !is_found {
            members.is_named = false;
            members.is_sure = false;
            members.of = self.phones.keys().chain(self.groups.keys()).collect();
        }
        members
    }

    /// Whether all of these are among the others.
    fn are_among(&self, these: &[&Name], others: &[&Name]) -> bool {
        let others: BTreeSet<_> = others.iter().copied().collect();
        these.iter().all(|name| self.is_among(name, &others))
    }

    fn is_among(&self, name: &Name, others: &BTreeSet<&Name>) -> bool {
        let group = self.group_of(name);
        others.contains(name) || group.is_some_and(|group| others.contains(&group))
    }

    /// Whether somebody can do both of these steps.
    pub(super) fn can_share_members(&self, step: &StepFile, other: &StepFile) -> bool {
        if step.who.is_none() {
            return true;
        }
        let [one, two] = [step, other].map(|step| self.members(step));
        if step.word().is_for() == For::Links || other.word().is_for() == For::Links {
            return false;
        }
        let is_phone = |step: &StepFile| step.word().is_for() == For::Phones;
        if !one.is_named || !two.is_named {
            return is_phone(step) == is_phone(other);
        }
        let is_apart = |these: &[&Name], others: &[&Name]| {
            let others: BTreeSet<_> = others.iter().copied().collect();
            !these.iter().any(|name| self.is_among(name, &others))
        };
        !is_apart(&one.of, &two.of) || !is_apart(&two.of, &one.of)
    }

    /// Those who do each step that does not say it itself.
    pub(super) fn inherited(&self) -> BTreeMap<Name, Who> {
        let steps = self.timeline.iter().filter(|(_, step)| step.who.is_none());
        let who = steps.map(|(name, step)| {
            let members = self.members(step);
            let of = members.of.into_iter().filter(|_| members.is_named);
            (name.clone(), Who::all_of(of.cloned().collect()))
        });
        who.collect()
    }

    /// Reports a step for somebody who does not exist or cannot do it.
    pub(super) fn check_who(
        &self,
        own: &Name,
        step: &StepFile,
        windows: &Windows<'_>,
        problems: &mut Problems,
    ) {
        let is_for = step.word().is_for();
        let Some(who) = &step.who else {
            self.check_inherited(step, problems);
            return;
        };
        let at = who.referenced;
        let message = match (&who.value, is_for) {
            (WhoFile::Link(link), For::Links) => {
                self.check_ends(step, link, problems);
                return;
            }
            (WhoFile::Link(_), _) => "this step is not for a link, so write a name here",
            (_, For::Links) => {
                "this step is for a link, such as `{interface: n2, from: amf, to: gnb-1}`"
            }
            (WhoFile::Choice(_), For::Function(_)) => {
                "this step is for one function, so write its name here"
            }
            (WhoFile::Named(names), _) => {
                self.check_named(names, at, is_for, problems);
                return;
            }
            (WhoFile::Choice(choice), _) => {
                self.check_choice((own, step), choice, windows, problems);
                return;
            }
        };
        problems.add(at, message.to_owned());
    }

    /// Reports a step that does not say who does it, if nothing else says it either.
    fn check_inherited(&self, step: &StepFile, problems: &mut Problems) {
        let is_for = step.word().is_for();
        let before = step
            .each_after
            .as_ref()
            .filter(|_| !matches!(is_for, For::Links | For::Function(_)));
        let Some(before) = before else {
            let message = "this step needs the key `who`".to_owned();
            problems.add(step.action.referenced, message);
            return;
        };
        let members = self.members(step);
        let mut names = members.of.iter();
        if names.any(|name| self.exists(name) && self.why_not(name, is_for).is_some()) {
            let message = format!("not everybody who does {} can do this step", before.value);
            problems.add(before.referenced, message);
        }
    }

    /// Reports names that nobody has who can do such a step, and those that are there twice.
    fn check_named(&self, names: &Names, at: Location, is_for: For, problems: &mut Problems) {
        let places = names.places(at);
        if places.is_empty() {
            problems.add(at, "this list needs at least one name".to_owned());
        }
        for &(at, name) in &places {
            if let Some(message) = self.why_not(name, is_for) {
                problems.add(at, message);
            }
            let group = self.group_of(name);
            if group.is_some_and(|group| places.iter().any(|(_, other)| **other == group)) {
                let message = format!("{name} is in one of these groups already");
                problems.add(at, message);
            }
        }
        problems.repeats(places, |name, line| {
            format!("{name} is already on line {line}")
        });
    }

    /// Why nobody with this name can do a step of this kind.
    fn why_not(&self, name: &Name, is_for: For) -> Option<String> {
        let is_group = self.groups.contains_key(name);
        Some(match (is_for, self.kind_of(name)) {
            (For::Phones, _) if is_group => return None,
            (For::Phones, Some(Kind::Phone)) | (For::Nodes | For::Gnbs, Some(Kind::Gnb)) => {
                return None;
            }
            (For::Nodes, Some(Kind::Other(other))) if other != DATA_NETWORK => return None,
            (For::Function(function), Some(Kind::Other(other))) if other == function => {
                return None;
            }
            (For::Phones, None) => format!("there is no phone or group named {name}"),
            (For::Phones, Some(_)) => format!("{name} is no phone or group of phones"),
            (For::Nodes, _) => format!("{name} is no gNB or core function, so it cannot restart"),
            (For::Gnbs, _) => no_gnb(name),
            (For::Function(function), _) if function != name.as_str() => {
                format!("only `{function}` can do this")
            }
            (For::Function(_) | For::Links, _) => {
                format!("the network has no {name}, so add `{name}: {{}}` to `network`")
            }
        })
    }

    fn check_choice(
        &self,
        (own, step): (&Name, &StepFile),
        choice: &ChoiceFile,
        windows: &Windows<'_>,
        problems: &mut Problems,
    ) {
        let is_for = step.word().is_for();
        if step.each_after.is_some() {
            for (key, found) in [
                ("at_gnb", choice.at_gnb.as_ref().map(|gnbs| gnbs.referenced)),
                ("step", choice.step.as_ref().map(|step| step.referenced)),
                ("except", choice.except.as_ref().map(|step| step.referenced)),
            ] {
                let Some(at) = found else { continue };
                let message = format!(
                    "`{key}` does not go with `each_after`, because everybody begins at a moment \
                     of their own"
                );
                problems.add(at, message);
            }
        } else if choice.of.is_none() && choice.at_gnb.is_none() && choice.step.is_none() {
            let message = "this does not say whom to choose from, so add `of`, `at_gnb` or `step`";
            let at = step.who.as_ref().map(|who| who.referenced);
            problems.add(at.unwrap_or(step.action.referenced), message.to_owned());
        }
        if let Some(of) = &choice.of {
            self.check_named(&of.value, of.referenced, is_for, problems);
        }
        if let Some(gnbs) = &choice.at_gnb {
            if is_for == For::Phones {
                self.check_named(&gnbs.value, gnbs.referenced, For::Gnbs, problems);
            } else {
                let message = "only phones are at a gNB, and this step is not for them".to_owned();
                problems.add(gnbs.referenced, message);
            }
        }
        for (other, is_except) in [(&choice.step, false), (&choice.except, true)] {
            if let Some(other) = other
                && let Some(message) =
                    self.why_no_step((own, step), &other.value, is_except, windows)
            {
                problems.add(other.referenced, message);
            }
        }
        if let (Some(share), Some(_)) = (&choice.share, &choice.count) {
            let message = "`share` and `count` exclude each other".to_owned();
            problems.add(share.referenced, message);
        }
        let members = self.members(step);
        let total = self.total(&members.of);
        // If the names are wrong, how many there are would only confuse.
        let is_known = members.is_named && members.of.iter().all(|name| self.exists(name));
        let known = is_known.then_some(total);
        check_share(choice.share.as_ref(), known, problems);
        check_count(choice.count.as_ref(), known, problems);
    }

    fn exists(&self, name: &Name) -> bool {
        self.groups.contains_key(name) || self.kind_of(name).is_some()
    }

    /// Why a step can not ask who has begun the step `other`.
    fn why_no_step(
        &self,
        (own, step): (&Name, &StepFile),
        other: &Name,
        is_except: bool,
        windows: &Windows<'_>,
    ) -> Option<String> {
        if other == own {
            return Some("a step cannot ask who has begun it itself".to_owned());
        }
        let Some(found) = self.timeline.get(other) else {
            return Some(format!("there is no step named {other}"));
        };
        let is_of_phones = |step: &StepFile| match step.word().is_for() {
            For::Phones => Some(true),
            For::Nodes | For::Gnbs => Some(false),
            For::Links | For::Function(_) => None,
        };
        if is_of_phones(found) != is_of_phones(step) {
            return Some(format!(
                "nobody who can do this step can have begun {other}"
            ));
        }
        let [begins, own] = [other, own].map(|name| windows.get(name));
        let (begins, own) = (begins?, own?);
        let is_later = (begins.first, begins.rank) > (own.last, own.rank);
        (is_later && !own.is_open && !is_except).then(|| {
            format!(
                "nobody has begun {other} by then. Steps at the same moment happen in the order \
                 of their names"
            )
        })
    }
}

/// Reports a share that is none. `of` is how many there are to choose from, if the file says it.
pub(super) fn check_share(
    share: Option<&Spanned<Percent>>,
    of: Option<u32>,
    problems: &mut Problems,
) {
    let Some(share) = share else { return };
    let message = if share.value.0 == 0 {
        "`share` has to be more than zero, or nothing happens"
    } else if of == Some(1) {
        "there is only one to choose from, who cannot do a share of it"
    } else {
        return;
    };
    problems.add(share.referenced, message.to_owned());
}

/// Reports a number that is not there, as [`check_share`] does.
pub(super) fn check_count(count: Option<&Spanned<u32>>, of: Option<u32>, problems: &mut Problems) {
    let Some(count) = count else { return };
    let message = if count.value == 0 {
        "`count` has to be more than zero, or nothing happens".to_owned()
    } else if let Some(of) = of.filter(|of| count.value > *of) {
        format!("there are only {of} to choose from")
    } else {
        return;
    };
    problems.add(count.referenced, message);
}
