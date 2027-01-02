//! The section `profiles` as written, and which phones of a group have which profile.

use std::fmt;
use std::marker::PhantomData;
use std::ptr;
use std::time::Duration;

use rusty_core_codec::stream::MAX_STREAMS;
use rusty_core_types::{Gather as _, PduSessionId, Snssai, collections::BTreeMap};
use schemars::JsonSchema;
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::Location;

use super::contracts::into_mix;
use super::groups::GroupFile;
use super::habits::{BehaviorFile, BehaviorsFile, HabitsFile, MAX_BEHAVIORS, MAX_PARTS, PartFile};
use super::open::Section;
use super::radio::{MobilityFile, Place, belongs_into_group};
use super::timeline::ActionWord;
use super::traffic::{self, StreamFile, TrafficFile};
use super::user_plane::{chosen_server, no_server};
use super::who::Readable;
use super::{
    DEFAULT_SESSION, File, MAX_REQUESTED_SLICES, Percent, Problems, SchemaMap, SliceText, Time,
    Word, check_requested_slices, present, requested_slices, without_default,
};
use crate::{
    Authentication, FirstBurst, GroupStream, GroupTraffic, Mix, Name, Portion, Problem, Profile,
    ProfileName, Subscription,
    faults::DATA_NETWORK,
    presets::{Kind, Presets},
    profile::rounded,
    spanned::Spanned,
    yaml::{Node, Yaml},
};

/// When something can happen first, for the phones of a group, or for those of them with a profile. That
/// is a registration, or the opening of this data session by a step.
type Beginnings<'a> = BTreeMap<(Name, Option<&'a ProfileName>, Option<PduSessionId>), Duration>;

/// How many percent of the phones with these keys begin a stream in so many nanoseconds, or send anything at all if
/// they have habits. Many groups can have the same profile, and working it out takes a while.
type Shares = BTreeMap<(*const ProfileFile, Option<Name>, u64), u8>;

/// The section `profiles`.
pub(super) type Profiles = BTreeMap<ProfileName, Spanned<ProfileFile>>;

/// Makes a struct with the keys of a profile after its own. Serde has `flatten` for that, but
/// would lose the places of the values and accept unknown keys.
macro_rules! with_profile_keys {
    (
        $(#[$about:meta])*
        $visibility:vis struct $name:ident {
            $($(#[$about_key:meta])* $key_visibility:vis $key:ident: $type:ty,)*
        }
    ) => {
        $(#[$about])*
        $visibility struct $name {
            $($(#[$about_key])* $key_visibility $key: $type,)*
            /// What the core knows about these phones.
            #[serde(default, deserialize_with = "present")]
            #[schemars(with = "Subscription", extend("default" = "valid"))]
            pub(super) subscription: Option<Spanned<Word<Subscription>>>,
            /// How these phones and the core authenticate each other.
            #[serde(default, deserialize_with = "present")]
            #[schemars(with = "Authentication", extend("default" = "5g_aka"))]
            pub(super) authentication: Option<Spanned<Word<Authentication>>>,
            /// The only slice in the subscription of these phones. If absent, they may use every
            /// slice of the network.
            #[serde(default, deserialize_with = "present")]
            #[schemars(with = "SliceText", transform = without_default)]
            pub(super) slice: Option<Spanned<Snssai>>,
            /// The slices that the phones ask for, 1 to 8. They need not be in the subscription or
            /// in the network, to see how the core refuses them. If absent, the core chooses.
            #[serde(default, deserialize_with = "present")]
            #[schemars(
                with = "Vec<SliceText>",
                length(min = 1, max = MAX_REQUESTED_SLICES),
                extend("uniqueItems" = true),
                transform = without_default
            )]
            pub(super) requested_slices: Option<Spanned<Vec<Spanned<Snssai>>>>,
            /// How long after it starts to register each phone opens an IPv4 data session, such as
            /// "1s", each time that it registers. More than zero. If it is not registered by then, it
            /// opens the session as soon as it is. If absent, it does not open one.
            #[serde(default, deserialize_with = "present")]
            #[schemars(with = "Time", transform = without_default)]
            pub(super) open_session_after: Option<Spanned<Time>>,
            /// What each phone sends and gets while it has its data sessions, until one second before
            /// the end of the run: up to 32 streams by name, such as one for each app. If
            /// absent, nothing.
            #[serde(default, deserialize_with = "present")]
            #[schemars(
                with = "crate::file::SchemaMap<Name, StreamFile>",
                extend("minProperties" = 1, "maxProperties" = MAX_STREAMS),
                transform = without_default
            )]
            pub(super) traffic: Option<Spanned<TrafficFile>>,
            /// What each phone does one after the other instead of `traffic`: up to 32 behaviors by name.
            /// Which one, and how long, is random. Several need `habits`.
            #[serde(default, deserialize_with = "present")]
            #[schemars(
                with = "crate::file::SchemaMap<Name, BehaviorFile>",
                extend("minProperties" = 1, "maxProperties" = MAX_BEHAVIORS),
                transform = without_default
            )]
            pub(super) behaviors: Option<Spanned<BehaviorsFile>>,
            /// How much of its time each phone spends on each behavior, for each part of the day by name. One
            /// part is enough if that is always the same.
            #[serde(default, deserialize_with = "present")]
            #[schemars(
                with = "crate::file::SchemaMap<Name, PartFile>",
                extend("minProperties" = 1, "maxProperties" = MAX_PARTS),
                transform = without_default
            )]
            pub(super) habits: Option<Spanned<HabitsFile>>,
            /// Each phone begins its day up to this much earlier or later than `habits` say, always by the
            /// same random time. At most "12h". If absent, all are on time.
            #[serde(default, deserialize_with = "present")]
            #[schemars(with = "Time", transform = without_default)]
            pub(super) early_or_late: Option<Spanned<Time>>,
            /// The server that the phones exchange this traffic with, by its name in `servers`. If absent,
            /// `internet`.
            #[serde(default, deserialize_with = "present")]
            #[schemars(with = "Name", extend("default" = DATA_NETWORK))]
            pub(super) server: Option<Spanned<Name>>,
            /// The contracts of these phones, from the section `contracts`, which say what the network
            /// lets them do. Does not go with `slice`. If absent, they have the usual rates.
            #[serde(default, deserialize_with = "present")]
            #[schemars(with = "MixFile<Name>", transform = without_default)]
            pub(super) contract: Option<Spanned<MixFile<Name>>>,
            /// How the phones move from when they first register on, if they or their group say where they are. If
            /// absent, each one stays at its `position` or at a random place in the `area`.
            #[serde(default, deserialize_with = "present")]
            #[schemars(with = "MobilityFile", transform = without_default)]
            pub(super) mobility: Option<Spanned<MobilityFile>>,
        }
    };
}
pub(super) use with_profile_keys;

