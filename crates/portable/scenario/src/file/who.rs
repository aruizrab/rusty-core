//! Who does a step, as written.

use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use rusty_core_types::{
    Gather as _,
    collections::{BTreeMap, BTreeSet},
};
use schemars::JsonSchema;
use serde::de::value::{MapAccessDeserializer, StringDeserializer};
use serde::de::{DeserializeSeed, IntoDeserializer as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::Location;

use super::contracts::{Having, having};
use super::profiles::{PortionFile, part_of};
use super::start::Windows;
use super::timeline::{ActionWord, For, StepFile};
use super::{File, Percent, Problems, Word, no_gnb, present, without_default};
use crate::faults::{EIR, NSSF, PCF};
use crate::{
    FaultInterface, Name, Part, ProfileName, Who, events::Kind, spanned::Spanned, start::in_order,
};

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
#[schemars(untagged, rename = "{T}s")]
pub(super) enum Names<T = Name> {
    /// One phone, gNB, group of either, or core function.
    One(T),
    /// All of these. With `gap`, they queue in this order.
    Several(
        #[schemars(with = "Vec<T>", length(min = 1), extend("uniqueItems" = true))] Vec<Spanned<T>>,
    ),
}

/// Some of many. They are chosen when the step begins, and stay the same if it repeats.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Choice")]
pub(super) struct ChoiceFile {
    /// Only these: phones, gNBs, groups of either, or core functions by their names.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Names", transform = without_default)]
    of: Option<Spanned<Names>>,
    /// Only phones with one of these profiles. That is decided before `share` and `count`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Names<ProfileName>", transform = without_default)]
    profile: Option<Spanned<Names<ProfileName>>>,
    /// Only phones with one of these contracts. That is decided before `share` and `count`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Names", transform = without_default)]
    contract: Option<Spanned<Names>>,
    /// Only phones that use one of these gNBs, or one of a group of gNBs, when the step begins.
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
    /// `smf`, `nssf`, `pcf` or `eir`. Any if absent.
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
                ReadNames(PhantomData).visit_str(name).map(WhoFile::Named)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, names: A) -> Result<WhoFile, A::Error> {
                ReadNames(PhantomData).visit_seq(names).map(WhoFile::Named)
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
pub(super) struct WithFirst<A> {
    pub(super) first: Option<String>,
    pub(super) map: A,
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

impl<'de, T: Readable<'de>> Deserialize<'de> for Names<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ReadNames(PhantomData))
    }
}

/// A name that is a text in the file.
pub(super) trait Readable<'de>: Deserialize<'de> + TryFrom<String, Error = String> {}

impl Readable<'_> for Name {}
impl Readable<'_> for ProfileName {}

struct ReadNames<T>(PhantomData<T>);

impl<'de, T: Readable<'de>> Visitor<'de> for ReadNames<T> {
    type Value = Names<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a name in text, or a list of names")
    }

    fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<Names<T>, E> {
        let name = T::try_from(name.to_owned()).map_err(E::custom)?;
        Ok(Names::One(name))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut names: A) -> Result<Names<T>, A::Error> {
        let mut found = Vec::new();
        while let Some(name) = names.next_element()? {
            found.push(name);
        }
        Ok(Names::Several(found))
    }
}

/// Who a step may concern, as far as the file says it.
#[derive(Clone)]
pub(super) struct Members {
    pub(super) of: Arc<Known>,
    /// Whether all of them do it for sure.
    pub(super) is_sure: bool,
    /// Whether what happens in the run decides who does it.
    pub(super) depends: bool,
    /// Whether the file names them. Otherwise, it can be any phone.
    pub(super) is_named: bool,
}

/// Phones, groups or nodes. Many steps can share them, so what they need of them is here.
#[derive(Default)]
pub(super) struct Known {
    /// In the order in which they queue.
    pub(super) names: Vec<Name>,
    /// How many each of these is.
    pub(super) counts: Vec<u32>,
    sorted: BTreeSet<Name>,
    /// How many these are.
    pub(super) total: u32,
    pub(super) filter: Filter,
    /// Whether only the seed knows if one of them has such a profile or contract. Then there can be
    /// fewer than `total`.
    varies: bool,
}

/// Which phones a step chooses, sorted. Any if both are empty.
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Filter {
    /// Only phones with one of these profiles.
    pub(super) profiles: Vec<ProfileName>,
    /// Only phones with one of these contracts.
    pub(super) contracts: Vec<Name>,
}

