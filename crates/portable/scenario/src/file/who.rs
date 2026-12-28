//! Who does a step, as written.

use std::fmt;

use schemars::JsonSchema;
use serde::de::value::{MapAccessDeserializer, StringDeserializer};
use serde::de::{DeserializeSeed, IntoDeserializer as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::{Location, Spanned};

use super::timeline::{ActionWord, For, Kind, StepFile};
use super::{File, Percent, Problems, Word, no_gnb, present, without_default};
use crate::{FaultInterface, Name, Part, Who};

/// Who does a step.
#[derive(Clone, JsonSchema)]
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
#[derive(Clone, JsonSchema)]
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
#[derive(Clone, Deserialize, JsonSchema)]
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
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Link {
    /// The interface that they are on.
    #[schemars(with = "FaultInterface")]
    pub(super) interface: Spanned<Word<FaultInterface>>,
    /// Only messages that this node sends: a gNB, a phone, a UPF, a server, `amf`, `ausf`, `udm`,
    /// `smf`, `nssf` or `pcf`. Any if absent.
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

impl WhoFile {
    /// `None` for a link.
    pub(super) fn into_who(self) -> Option<Who> {
        let names = |names: Names| names.all().into_iter().cloned().collect();
        match self {
            Self::Named(of) => Some(Who::all_of(names(of))),
            Self::Link(_) => None,
            Self::Choice(choice) => {
                // Nobody queues by them, so their order means nothing.
                let mut at_gnb: Vec<Name> = choice.at_gnb.map_or_default(|of| names(of.value));
                at_gnb.sort();
                let share = choice.share.map(|share| Part::Share(share.value.0));
                let count = choice.count.map(|count| Part::Count(count.value));
                Some(Who {
                    of: choice.of.map_or_default(|of| names(of.value)),
                    at_gnb,
                    step: choice.step.map(|step| step.value),
                    except: choice.except.map(|step| step.value),
                    part: share.or(count),
                })
            }
        }
    }
}

/// Where to find the names of those whom a step may concern.
pub(super) enum Named<'a> {
    /// Here.
    These(Vec<&'a Name>),
    /// They are those of another step.
    OfStep(&'a Name),
    /// The file does not say them, so it can be any phone.
    Anybody,
}

impl StepFile {
    pub(super) fn named(&self) -> Named<'_> {
        let choice = match &self.who.value {
            WhoFile::Named(names) => return Named::These(names.all()),
            WhoFile::Link(_) => return Named::These(Vec::new()),
            WhoFile::Choice(choice) => choice,
        };
        match (&choice.of, &choice.step) {
            (Some(of), _) => Named::These(of.value.all()),
            (None, Some(step)) => Named::OfStep(&step.value),
            (None, None) => Named::Anybody,
        }
    }

    /// How many do it at most, if the step says that.
    pub(super) fn most_members(&self) -> Option<u32> {
        match &self.who.value {
            WhoFile::Choice(choice) => choice.count.as_ref().map(|count| count.value),
            WhoFile::Named(_) | WhoFile::Link(_) => None,
        }
    }

    /// The gNBs at which it looks for phones, if it does.
    pub(super) fn chosen_gnbs(&self) -> Vec<&Name> {
        match &self.who.value {
            WhoFile::Choice(choice) => choice.at_gnb.as_ref().map_or_default(|of| of.value.all()),
            WhoFile::Named(_) | WhoFile::Link(_) => Vec::new(),
        }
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

    /// Whether all who do this step have registered before: those at a gNB, or those who did a
    /// step in which they registered.
    pub(super) fn have_registered(&self, step: &StepFile) -> bool {
        let WhoFile::Choice(choice) = &step.who.value else {
            return false;
        };
        let other = choice
            .step
            .as_ref()
            .and_then(|name| self.timeline.get(&name.value));
        choice.at_gnb.is_some() || other.is_some_and(|step| step.word() == ActionWord::Register)
    }

    /// Whether all whom this step names have registered after it, if it is a registration. It can
    /// leave out those who did another one, but nobody else.
    pub(super) fn registers_all(&self, step: &StepFile) -> bool {
        let members = self.members(step);
        let is_for_all = match &step.who.value {
            WhoFile::Choice(choice) => match &**choice {
                ChoiceFile {
                    of: Some(_),
                    at_gnb: None,
                    step: None,
                    except: Some(other),
                    share: None,
                    count: None,
                } => {
                    let other = self.timeline.get(&other.value);
                    other.is_some_and(|other| other.word() == ActionWord::Register)
                }
                _ => members.is_sure,
            },
            WhoFile::Named(_) | WhoFile::Link(_) => members.is_sure,
        };
        is_for_all && step.reaches_all(self.total(&members.of))
    }

    /// The most who can do this step. `None` if that depends on the run.
    pub(super) fn most(&self, step: &StepFile) -> Option<u32> {
        let members = self.members(step);
        let total = self.total(&members.of);
        let count = step.most_members().unwrap_or(u32::MAX);
        (!members.depends).then(|| count.min(total))
    }

    /// Who may do this step.
    pub(super) fn members<'a>(&'a self, step: &'a StepFile) -> Members<'a> {
        let mut members = Members {
            of: Vec::new(),
            is_sure: true,
            depends: false,
            is_named: true,
        };
        let mut who = &step.who.value;
        // Steps that name each other in a circle are wrong, and this ends then too.
        for _ in 0..=self.timeline.len() {
            let choice = match who {
                WhoFile::Named(names) => {
                    members.of = names.all();
                    return members;
                }
                WhoFile::Link(_) => return members,
                WhoFile::Choice(choice) => choice,
            };
            members.depends |=
                choice.at_gnb.is_some() || choice.step.is_some() || choice.except.is_some();
            let is_all = choice
                .share
                .as_ref()
                .is_none_or(|share| share.value.0 == 100);
            members.is_sure &= !members.depends && is_all;
            if let Some(of) = &choice.of {
                members.of = of.value.all();
                let total = self.total(&members.of);
                let is_all = choice
                    .count
                    .as_ref()
                    .is_none_or(|count| count.value >= total);
                members.is_sure &= is_all;
                return members;
            }
            let other = choice.step.as_ref();
            let Some(other) = other.and_then(|step| self.timeline.get(&step.value)) else {
                break;
            };
            who = &other.who.value;
        }
        members.is_named = false;
        members.of = self.phones.keys().chain(self.groups.keys()).collect();
        members
    }

    /// Reports a step for somebody who does not exist or cannot do it.
    pub(super) fn check_who(&self, own: &Name, step: &StepFile, problems: &mut Problems) {
        let is_for = step.word().is_for();
        let at = step.who.referenced;
        let message = match (&step.who.value, is_for) {
            (WhoFile::Link(link), For::Links | For::Limits) => {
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
            (WhoFile::Choice(_) | WhoFile::Named(Names::Several(_)), For::Limits) => {
                "this step is for one cell or for links, so write the name of a gNB here, or a link such as \
                 `{interface: n3}`"
            }
            (WhoFile::Named(names), _) => {
                self.check_named(names, at, is_for, problems);
                return;
            }
            (WhoFile::Choice(choice), _) => {
                self.check_choice((own, step), choice, problems);
                return;
            }
        };
        problems.add(at, message.to_owned());
    }

    /// Reports names that nobody has who can do such a step, and those that are there twice.
    fn check_named(&self, names: &Names, at: Location, is_for: For, problems: &mut Problems) {
        let places = names.places(at);
        if places.is_empty() {
            problems.add(at, "this list needs at least one name".to_owned());
        }
        for &(at, name) in &places {
            if let Some(message) = self.why_not(name, is_for, problems.has_known()) {
                problems.add(at, message);
            }
            let group = self.group_of(name);
            if group.is_some_and(|group| places.iter().any(|(_, other)| **other == group)) {
                let message = format!("{name} is in one of these groups already");
                problems.add(at, message);
            }
        }
        problems.repeats(places, |name, place| format!("{name} is already {place}"));
    }

    /// Why nobody with this name can do a step of this kind.
    fn why_not(&self, name: &Name, is_for: For, is_in_run: bool) -> Option<String> {
        let is_group = self.groups.contains_key(name);
        Some(match (is_for, self.kind_of(name)) {
            (For::Phones, _) if is_group => return None,
            (For::Phones, Some(Kind::Phone))
            | (For::Gnbs | For::Limits, Some(Kind::Gnb))
            | (For::Nodes, Some(Kind::Gnb | Kind::Upf | Kind::Other(_))) => return None,
            (For::Function(function), Some(Kind::Other(other))) if other == function => {
                return None;
            }
            (For::Phones, None) => format!("there is no phone or group named {name}"),
            (For::Phones, Some(_)) => format!("{name} is no phone or group of phones"),
            (For::Nodes, _) => format!("{name} is no gNB or core function, so it cannot restart"),
            (For::Gnbs, _) => no_gnb(name),
            (For::Limits, _) => format!(
                "{name} is no gNB, and only a cell or a link such as `{{interface: n3}}` has limits"
            ),
            (For::Function(function), _) if function != name.as_str() => {
                format!("only `{function}` can do this")
            }
            (For::Function(_) | For::Links, _) if is_in_run => {
                format!("the network of the run has no {name}, and that cannot change")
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
        problems: &mut Problems,
    ) {
        let is_for = step.word().is_for();
        if choice.of.is_none() && choice.at_gnb.is_none() && choice.step.is_none() {
            let message = "this does not say whom to choose from, so add `of`, `at_gnb` or `step`";
            problems.add(step.who.referenced, message.to_owned());
        }
        if choice.of.is_none() && choice.step.is_some() && is_for != For::Phones {
            let message = "only phones can be chosen without `of`, so say there which gNBs or core \
                           functions to choose from";
            problems.add(step.who.referenced, message.to_owned());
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
                && let Some(message) = self.why_no_step((own, step), &other.value, is_except)
            {
                problems.add(other.referenced, message);
            }
        }
        if let (Some(step), Some(except)) = (&choice.step, &choice.except)
            && step.value == except.value
        {
            let message = format!("nobody has begun {} and also has not", step.value);
            problems.add(except.referenced, message);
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
            For::Links | For::Function(_) | For::Limits => None,
        };
        if is_of_phones(found) != is_of_phones(step) {
            return Some(format!(
                "nobody who can do this step can have begun {other}"
            ));
        }
        // What a run has already comes before what is added to it.
        let order = |step: &StepFile, name: &Name| {
            let number = self.numbers.get(name).copied();
            (step.at.value.0, number.unwrap_or(u32::MAX), name.clone())
        };
        let is_later = order(found, other) > order(step, own);
        (is_later && !is_except).then(|| {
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