with_profile_keys! {
    /// What phones are and do by themselves. The phones of a group can have different profiles.
    #[derive(Clone, Default, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    pub(super) struct ProfileFile {
        /// The preset on which this profile builds, such as `simple_phone/1`. All other keys change
        /// it: they replace its values, except that streams are changed one by one. `none` takes
        /// something out.
        #[serde(default, deserialize_with = "present")]
        #[schemars(skip)]
        pub(super) preset: Option<Spanned<ProfileName>>,
        /// The preset whose values are written out in this profile. This only informs.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "ProfileName", transform = without_default)]
        pub(super) based_on: Option<Spanned<ProfileName>>,
    }
}

/// The profiles of a file and the presets that its groups use.
#[derive(Default)]
pub(super) struct ReadProfiles {
    /// Those in its section `profiles`.
    pub(super) own: Section<Spanned<ProfileFile>, ProfileName>,
    /// Those that a group names without a profile of its own.
    pub(super) presets: Profiles,
}

impl ReadProfiles {
    /// Reads the section `profiles`. `known` are those of the run to which this is added.
    ///
    /// A profile can only be read as such once the values of its preset are in it.
    pub(super) fn new<'a>(
        written: Option<&Node>,
        groups: impl Iterator<Item = &'a GroupFile>,
        known: &Profiles,
    ) -> Result<Self, Vec<Problem>> {
        let mut read = Self::default();
        let mut problems = Problems::default();
        let mut presets = Presets::default();
        if let Some(written) = written {
            if let Yaml::Map(profiles) = &written.value {
                for (name, profile) in profiles {
                    read.add_own(name, profile.clone(), &mut presets, &mut problems);
                }
            } else {
                problems.add(written.referenced, "expected mapping start".to_owned());
            }
        }
        for group in groups {
            let Some(mix) = &group.profile else { continue };
            for (at, name) in mix.value.names(mix.referenced) {
                let is_known = read.own.named.contains_key(name) || known.contains_key(name);
                if name.preset().is_some() && !is_known {
                    read.add_preset(at, name, &mut presets, &mut problems);
                }
            }
        }
        problems.into_result()?;
        Ok(read)
    }

    fn add_own(
        &mut self,
        name: &Node,
        profile: Node,
        presets: &mut Presets,
        problems: &mut Problems,
    ) {
        let at = name.referenced;
        let name = match ProfileName::try_from(name.name().to_owned()) {
            Ok(name) => name,
            Err(message) => return problems.add(at, message),
        };
        if name.preset().is_some() && profile.value.get("based_on").is_none() {
            let message =
                "only presets have a `/` in their names, so give this profile another one";
            problems.add(at, message.to_owned());
            return;
        }
        let place = profile.referenced;
        let Some(keys) = read_keys(profile, presets, problems) else {
            return;
        };
        if let (Some(_), Some(based_on)) = (&keys.preset, &keys.based_on) {
            let message = "`based_on` only informs if the values of a preset are written out. Remove \
                           it, because this profile has `preset`";
            problems.add(based_on.referenced, message.to_owned());
        }
        self.own.places.insert(name.clone(), at);
        self.own.named.insert(name, Spanned::new(keys, place));
    }

    fn add_preset(
        &mut self,
        at: Location,
        name: &ProfileName,
        presets: &mut Presets,
        problems: &mut Problems,
    ) {
        if self.presets.contains_key(name) {
            return;
        }
        let values = match presets.values(name.as_str(), at) {
            Ok(values) => values,
            Err(message) => return problems.add(at, message),
        };
        if let Some(mut keys) = read_keys(values, presets, problems) {
            keys.preset = Some(Spanned::new(name.clone(), at));
            self.presets.insert(name.clone(), Spanned::new(keys, at));
        }
    }
}