impl Filter {
    pub(super) const fn is_empty(&self) -> bool {
        self.profiles.is_empty() && self.contracts.is_empty()
    }

    /// Whether all phones that it chooses are among those that the other one chooses.
    fn is_within(&self, other: &Self) -> bool {
        fn is_within<T: PartialEq>(own: &[T], others: &[T]) -> bool {
            others.is_empty() || !own.is_empty() && own.iter().all(|name| others.contains(name))
        }
        is_within(&self.profiles, &other.profiles) && is_within(&self.contracts, &other.contracts)
    }

    /// What both choose, unless that is nobody.
    pub(super) fn and(&self, other: &Self) -> Option<Self> {
        fn both<T: Clone + PartialEq>(own: &[T], others: &[T]) -> Option<Vec<T>> {
            if own.is_empty() || others.is_empty() {
                return Some([own, others].concat());
            }
            let both = own.iter().filter(|name| others.contains(name));
            let both: Vec<_> = both.cloned().collect();
            (!both.is_empty()).then_some(both)
        }
        Some(Self {
            profiles: both(&self.profiles, &other.profiles)?,
            contracts: both(&self.contracts, &other.contracts)?,
        })
    }
}

/// How many phones a name stands for with a certain filter.
pub(super) struct Fitting {
    /// At most.
    pub(super) count: u32,
    /// Whether it depends on the seed if a phone is among them.
    varies: bool,
}

/// Those who have certain profiles or contracts, so that many steps for the same ones share them. The first part
/// says among whom, if not among all.
type ByFilter = BTreeMap<(Option<*const Known>, Filter), Arc<Known>>;

impl Default for Members {
    fn default() -> Self {
        Self {
            of: Arc::default(),
            is_sure: true,
            depends: false,
            is_named: true,
        }
    }
}

impl Known {
    /// Those of these names that stand for somebody. No phone of a group may have such a profile or contract.
    pub(super) fn present(&self) -> impl Iterator<Item = &Name> {
        let all = self.names.iter().zip(&self.counts);
        all.filter(|(_, count)| **count > 0).map(|(name, _)| name)
    }
}

impl<T> Names<T> {
    fn all(&self) -> Vec<&T> {
        match self {
            Self::One(name) => vec![name],
            Self::Several(names) => names.iter().map(|name| &name.value).collect(),
        }
    }

    /// Each with its place in the file. One alone is at `place`.
    fn places(&self, place: Location) -> Vec<(Location, &T)> {
        match self {
            Self::One(name) => vec![(place, name)],
            Self::Several(names) => names
                .iter()
                .map(|name| (name.referenced, &name.value))
                .collect(),
        }
    }

    fn into_names(self) -> Vec<T> {
        match self {
            Self::One(name) => vec![name],
            Self::Several(names) => names.into_iter().map(|name| name.value).collect(),
        }
    }
}

impl Names {
    pub(super) fn into_who(self) -> Who {
        Who::all_of(self.into_names())
    }
}

impl ChoiceFile {
    pub(super) fn into_who(self) -> Who {
        fn names<T>(names: Option<Spanned<Names<T>>>) -> Vec<T> {
            names.map_or_default(|names| names.value.into_names())
        }
        let share = self.share.map(|share| Part::Share(share.value.0));
        let count = self.count.map(|count| Part::Count(count.value));
        // Nobody queues by them, so their order means nothing.
        let (mut at_gnb, mut profiles) = (names(self.at_gnb), names(self.profile));
        let mut contracts = names(self.contract);
        at_gnb.sort();
        profiles.sort();
        contracts.sort();
        Who {
            of: names(self.of),
            profiles,
            contracts,
            at_gnb,
            step: self.step.map(|step| step.value),
            except: self.except.map(|step| step.value),
            part: share.or(count),
        }
    }
}

fn sorted<T: Clone + Ord>(names: Option<&Spanned<Names<T>>>) -> Vec<T> {
    let names = names.map_or_default(|names| names.value.all());
    let mut names: Vec<T> = names.into_iter().cloned().collect();
    names.sort();
    names.dedup();
    names
}

impl StepFile {
    fn choice(&self) -> Option<&ChoiceFile> {
        match self.who.as_ref().map(|who| &who.value) {
            Some(WhoFile::Choice(choice)) => Some(choice),
            _ => None,
        }
    }