fn read_keys(profile: Node, presets: &mut Presets, problems: &mut Problems) -> Option<ProfileFile> {
    let merged = presets.merge(profile, problems)?;
    let read = merged.node.read().map(|mut keys: ProfileFile| {
        if let Some(traffic) = &mut keys.traffic {
            for (at, message) in &mut traffic.value.wrong {
                merged.explain_missing(*at, message);
            }
        }
        let behaviors = keys.behaviors.iter_mut();
        let behaviors = behaviors.flat_map(|behaviors| behaviors.value.wrong());
        let habits = keys.habits.iter_mut();
        let habits = habits.flat_map(|habits| &mut habits.value.wrong);
        for (at, message) in behaviors.chain(habits) {
            merged.explain_missing(*at, message);
        }
        keys
    });
    read.map_err(|wrong| {
        let (at, message) = merged.explain(wrong);
        problems.add(at, message);
    })
    .ok()
}

/// Which profiles or contracts phones have: the name of one, a list of names for equal parts, or names with
/// shares that add up to 100%. Which phone has which one is random, but how many is not.
#[derive(Clone, JsonSchema)]
#[schemars(untagged, rename = "{N}Mix")]
pub(super) enum MixFile<N = ProfileName> {
    /// All phones have this one.
    One(N),
    /// Each of these has the same number of phones, or one more than others.
    Equal(
        #[schemars(with = "Vec<N>", length(min = 1, max = Mix::MOST), extend("uniqueItems" = true))]
         Vec<Spanned<N>>,
    ),
    /// Each of these has its share of the phones.
    Shares(
        #[schemars(with = "SchemaMap<N, Percent>", extend("minProperties" = 1))]
        Vec<(Spanned<N>, Spanned<Percent>)>,
    ),
}

/// Serde would lose the places in an untagged enum.
impl<'de, N: Readable<'de>> Deserialize<'de> for MixFile<N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Any<N>(PhantomData<N>);

        impl<'de, N: Readable<'de>> Visitor<'de> for Any<N> {
            type Value = MixFile<N>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "a name, a list of names for equal parts, or names with shares \
                     such as {resident: 70%, camera: 30%}",
                )
            }

            fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<MixFile<N>, E> {
                let name = N::try_from(name.to_owned()).map_err(E::custom)?;
                Ok(MixFile::One(name))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut names: A) -> Result<MixFile<N>, A::Error> {
                let mut found = Vec::new();
                while let Some(name) = names.next_element()? {
                    found.push(name);
                }
                Ok(MixFile::Equal(found))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut shares: A) -> Result<MixFile<N>, A::Error> {
                let mut found = Vec::new();
                while let Some(share) = shares.next_entry()? {
                    found.push(share);
                }
                Ok(MixFile::Shares(found))
            }
        }

        deserializer.deserialize_any(Any(PhantomData))
    }
}

/// The phones of a group that get one of the profiles of its mix.
#[derive(Clone)]
pub(super) struct Part<N = ProfileName> {
    pub(super) name: N,
    pub(super) at: Location,
    /// How many there are in this part and all before it.
    until: u32,
    pub(super) count: u32,
}

impl<N: Clone + Ord + fmt::Display> MixFile<N> {
    /// Its names and where they are. `at` is where the mix is.
    pub(super) fn names(&self, at: Location) -> Vec<(Location, &N)> {
        match self {
            Self::One(name) => vec![(at, name)],
            Self::Equal(names) => {
                let names = names.iter();
                names.map(|name| (name.referenced, &name.value)).collect()
            }
            Self::Shares(shares) => {
                let names = shares.iter().map(|(name, _)| name);
                names.map(|name| (name.referenced, &name.value)).collect()
            }
        }
    }

    /// Reports a mix that does not say who gets what. Returns each name and where it is. `what` it
    /// is a mix of is a profile or a contract.
    pub(super) fn check(
        &self,
        at: Location,
        what: &str,
        problems: &mut Problems,
    ) -> Vec<(Location, &N)> {
        let names = self.names(at);
        if let Self::Shares(shares) = self {
            for (_, share) in shares {
                if share.value.0 == 0 {
                    let message = format!("no phone would have this {what}, so leave it out");
                    problems.add(share.referenced, message);
                }
            }
            let sum = shares.iter().map(|(_, share)| u64::from(share.value.0));
            let sum: u64 = sum.sum();
            if !shares.is_empty() && sum != 100 {
                let message = format!("these shares have to add up to 100%, but give {sum}%");
                problems.add(at, message);
            }
        }
        if names.is_empty() {
            problems.add(at, format!("this needs at least one {what}"));
        }
        if names.len() > Mix::MOST {
            let message = match what {
                "profile" => format!("a group has at most {} profiles", Mix::MOST),
                _ => format!("a mix has at most {} {what}s", Mix::MOST),
            };
            problems.add(at, message);
        }
        problems.repeats(names.clone(), |name, place| {
            format!("{name} is already {place}")
        });
        names
    }

    /// Each name with its place and its part, relative to the sum of all, sorted by the names.
    pub(super) fn weights(&self, at: Location) -> Vec<(&N, Location, u32)> {
        let mut parts: Vec<_> = match self {
            Self::One(name) => vec![(name, at, 1)],
            Self::Equal(names) => {
                let names = names.iter();
                names
                    .map(|name| (&name.value, name.referenced, 1))
                    .collect()
            }
            Self::Shares(shares) => {
                let shares = shares.iter();
                shares
                    .map(|(name, share)| (&name.value, name.referenced, share.value.0.into()))
                    .collect()
            }
        };
        parts.sort_by_key(|(name, ..)| *name);
        parts
    }

    /// Its parts for a group with this many phones, sorted by their names. `at` is where the mix is.
    pub(super) fn parts(&self, at: Location, all: u32) -> Vec<Part<N>> {
        let parts = self.weights(at);
        let whole = parts.iter().map(|(_, _, part)| *part).sum::<u32>().max(1);
        let mut part_until = 0;
        let mut before = 0;
        let parts = parts.into_iter().map(|(name, at, part)| {
            part_until += part;
            let until = rounded(all, part_until, whole);
            let count = until - before;
            before = until;
            Part {
                name: name.clone(),
                at,
                until,
                count,
            }
        });
        parts.collect()
    }
}

/// The one with this name among parts that are sorted by it. Many steps look for the same few, so
/// this must not go through all.
pub(super) fn part_of<'a>(parts: &'a [Part], name: &ProfileName) -> Option<&'a Part> {
    let place = parts.binary_search_by_key(&name, |part| &part.name);
    parts.get(place.ok()?)
}

/// Some phones of a group that are alike, or all of them.
#[derive(Clone, Copy)]
pub(super) struct PortionFile<'a> {
    /// The name of their profile, if they have one.
    pub(super) name: Option<&'a ProfileName>,
    /// Where the group says that, or else something of the group itself.
    pub(super) at: Location,
    /// How many there are in this portion and all before it.
    until: u32,
    pub(super) count: u32,
    /// The keys of the group itself, which can say something about the subscribers.
    group: &'a ProfileFile,
    /// The keys of their profile, or again those of the group if it has none.
    pub(super) keys: &'a ProfileFile,
}

impl<'a> PortionFile<'a> {
    /// The only slice in the subscription of these phones, if there is one.
    pub(super) fn only_slice(&self) -> Option<Snssai> {
        let slice = self.either(|keys| &keys.slice);
        slice.map(|slice| slice.value)
    }

    /// What they ask for when they register.
    pub(super) fn requested_slices(&self) -> impl Iterator<Item = Snssai> + use<'a> {
        let requested = self.either(|keys| &keys.requested_slices);
        let slices = requested.into_iter().flat_map(|slices| &slices.value);
        slices.map(|slice| slice.value)
    }

    /// Which contracts they have, if a key says it. That of the group is for all its phones together,
    /// and that of a profile for all phones with it.
    pub(super) fn contract(&self) -> Option<&'a Spanned<MixFile<Name>>> {
        self.either(|keys| &keys.contract)
    }

    /// The server that they exchange traffic with, if a key says it.
    pub(super) fn server(&self) -> Option<&'a Spanned<Name>> {
        self.either(|keys| &keys.server)
    }

    /// Something that the group or the profile can say. Only one of them does.
    fn either<T>(&self, key: impl Fn(&ProfileFile) -> &Option<T>) -> Option<&'a T> {
        key(self.keys).as_ref().or(key(self.group).as_ref())
    }

    fn profile(&self, group: &GroupFile) -> Profile {
        let subscription = self.either(|keys| &keys.subscription);
        let authentication = self.either(|keys| &keys.authentication);
        let real_packets = group.real_packets.as_ref();
        let traffic = |streams| GroupTraffic {
            streams,
            real_percent: real_packets.map_or(100, |share| share.value.0),
            server: chosen_server(self.server().cloned()),
        };
        Profile {
            subscription: subscription.map_or_default(|word| word.value.0),
            authentication: authentication.map_or_default(|word| word.value.0),
            slice: self.only_slice(),
            requested_slices: requested_slices(self.either(|keys| &keys.requested_slices).cloned()),
            open_session_after: (self.keys.open_session_after.as_ref()).map(|wait| wait.value.0),
            traffic: self.keys.streams().map(traffic),
            habits: self.keys.group_habits(traffic),
            mobility: group.place().and_then(|place| self.keys.mobility(place)),
            contract: into_mix(self.name.and(self.keys.contract.as_ref())),
        }
    }
}