    /// Whether it is for some of many.
    pub(super) fn chooses(&self) -> bool {
        self.choice().is_some()
    }

    /// Where it says which profiles or contracts its phones have, and which of both that is.
    pub(super) fn names_kind(&self) -> Option<(Location, &'static str)> {
        let choice = self.choice()?;
        match (&choice.profile, &choice.contract) {
            (Some(profile), None) => Some((profile.referenced, "profile")),
            (None, Some(contract)) => Some((contract.referenced, "contract")),
            (Some(profile), Some(_)) => Some((profile.referenced, "profile and such a contract")),
            (None, None) => None,
        }
    }

    /// The profiles from which it chooses phones, sorted. Any if empty.
    fn chosen_profiles(&self) -> Vec<ProfileName> {
        let profile = self.choice().and_then(|choice| choice.profile.as_ref());
        sorted(profile)
    }

    pub(super) fn filter(&self) -> Filter {
        let contract = self.choice().and_then(|choice| choice.contract.as_ref());
        Filter {
            profiles: self.chosen_profiles(),
            contracts: sorted(contract),
        }
    }

    /// How many do it at most, if the step says that.
    pub(super) fn most_members(&self) -> Option<u32> {
        let count = self.choice()?.count.as_ref();
        count.map(|count| count.value)
    }

    /// The most who can do this step. `None` if that depends on the run.
    pub(super) fn most(&self) -> Option<u32> {
        let count = self.most_members().unwrap_or(u32::MAX);
        (!self.members.depends).then(|| count.min(self.members.of.total))
    }

    /// Whether the file says exactly how many do this step.
    pub(super) fn has_exact_number(&self) -> bool {
        let is_by_chance = self.choice().is_some_and(|choice| choice.share.is_some());
        !self.members.depends && !is_by_chance && self.reaches_all(self.members.of.total)
    }

    /// The names of those whom it may concern, if it says them itself. Otherwise, they are those of
    /// its [`source`](Self::source), or can be any phone.
    pub(super) fn whom(&self) -> Option<Vec<&Name>> {
        match self.who.as_ref().map(|who| &who.value)? {
            WhoFile::Named(names) => Some(names.all()),
            WhoFile::Link(_) => Some(Vec::new()),
            WhoFile::Choice(choice) => choice.of.as_ref().map(|of| of.value.all()),
        }
    }

    /// The step whose members this one chooses from, if it does not say it itself, or to which its
    /// own have to belong.
    pub(super) fn source(&self) -> Option<&Name> {
        let step = self.each_after.as_ref().or_else(|| {
            let choice = self.choice().filter(|choice| choice.of.is_none());
            choice.and_then(|choice| choice.step.as_ref())
        });
        step.map(|step| &step.value)
    }

    /// The gNBs at which it looks for phones, if it does.
    pub(super) fn chosen_gnbs(&self) -> Vec<&Name> {
        let gnbs = self.choice().and_then(|choice| choice.at_gnb.as_ref());
        gnbs.map_or_default(|gnbs| gnbs.value.all())
    }
}

impl File {
    /// How many this name stands for.
    pub(super) fn count_of(&self, name: &Name) -> u32 {
        let of_phones = self.groups.get(name).map(|group| group.count.value);
        let of_gnbs = || self.gnb_groups.get(name).map(|group| group.count.value);
        of_phones.or_else(of_gnbs).unwrap_or(1)
    }

    /// Whether all who do this step have registered before: those at a gNB, or those who did a
    /// step in which they registered.
    pub(super) fn have_registered(&self, step: &StepFile) -> bool {
        let choice = step.choice();
        let other = choice.and_then(|choice| choice.step.as_ref());
        let others = step.each_after.iter().chain(other);
        let mut others = others.filter_map(|name| self.timeline.get(&name.value));
        choice.is_some_and(|choice| choice.at_gnb.is_some())
            || others.any(|step| step.word() == ActionWord::Register)
    }

    /// Whether all whom this step names have registered after it, if it is a registration. It can
    /// leave out those who did another one, but nobody else.
    pub(super) fn registers_all(&self, step: &StepFile) -> bool {
        let leaves_out = match step.choice() {
            Some(ChoiceFile {
                of: Some(_),
                profile: _,
                contract: _,
                at_gnb: None,
                step: None,
                except: Some(other),
                share: None,
                count: None,
            }) if step.each_after.is_none() => self.timeline.get(&other.value),
            _ => None,
        };
        let is_for_all = step.members.is_sure
            || leaves_out.is_some_and(|other| other.word() == ActionWord::Register);
        is_for_all && step.reaches_all(step.members.of.total)
    }