/// The keys that a group can have although its phones have a profile, if the profile leaves
/// them out.
const ABOUT_SUBSCRIBERS: [&str; 6] = [
    "subscription",
    "authentication",
    "slice",
    "requested_slices",
    "contract",
    "server",
];

impl ProfileFile {
    /// The preset that it is made of.
    fn preset(&self) -> Option<&Spanned<ProfileName>> {
        self.preset.as_ref().or(self.based_on.as_ref())
    }

    /// Whether this value of it comes from its preset.
    fn is_of_preset<T>(&self, value: &Spanned<T>) -> bool {
        // Values that come from there are said to be where its name is.
        let place = |at: Location| (at.line(), at.column());
        let mut preset = self.preset.iter();
        self.based_on.is_some()
            || preset.any(|preset| place(preset.referenced) == place(value.referenced))
    }

    /// Its keys that are there, and where.
    fn present(&self) -> impl Iterator<Item = (&'static str, Location)> {
        fn place<T>(value: Option<&Spanned<T>>) -> Option<Location> {
            value.map(|value| value.referenced)
        }
        // Without `..`, so that a new key is not forgotten.
        let Self {
            subscription,
            authentication,
            slice,
            requested_slices,
            open_session_after,
            traffic,
            behaviors,
            habits,
            early_or_late,
            server,
            contract,
            mobility,
            // These say nothing about the phones.
            preset: _,
            based_on: _,
        } = self;
        let all = [
            ("subscription", place(subscription.as_ref())),
            ("authentication", place(authentication.as_ref())),
            ("slice", place(slice.as_ref())),
            ("requested_slices", place(requested_slices.as_ref())),
            ("open_session_after", place(open_session_after.as_ref())),
            ("traffic", place(traffic.as_ref())),
            ("behaviors", place(behaviors.as_ref())),
            ("habits", place(habits.as_ref())),
            ("early_or_late", place(early_or_late.as_ref())),
            ("server", place(server.as_ref())),
            ("contract", place(contract.as_ref())),
            ("mobility", place(mobility.as_ref())),
        ];
        all.into_iter().filter_map(|(key, at)| Some((key, at?)))
    }

    /// Whether such phones send or get traffic.
    pub(super) fn sends(&self) -> bool {
        let behaviors = self.behaviors.as_ref();
        self.traffic.is_some() || behaviors.is_some_and(|behaviors| behaviors.value.send())
    }

    /// Whether they move by themselves if they have a place.
    pub(super) fn moves(&self) -> bool {
        let mobility = self.mobility.as_ref();
        mobility.is_some_and(|mobility| !mobility.value.is_still())
    }

    /// Whether they do so as soon as they have the session of `open_session_after`.
    pub(super) fn sends_at_once(&self) -> bool {
        let mut used = self.used_sessions().into_iter();
        used.any(|(_, session)| session == DEFAULT_SESSION)
    }

    /// How many streams each of them has at most, before anybody looks whether that makes sense.
    pub(super) fn count_streams(&self) -> usize {
        let traffic = self.traffic.as_ref();
        let traffic = traffic.map_or(0, |traffic| traffic.value.count());
        let behaviors = self.behaviors.as_ref();
        traffic.max(behaviors.map_or(0, |behaviors| behaviors.value.count_streams()))
    }

    /// The data sessions that the traffic uses, each with a place.
    pub(super) fn used_sessions(&self) -> Vec<(Location, PduSessionId)> {
        let traffic = self.traffic.iter();
        let sessions = traffic.flat_map(|traffic| traffic::sessions(&traffic.value));
        let behaviors = self.behaviors.iter();
        let behaviors = behaviors.flat_map(|behaviors| behaviors.value.sessions());
        sessions.chain(behaviors).collect()
    }

    /// The key that says what they send.
    pub(super) fn traffic_place(&self) -> Option<Location> {
        let traffic = self.traffic.as_ref().map(|traffic| traffic.referenced);
        traffic.or(self
            .behaviors
            .as_ref()
            .map(|behaviors| behaviors.referenced))
    }

    /// What they send and get.
    pub(super) fn streams(&self) -> Option<BTreeMap<Name, GroupStream>> {
        let traffic = self.traffic.as_ref();
        traffic.map(|traffic| traffic::streams(&traffic.value))
    }

    /// Reports what is wrong in what the phones do.
    pub(super) fn check_behavior(&self, problems: &mut Problems) {
        if let Some(mobility) = &self.mobility {
            mobility.value.check(belongs_into_group, problems);
        }
        if let Some(wait) = &self.open_session_after
            && wait.value.0.is_zero()
        {
            let message = "a phone is not registered yet at the moment that it starts to register, \
                           so this has to be more than zero";
            problems.add(wait.referenced, message.to_owned());
        }
        if let Some(traffic) = &self.traffic {
            traffic::check((traffic.referenced, &traffic.value), problems);
        }
        self.check_habits(problems);
    }

    /// How they move if they are there.
    pub(super) fn mobility(&self, place: Place<'_>) -> Option<rusty_core_radio::Mobility> {
        let mobility = self.mobility.as_ref();
        match mobility {
            Some(mobility) => mobility.value.mobility(place),
            None => place.still(),
        }
    }
}

impl GroupFile {
    /// Its phones by what they are and do, in the order in which they get a profile. A profile that does not
    /// exist is left out.
    pub(super) fn portions<'a>(&'a self, profiles: &'a Profiles) -> Vec<PortionFile<'a>> {
        if self.profile.is_none() {
            let all = self.count.value;
            return vec![PortionFile {
                name: None,
                at: self.gnbs.referenced,
                until: all,
                count: all,
                group: &self.own,
                keys: &self.own,
            }];
        }
        let parts = self.parts.iter();
        parts
            .filter_map(|part| self.portion(part, profiles))
            .collect()
    }

    /// Those of its [`portions`](Self::portions) that have one of these profiles, which are sorted.
    pub(super) fn portions_with<'a>(
        &'a self,
        chosen: &[ProfileName],
        profiles: &'a Profiles,
    ) -> Vec<PortionFile<'a>> {
        let parts = chosen.iter().filter_map(|name| part_of(&self.parts, name));
        parts
            .filter_map(|part| self.portion(part, profiles))
            .collect()
    }

    fn portion<'a>(&'a self, part: &'a Part, profiles: &'a Profiles) -> Option<PortionFile<'a>> {
        Some(PortionFile {
            name: Some(&part.name),
            at: part.at,
            until: part.until,
            count: part.count,
            group: &self.own,
            keys: &profiles.get(&part.name)?.value,
        })
    }

    pub(super) fn into_portions(self, profiles: &Profiles) -> Vec<Portion> {
        let portions = self.portions(profiles).into_iter();
        let portions = portions.map(|portion| Portion {
            name: portion.name.cloned(),
            preset: portion.keys.preset().map(|preset| preset.value.clone()),
            until: portion.until,
            profile: portion.profile(&self),
        });
        portions.collect()
    }

    /// Reports a mix that does not say who gets which profile, and keys that are in the wrong place.
    pub(super) fn check_mix(&self, profiles: &Profiles, problems: &mut Problems) {
        let Some(mix) = &self.profile else { return };
        let names = mix.value.check(mix.referenced, "profile", problems);
        for &(at, name) in &names {
            if !profiles.contains_key(name) {
                problems.add(at, no_profile(name));
            }
        }
        for (key, at) in self.own.present() {
            if !ABOUT_SUBSCRIBERS.contains(&key) {
                let message = format!(
                    "`{key}` belongs into a profile, because this {} has the key `profile`",
                    self.kind()
                );
                problems.add(at, message);
                continue;
            }
            let has_it = |name: &&(_, &ProfileName)| {
                let profile = profiles.get(name.1);
                profile.is_some_and(|profile| profile.value.present().any(|(own, _)| own == key))
            };
            if let Some((_, name)) = names.iter().take(Mix::MOST).find(has_it) {
                let message = format!(
                    "the profile {name} has `{key}` too. Either the {} or its profiles can say \
                     it",
                    self.kind()
                );
                problems.add(at, message);
            }
        }
    }
}

pub(super) fn no_profile(name: &ProfileName) -> String {
    format!("there is no profile named {name}")
}

impl File {
    /// Reports what is wrong in a profile whoever has it.
    pub(super) fn check_profiles(&self, problems: &mut Problems) {
        for profile in self.profiles.values() {
            self.check_subscriber(&profile.value, problems);
            profile.value.check_behavior(problems);
            if let Some(server) = &profile.value.server
                && !profile.value.sends()
            {
                problems.add(server.referenced, without_traffic("server", None));
            }
        }
    }

    /// Reports what is wrong in the keys that a group can have even if its phones have profiles.
    pub(super) fn check_subscriber(&self, profile: &ProfileFile, problems: &mut Problems) {
        if let Some(slice) = &profile.slice {
            let mut slices = self.network.slices.value.iter();
            if !slices.any(|other| other.value == slice.value) {
                problems.add(
                    slice.referenced,
                    format!("the network has no slice {}", slice.value),
                );
            }
        }
        if let Some(requested) = &profile.requested_slices {
            check_requested_slices(requested, problems);
        }
        if let Some(server) = &profile.server
            && !self.is_server(server.value.as_str())
        {
            problems.add(server.referenced, no_server(server.value.as_str()));
        }
    }