    /// How many phones with this name the filter can choose. `None` if nobody with this name could ever
    /// be chosen, whatever the seed.
    pub(super) fn fitting(&self, name: &Name, filter: &Filter) -> Option<Fitting> {
        let Filter {
            profiles,
            contracts,
        } = filter;
        let sure = |count| Fitting {
            count,
            varies: false,
        };
        if filter.is_empty() {
            return Some(sure(self.count_of(name)));
        }
        let own_group = self.groups.get(name);
        if let Some(group) = own_group
            && contracts.is_empty()
        {
            let parts = profiles
                .iter()
                .filter_map(|profile| part_of(&group.parts, profile));
            let counts = parts.map(|part| part.count);
            return counts.reduce(|one, other| one + other).map(sure);
        }
        let portions = self.portions_having(name, filter);
        if portions.is_empty() {
            return None;
        }
        let count: u32 = portions.iter().map(|(portion, _)| portion.count).sum();
        let varies = portions.iter().any(|(_, having)| *having == Having::Some) && count > 0;
        let Some(group) = own_group else {
            let among = self.count_of(&self.group_of(name)?);
            return Some(Fitting {
                count: count.min(1),
                varies: varies || 0 < count && count < among,
            });
        };
        // With its own mix, the group knows how many of its phones have each contract.
        let own = group
            .own
            .contract
            .as_ref()
            .filter(|_| !contracts.is_empty());
        let own = own.map_or(count, |mix| {
            let parts = mix.value.parts(mix.referenced, group.count.value);
            let parts = parts.iter().filter(|part| contracts.contains(&part.name));
            parts.map(|part| part.count).sum()
        });
        Some(Fitting {
            count: count.min(own),
            varies,
        })
    }