    /// The steps that choose phones by their profile or contract, where they say so, and which of both
    /// it is.
    pub(super) fn chosen_kinds(&self) -> BTreeMap<Name, (Location, &'static str)> {
        let steps = self.timeline.iter();
        let chosen = steps.filter_map(|(name, step)| Some((name.clone(), step.names_kind()?)));
        chosen.gather()
    }

    /// The earliest moment at which phones of each group can register or open a data session by a
    /// step.
    fn beginnings(&self) -> Beginnings<'_> {
        let windows = self.windows();
        // Many steps can share those who do them, so each of these is looked at only once.
        let mut earliest = BTreeMap::new();
        for (name, step) in &self.timeline {
            let session = match step.word() {
                ActionWord::Register => None,
                ActionWord::OpenSession => Some(step.session()),
                _ => continue,
            };
            let Some(window) = windows.get(name) else {
                continue;
            };
            let known = &*step.members.of;
            let entry = earliest.entry((ptr::from_ref(known), session));
            let (_, at) = entry.or_insert((known, window.first));
            *at = window.first.min(*at);
        }
        let mut beginnings = Beginnings::new();
        for ((_, session), (known, first)) in earliest {
            for who in known.present() {
                let group = self.groups.get_key_value(who).map(|(name, _)| name);
                let Some(group) = group.cloned().or_else(|| self.group_of(who)) else {
                    continue;
                };
                let profiles = if known.filter.is_empty() {
                    vec![None]
                } else {
                    let portions = self.portions_for(who, &known.filter).into_iter();
                    portions.map(|portion| portion.name).collect()
                };
                for profile in profiles {
                    let at = beginnings.entry((group.clone(), profile, session));
                    let at = at.or_insert(first);
                    *at = first.min(*at);
                }
            }
        }
        beginnings
    }

    /// Says which streams hardly any of these phones begin before the run ends, even if all have
    /// their data session as early as the first of them can.
    fn say_rare_streams(
        &self,
        group: &Name,
        portion: &PortionFile<'_>,
        beginnings: &Beginnings<'_>,
        shares: &mut Shares,
        hints: &mut Problems,
    ) {
        let earliest = |session: Option<PduSessionId>| {
            let profiles = [None, portion.name].into_iter();
            let found = profiles
                .filter_map(|profile| beginnings.get(&(group.clone(), profile, session)).copied());
            found.min()
        };
        let begins = |session: PduSessionId| {
            let wait = portion.keys.open_session_after.as_ref();
            let wait = wait.filter(|_| session == DEFAULT_SESSION);
            let by_itself =
                wait.and_then(|wait| Some(earliest(None)?.saturating_add(wait.value.0)));
            by_itself.into_iter().chain(earliest(Some(session))).min()
        };
        self.say_rare_habits(portion, begins, shares, hints);
        for (name, stream) in portion.keys.streams().into_iter().flatten() {
            let Some(begins) = begins(stream.session) else {
                continue;
            };
            let left = self.traffic_end().saturating_sub(begins).as_nanos();
            let left = u64::try_from(left).unwrap_or(u64::MAX);
            let key = (ptr::from_ref(portion.keys), Some(name.clone()), left);
            let percent = *(shares.entry(key)).or_insert_with(|| {
                let percent = stream.begins_within(left) / 100;
                u8::try_from(percent).unwrap_or(100)
            });
            if percent < 10 {
                let message = format!(
                    "the run is too short for the stream {name}: only about {} of these phones begin \
                     it before the end. A longer run, an earlier data session or a shorter `{}` helps",
                    match percent {
                        0 => "1% or less".to_owned(),
                        _ => format!("{percent}%"),
                    },
                    match stream.first {
                        FirstBurst::After(_) => "first",
                        FirstBurst::Every | FirstBurst::Random => "every",
                    }
                );
                hints.add(portion.at, message);
            }
        }
    }

    /// Says it if hardly any of these phones send or get anything by habit before the run ends, which depends on the
    /// time of day too.
    fn say_rare_habits(
        &self,
        portion: &PortionFile<'_>,
        begins: impl Fn(PduSessionId) -> Option<Duration>,
        shares: &mut Shares,
        hints: &mut Problems,
    ) {
        let Some(begins) = portion.keys.sessions_of_habits().filter_map(begins).min() else {
            return;
        };
        let left = self.traffic_end().saturating_sub(begins);
        let starts_at = self.starts_at.as_ref().map(|time| time.value.0);
        let from = starts_at.unwrap_or_default().saturating_add(begins);
        // Up to 0.2% more time, so that groups that begin one shortly after another share the result.
        let left = u64::try_from(left.as_nanos()).unwrap_or(u64::MAX);
        let step = 1 << left.checked_ilog2().unwrap_or(0).saturating_sub(9);
        let key = left.checked_next_multiple_of(step).unwrap_or(left);
        let left = Duration::from_nanos(key);
        let key = (ptr::from_ref(portion.keys), None, key);
        let percent = *(shares.entry(key)).or_insert_with(|| portion.keys.sends_within(from, left));
        if percent < 10 {
            let about = match percent {
                0 => "1% or less".to_owned(),
                _ => format!("{percent}%"),
            };
            let other_time = if portion.keys.follows_day() {
                ", or another time of day in `starts_at`,"
            } else {
                ""
            };
            let message = format!(
                "the run is too short for the habits of these phones: only about {about} of them send or get \
                 anything by habit before the end. A longer run{other_time} helps"
            );
            hints.add(portion.at, message);
        }
    }

    /// What is not wrong, but probably not what somebody wants.
    pub(super) fn profile_hints(&self, hints: &mut Problems) {
        let beginnings = self.beginnings();
        let mut shares = Shares::new();
        for (group_name, group) in &self.groups {
            for (behavior, stream) in group.own.cut_streams() {
                let at = group.own.traffic_place().unwrap_or(group.gnbs.referenced);
                hints.add(at, too_short(behavior, stream));
            }
            let portions = group.portions(&self.profiles);
            for portion in &portions {
                if let Some(name) = portion.name
                    && portion.count == 0
                {
                    let message = format!(
                        "no phone gets the profile {name}, because the group has only {}",
                        group.count.value
                    );
                    hints.add(portion.at, message);
                }
            }
            for portion in portions.iter().filter(|portion| portion.count > 0) {
                self.say_rare_streams(group_name, portion, &beginnings, &mut shares, hints);
            }
            let mut moving = portions.iter();
            if group.place().is_none()
                && let Some(moving) = moving.find(|portion| {
                    let mobility = portion.keys.mobility.as_ref();
                    mobility.is_some_and(|mobility| !portion.keys.is_of_preset(mobility))
                })
            {
                let own = moving.keys.mobility.as_ref();
                let own = own.filter(|_| moving.name.is_none());
                let message = if group.is_listed {
                    "`mobility` has no effect on this phone, because it does not say where it is, with \
                     `position`, `area` or `points`"
                } else {
                    "`mobility` has no effect in this group, because it does not say where its phones \
                     are, with `area` or `points`"
                };
                hints.add(
                    own.map_or(moving.at, |own| own.referenced),
                    message.to_owned(),
                );
            }
        }
        let used = self.groups.values();
        let used = used.flat_map(|group| group.portions(&self.profiles));
        let used: rusty_core_types::collections::BTreeSet<_> =
            used.filter_map(|portion| portion.name).gather();
        for (name, profile) in &self.profiles {
            if let Some(preset) = &profile.value.preset
                && let Some(newer) = Kind::Profile.newer(&preset.value)
            {
                let message = format!("there is a newer version of this preset, {newer}");
                hints.add(preset.referenced, message);
            }
            if let Some(preset) = &profile.value.based_on {
                let name = &preset.value;
                let is_alone = profile.value.present().next().is_none();
                let message = Kind::Profile.unknown_one(name).or_else(|| {
                    is_alone.then(|| {
                        format!(
                            "`based_on` only informs, so these phones do nothing by themselves. To \
                             get the values of the preset, write `preset: {name}`"
                        )
                    })
                });
                if let Some(message) = message {
                    hints.add(preset.referenced, message);
                }
            }
            for (behavior, stream) in profile.value.cut_streams() {
                let message = too_short(behavior, stream);
                hints.add(
                    profile.value.traffic_place().unwrap_or(profile.referenced),
                    message,
                );
            }
            if !used.contains(name) {
                let message = format!("no phone has the profile {name}");
                hints.add(profile.referenced, message);
            }
        }
    }
}

/// What to say about a stream that a behavior mostly ends before it begins.
fn too_short(behavior: &Name, stream: &Name) -> String {
    format!(
        "most turns of the behavior {behavior} are over before the first burst of its stream {stream}, \
         which starts over in each turn. A longer `lasts`, a shorter `first` or `{{each_time: {{average: \
         ...}}}}` helps"
    )
}

/// What to say if it matters when the day of the phones begins, but the file does not say it.
pub(super) fn without_time_of_day() -> String {
    "a time of day needs the key `starts_at` of the scenario, such as `starts_at: \"06:00\"`"
        .to_owned()
}

/// What is wrong with a key about traffic if there is none.
/// `whose` says whether this is about a group or a phone, if that has profiles.
pub(super) fn without_traffic(key: &str, whose: Option<&str>) -> String {
    if let Some(whose) = whose {
        format!(
            "`{key}` needs a profile in this {whose} that has `traffic`, also in one of its `behaviors`"
        )
    } else {
        format!("`{key}` needs the key `traffic`, or `behaviors` of which one has `traffic`")
    }
}