    /// Those of these whom the filter chooses.
    fn known<'a>(&self, names: impl IntoIterator<Item = &'a Name>, filter: Filter) -> Known {
        let mut varies = false;
        let mut count = |name: &Name| {
            let fitting = self.fitting(name, &filter)?;
            varies |= fitting.varies;
            Some(fitting.count)
        };
        let names = names.into_iter();
        let known = names.filter_map(|name| Some((name.clone(), count(name)?)));
        let (names, counts): (Vec<_>, Vec<_>) = known.unzip();
        Known {
            total: counts.iter().copied().fold(0, u32::saturating_add),
            sorted: names.iter().cloned().gather(),
            names,
            counts,
            filter,
            varies,
        }
    }

    /// The phones of this group with one of these profiles, sorted, or all if there are none. Of one phone
    /// in a group, all that it can be.
    pub(super) fn portions_of(&self, who: &Name, profiles: &[ProfileName]) -> Vec<PortionFile<'_>> {
        let of_phone = || self.groups.get(&self.group_of(who)?);
        let group = self.groups.get(who).or_else(of_phone);
        let Some(group) = group.filter(|_| !self.phones.contains_key(who)) else {
            return Vec::new();
        };
        if profiles.is_empty() {
            group.portions(&self.profiles)
        } else {
            group.portions_with(profiles, &self.profiles)
        }
    }

    /// Those of [`Self::portions_of`] in which this filter can choose somebody.
    pub(super) fn portions_for(&self, who: &Name, filter: &Filter) -> Vec<PortionFile<'_>> {
        let portions = self.portions_having(who, filter).into_iter();
        portions.map(|(portion, _)| portion).collect()
    }

    /// The same, and whether it can choose all who are in it.
    fn portions_having(&self, who: &Name, filter: &Filter) -> Vec<(PortionFile<'_>, Having)> {
        let Filter {
            profiles,
            contracts,
        } = filter;
        let portions = self.portions_of(who, profiles).into_iter();
        let portions = portions.map(|portion| {
            let having = if contracts.is_empty() {
                Having::All
            } else {
                having(portion.contract(), contracts)
            };
            (portion, having)
        });
        portions
            .filter(|(_, having)| *having != Having::Nobody)
            .collect()
    }

    /// Those among `others` whom this filter chooses too.
    fn known_among(&self, others: &Arc<Known>, filter: Filter, all: &mut ByFilter) -> Arc<Known> {
        let known = all.entry((Some(Arc::as_ptr(others)), filter));
        let known = known.or_insert_with_key(|(_, filter)| {
            let both = filter.and(&others.filter);
            both.map_or_default(|both| Arc::new(self.known(&others.names, both)))
        });
        Arc::clone(known)
    }

    /// Finds out who may do each step, and which steps are for gNBs and not for phones.
    pub(super) fn find_members(&mut self) {
        let steps: Vec<_> = self.timeline.values().collect();
        let numbers: BTreeMap<_, _> = self.timeline.keys().zip(0..).gather();
        let sources = steps
            .iter()
            .map(|step| numbers.get(step.source()?).copied());
        let sources: Vec<Option<usize>> = sources.collect();
        let anyone = Members {
            of: Arc::new(self.known(
                self.phones.keys().chain(self.groups.keys()),
                Filter::default(),
            )),
            is_sure: false,
            depends: true,
            is_named: false,
        };
        // Steps that name each other in a circle are wrong, and keep this.
        let mut found = vec![anyone.clone(); steps.len()];
        let mut by_filter = ByFilter::new();
        for number in in_order(&sources) {
            let source = sources[number].map(|source| (steps[source], &found[source]));
            found[number] = self.members_of(steps[number], source, &anyone, &mut by_filter);
        }
        let are_for_gnbs = found.iter().map(|members| {
            let first = members.of.names.first().filter(|_| members.is_named);
            first.is_some_and(|name| self.is_of_gnbs(name))
        });
        let are_for_gnbs: Vec<_> = are_for_gnbs.collect();
        let found = found.into_iter().zip(are_for_gnbs);
        for (step, (members, is_for_gnbs)) in self.timeline.values_mut().zip(found) {
            step.members = members;
            let word = &mut step.action.value.0;
            if is_for_gnbs {
                *word = word.of_gnbs();
            }
        }
    }

    fn is_of_gnbs(&self, name: &Name) -> bool {
        self.gnbs.contains_key(name)
            || self.gnb_groups.contains_key(name)
            || self.gnb_group_of(name).is_some()
    }

    /// `source` is the step that [`StepFile::source`] names, and `anyone` has all phones.
    fn members_of(
        &self,
        step: &StepFile,
        source: Option<(&StepFile, &Members)>,
        anyone: &Members,
        by_filter: &mut ByFilter,
    ) -> Members {
        let filter = step.filter();
        let own = match step.who.as_ref().map(|who| &who.value) {
            None => None,
            Some(WhoFile::Link(_)) => return Members::default(),
            Some(WhoFile::Named(names)) => {
                Some(Arc::new(self.known(names.all(), Filter::default())))
            }
            Some(WhoFile::Choice(choice)) => match &choice.of {
                Some(of) => Some(Arc::new(self.known(of.value.all(), filter.clone()))),
                None if source.is_none() && !filter.is_empty() => {
                    let all = by_filter.entry((None, filter.clone()));
                    let all = all.or_insert_with_key(|(_, filter)| {
                        let phones = self.phones.keys().chain(self.groups.keys());
                        Arc::new(self.known(phones, filter.clone()))
                    });
                    Some(Arc::clone(all))
                }
                None => None,
            },
        };
        let mut members = match (source, &own) {
            (Some((_, members)), _) => members.clone(),
            (None, Some(_)) => Members::default(),
            (None, None) => anyone.clone(),
        };
        if let Some((source, _)) = source.filter(|_| step.each_after.is_some()) {
            // There can be fewer than the names say.
            let is_all = source.choice().is_none() && source.stages.is_none();
            members.is_sure &= is_all;
            members.depends |= !is_all;
        }
        if let Some(own) = own {
            // Only those who did that step do this one.
            if source.is_some() {
                let mut names = own.names.iter();
                members.is_sure &= names.all(|name| self.is_among(name, &members.of))
                    && own.filter.is_within(&members.of.filter);
            }
            members.of = own;
            members.is_named = true;
        } else if !filter.is_empty() {
            members.of = self.known_among(&members.of, filter, by_filter);
            members.is_named = true;
        }
        if members.of.varies {
            members.is_sure = false;
            members.depends = true;
        }
        if let Some(choice) = step.choice() {
            members.depends |=
                choice.at_gnb.is_some() || choice.step.is_some() || choice.except.is_some();
            let share = choice.share.as_ref();
            let count = choice.count.as_ref();
            members.is_sure &= !members.depends
                && share.is_none_or(|share| share.value.0 == 100)
                && count.is_none_or(|count| count.value >= members.of.total);
        }
        members
    }

    /// Whether this phone or node is among these, or everybody in this group.
    fn is_among(&self, name: &Name, known: &Known) -> bool {
        let group = self.group_of(name).or_else(|| self.gnb_group_of(name));
        known.sorted.contains(name) || group.is_some_and(|group| known.sorted.contains(&group))
    }

    /// Whether somebody can do both of these steps.
    pub(super) fn can_share_members(&self, step: &StepFile, other: &StepFile) -> bool {
        if step.who.is_none() {
            return true;
        }
        let (one, two) = (&step.members, &other.members);
        if step.word().is_between_nodes() || other.word().is_between_nodes() {
            return false;
        }
        let is_phone = |step: &StepFile| step.word().is_for() == For::Phones;
        if !one.is_named || !two.is_named {
            return is_phone(step) == is_phone(other);
        }
        let Some(both) = one.of.filter.and(&two.of.filter) else {
            return false;
        };
        let shares = |these: &Known, others: &Known| {
            let mut names = these.names.iter();
            names.any(|name| self.is_among(name, others) && self.fitting(name, &both).is_some())
        };
        shares(&one.of, &two.of) || shares(&two.of, &one.of)
    }

    /// Those who do each step that does not say it itself.
    pub(super) fn inherited(&self) -> BTreeMap<Name, Who> {
        let steps = self.timeline.iter().filter(|(_, step)| step.who.is_none());
        let who = steps.map(|(name, step)| {
            let members = &step.members;
            let of = members.of.names.iter().filter(|_| members.is_named);
            (name.clone(), Who::all_of(of.cloned().collect()))
        });
        who.gather()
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
                "this step is for one cell, one core function or for links, so write the name of a gNB or function \
                 here, or a link such as `{interface: n3}`"
            }
            (WhoFile::Named(names), _) => {
                // Without a known name, it is not clear whether phones or gNBs are to be switched off.
                let of_nobody = names.places(at).into_iter().filter(|(_, name)| {
                    step.word() == ActionWord::SwitchOff
                        && self.why_not(name, is_for, false).is_some()
                        && !self.is_of_gnbs(name)
                });
                let of_nobody: Vec<_> = of_nobody.collect();
                for (at, name) in &of_nobody {
                    let message = format!("there is no phone, gNB or group named {name}");
                    problems.add(*at, message);
                }
                if of_nobody.is_empty() {
                    self.check_named(names, at, is_for, problems);
                }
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
        let mut names = step.members.of.names.iter();
        if names.any(|name| self.exists(name) && self.why_not(name, is_for, false).is_some()) {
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
        let groups = places.iter().map(|(_, name)| *name);
        let groups: BTreeSet<_> = groups
            .filter(|name| self.is_group(name) || self.gnb_groups.contains_key(*name))
            .gather();
        for &(at, name) in &places {
            if let Some(message) = self.why_not(name, is_for, problems.has_known()) {
                problems.add(at, message);
            }
            let group = self.group_of(name).or_else(|| self.gnb_group_of(name));
            if group.is_some_and(|group| groups.contains(&group)) {
                let message = format!("{name} is in one of these groups already");
                problems.add(at, message);
            }
        }
        problems.repeats(places, |name, place| format!("{name} is already {place}"));
    }

    /// Why nobody with this name can do a step of this kind.
    pub(super) fn why_not(&self, name: &Name, is_for: For, is_in_run: bool) -> Option<String> {
        let is_group = self.is_group(name);
        let are_gnbs = self.gnb_groups.contains_key(name);
        Some(match (is_for, self.kind_of(name)) {
            (For::Phones, _) if is_group => return None,
            (For::Gnbs | For::Nodes, _) if are_gnbs => return None,
            (For::Phones, Some(Kind::Phone))
            | (For::Gnbs | For::Limits | For::Nodes, Some(Kind::Gnb))
            | (For::Nodes | For::Limits, Some(Kind::Upf | Kind::Other(_))) => return None,
            (For::Function(function), Some(Kind::Other(other))) if other == function => {
                return None;
            }
            (For::Phones, None) if !are_gnbs => format!("there is no phone or group named {name}"),
            (For::Phones, _) => format!("{name} is no phone or group of phones"),
            (For::Nodes, _) => format!("{name} is no gNB or core function, so it cannot restart"),
            (For::Gnbs, _) => no_gnb(name),
            (For::Limits, _) if are_gnbs => self.no_gnb(name),
            (For::Limits, None) if [NSSF, PCF, EIR].contains(&name.as_str()) => {
                if is_in_run {
                    format!("the network of the run has no {name}, and that cannot change")
                } else {
                    format!("the network has no {name}, so add `{name}: {{}}` to `network`")
                }
            }
            (For::Limits, _) => format!(
                "{name} is no gNB or core function, and besides them only links such as `{{interface: n3}}` have \
                 limits"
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
        } else if choice.of.is_none()
            && choice.profile.is_none()
            && choice.contract.is_none()
            && choice.at_gnb.is_none()
            && choice.step.is_none()
        {
            let message = "this does not say whom to choose from, so add `of`, `profile`, `contract`, \
                           `at_gnb` or `step`";
            let at = step.who.as_ref().map(|who| who.referenced);
            problems.add(at.unwrap_or(step.action.referenced), message.to_owned());
        }
        if choice.of.is_none() && choice.step.is_some() && is_for != For::Phones {
            let message = "only phones can be chosen without `of`, so say there which gNBs or core \
                           functions to choose from";
            let at = step.who.as_ref().map(|who| who.referenced);
            problems.add(at.unwrap_or(step.action.referenced), message.to_owned());
        }
        if let Some(of) = &choice.of {
            self.check_named(&of.value, of.referenced, is_for, problems);
        }
        let has_profile = |name: &ProfileName| self.profiles.contains_key(name);
        let has_contract = |name: &Name| self.contracts.contains_key(name);
        let mut all_exist = true;
        if let Some(names) = &choice.profile {
            all_exist &= check_kinds(step, names, "profile", has_profile, problems);
        }
        if let Some(names) = &choice.contract {
            all_exist &= check_kinds(step, names, "contract", has_contract, problems);
        }
        if all_exist {
            self.check_somebody_fits(step, problems);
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
        let Known { names, total, .. } = &*step.members.of;
        // If the names are wrong, how many there are would only confuse.
        let is_known = step.members.is_named && names.iter().all(|name| self.exists(name));
        let known = is_known.then_some(*total);
        check_share(choice.share.as_ref(), known, problems);
        check_count(choice.count.as_ref(), known, problems);
    }

    /// Reports a choice of profiles or contracts that nobody has who could do the step.
    fn check_somebody_fits(&self, step: &StepFile, problems: &mut Problems) {
        let Some((at, what)) = step.names_kind() else {
            return;
        };
        let of = step.choice().and_then(|choice| choice.of.as_ref());
        let mut named = of.map_or_default(|of| of.value.all()).into_iter();
        if step.members.of.names.is_empty() && named.all(|name| self.exists(name)) {
            let message = format!("nobody who could do this step has such a {what}");
            problems.add(at, message);
        }
    }

    fn exists(&self, name: &Name) -> bool {
        self.groups.contains_key(name)
            || self.gnb_groups.contains_key(name)
            || self.kind_of(name).is_some()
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
            For::Links | For::Function(_) | For::Limits => None,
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

/// Reports names of profiles or contracts that do not exist, or that make no sense here. `what` they are is
/// one of both. Returns whether all is fine.
fn check_kinds<T: Ord + fmt::Display>(
    step: &StepFile,
    names: &Spanned<Names<T>>,
    what: &str,
    exists: impl Fn(&T) -> bool,
    problems: &mut Problems,
) -> bool {
    let at = names.referenced;
    if step.word().is_for() != For::Phones {
        let message = format!("only phones have a {what}, and this step is not for them");
        problems.add(at, message);
        return false;
    }
    let places = names.value.places(at);
    if places.is_empty() {
        problems.add(at, "this list needs at least one name".to_owned());
        return false;
    }
    let mut all_exist = true;
    for &(at, name) in &places {
        if !exists(name) {
            problems.add(at, format!("there is no {what} named {name}"));
            all_exist = false;
        }
    }
    problems.repeats(places, |name, place| format!("{name} is already {place}"));
    all_exist
}
