//! The section `limits`, the key of a gNB with the same name, and the step `change_limits`.

use std::borrow::Cow;
use std::fmt;
use std::time::Duration;

use rusty_core_codec::session::BitRate;
use rusty_core_types::{Gather as _, Random, collections::BTreeMap};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::value::MapAccessDeserializer;
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_saphyr::Location;

use super::drawn::{self, EachTimeSchema, drawn, problem_of};
use super::functions::{FunctionChangeFile, FunctionFile, Room};
use super::user_plane::UpfFile;
use super::values::{Rate, Scale, Size};
use super::{File, GnbFile, NO_XN, Problems, SchemaMap, Time, place, present, without_default};
use crate::{
    CellChange, CellLimits, FaultInterface, LimitChange, Limited, LinkChange, LinkLimits, Name,
    NetworkLimits, NewLimit, ProfileName, UpfLimits,
    limits::{MIN_QUEUE, Quantity, Scaled as _},
    presets::Kind,
    spanned::Spanned,
    yaml::{Node, Yaml},
};

/// The word for no limit.
const NONE: &str = "none";
/// The highest share in percent. This is our choice too.
const MAX_SHARE: u16 = 1000;

/// What cells and links can carry, and what core functions can do. Everything that is absent has no limit, and takes no time.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Limits")]
pub(super) struct LimitsFile {
    /// Ready-made limits and their version, such as `normal_day/1`. The command `rusty-core presets` lists them. Each
    /// number here counts instead of that of the preset, and `none` takes one away.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ProfileName", transform = without_default)]
    pub(super) preset: Option<Spanned<ProfileName>>,
    /// The preset whose numbers are written out here. This only informs.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "ProfileName", transform = without_default)]
    pub(super) based_on: Option<Spanned<ProfileName>>,
    /// What each cell can carry.
    #[serde(default)]
    cell: CellFile,
    /// What the links can carry that the messages between nodes use.
    #[serde(default)]
    links: LinksFile,
    /// How much time the core functions need, by their names: `amf`, `ausf`, `udm`, `smf`, `nssf`, `pcf`, `eir`, `nsacf`, and
    /// the UPFs.
    #[serde(default)]
    #[schemars(with = "SchemaMap<Name, FunctionFile>")]
    pub(super) functions: BTreeMap<Name, Spanned<FunctionFile>>,
    /// A limit counts as full when it drops something, or when something waits there for longer than this.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", extend("default" = "100ms"))]
    full_after: Option<Spanned<Time>>,
    /// How many of the phones of the real place this scenario has. All limits here, of gNBs and in steps are then written
    /// for the real place, and each is made so much smaller.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Scale", extend("default" = "100%"))]
    scale: Option<Scale>,
}

/// What the cell and the links of this gNB can carry. What is absent is as in the section `limits`.
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "GnbLimits")]
pub(super) struct GnbLimitsFile {
    /// What its cell can carry.
    #[serde(default)]
    cell: CellFile,
    /// What its links can carry.
    #[serde(default)]
    links: GnbLinksFile,
}

#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "CellLimits")]
struct CellFile {
    /// What it carries to phones with the best signal. A weaker signal takes more of it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Rate>", transform = without_default)]
    downlink: Option<Spanned<OrNone<Rate>>>,
    /// What it carries from such phones.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Rate>", transform = without_default)]
    uplink: Option<Spanned<OrNone<Rate>>>,
    /// How long everything takes from when it is sent until it arrives.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Delay>", transform = without_default)]
    delay: Option<Spanned<OrNone<Delay>>>,
    /// How much can wait for a phone, and how much from it. What finds no room is lost. At least 2kB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Size>", transform = without_default)]
    queue: Option<Spanned<OrNone<Size>>>,
    /// The most phones that can be connected. Others have to try again later.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Phones>", transform = without_default)]
    phones: Option<Spanned<OrNone<Phones>>>,
}

#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Links")]
struct LinksFile {
    /// Each link between a gNB and the AMF.
    #[serde(default)]
    n2: LinkFile,
    /// Each link between a gNB and the UPF.
    #[serde(default)]
    n3: LinkFile,
    /// The link between the SMF and the UPF.
    #[serde(default)]
    n4: LinkFile,
    /// The link between the UPF and the data network.
    #[serde(default)]
    n6: LinkFile,
    /// Each link between two gNBs.
    #[serde(default)]
    xn: LinkFile,
    /// Calls between the core functions. They have no size here, so they only take time.
    #[serde(default)]
    sbi: SbiFile,
}

#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "GnbLinks")]
struct GnbLinksFile {
    /// Its link to the AMF.
    #[serde(default)]
    n2: LinkFile,
    /// Its link to the UPF.
    #[serde(default)]
    n3: LinkFile,
    /// What it sends to other gNBs.
    #[serde(default)]
    xn: LinkFile,
}

/// What the links of this UPF can carry. What is absent is as in the section `limits`.
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "UpfLimits")]
pub(super) struct UpfLimitsFile {
    /// What its links can carry.
    #[serde(default)]
    links: UpfLinksFile,
}

#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "UpfLinks")]
struct UpfLinksFile {
    /// Its links to gNBs. What a gNB says about its `n3` itself counts first.
    #[serde(default)]
    n3: LinkFile,
    /// Its link to the SMF.
    #[serde(default)]
    n4: LinkFile,
    /// Its links to the servers.
    #[serde(default)]
    n6: LinkFile,
}

/// What each direction of a link can carry.
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "LinkLimits")]
struct LinkFile {
    /// What it carries, with the headers of tunnels.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Rate>", transform = without_default)]
    rate: Option<Spanned<OrNone<Rate>>>,
    /// How long everything takes from when it is sent until it arrives.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Delay>", transform = without_default)]
    delay: Option<Spanned<OrNone<Delay>>>,
    /// How much can wait. What finds no room is lost, and on `n2` and `xn`, signaling is sent again later. At
    /// least 2kB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Size>", transform = without_default)]
    queue: Option<Spanned<OrNone<Size>>>,
}

#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SbiLimits")]
struct SbiFile {
    /// How long each message takes.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitSchema<Delay>", transform = without_default)]
    delay: Option<Spanned<OrNone<Delay>>>,
}

/// How long something takes on its way.
#[derive(Clone, Copy)]
pub(super) struct Delay(Random);

/// A time that is always the same, or how it varies.
#[derive(JsonSchema)]
#[schemars(untagged, rename = "Delay")]
#[expect(dead_code, reason = "only describes a delay in the schema")]
enum DelaySchema {
    Always(Time),
    Varies(EachTimeSchema<Time>),
}

/// A number of phones, at least 1.
#[derive(Clone, Copy, JsonSchema)]
pub(super) struct Phones(#[schemars(range(min = 1))] u32);

/// A limit, or `none`.
#[derive(Clone, Copy)]
pub(super) enum OrNone<T> {
    Is(T),
    None,
}

/// What a step makes of a limit: a value, a share of the usual one, or `none`.
#[derive(Clone, Copy)]
pub(super) enum Changed<T> {
    Is(T),
    Share(u16),
    None,
}

/// The value of a limit, which also stands for a number.
pub(super) trait Value: Copy + Sized {
    type Number: Quantity;

    fn number(self) -> Self::Number;

    fn read(text: &str) -> Result<Self, String>;

    /// Only some values are plain numbers.
    fn read_number(number: u64) -> Result<Self, String> {
        Self::read(&number.to_string())
    }

    /// Only some values can be random.
    fn read_map(_: &Node) -> Result<Self, String> {
        Err("invalid type: map, expected a limit or `none`".to_owned())
    }
}

impl Value for Rate {
    type Number = BitRate;

    fn number(self) -> BitRate {
        self.0
    }

    fn read(text: &str) -> Result<Self, String> {
        text.to_owned().try_into()
    }
}

impl Value for Size {
    type Number = u64;

    fn number(self) -> u64 {
        self.0
    }

    fn read(text: &str) -> Result<Self, String> {
        text.to_owned().try_into()
    }
}

impl Value for Time {
    type Number = Duration;

    fn number(self) -> Duration {
        self.0
    }

    fn read(text: &str) -> Result<Self, String> {
        text.to_owned().try_into()
    }
}

impl Value for Delay {
    type Number = Random;

    fn number(self) -> Random {
        self.0
    }

    fn read(text: &str) -> Result<Self, String> {
        drawn::time(drawn::Written::Text(text.to_owned())).map(|nanos| Self(Random::Fixed(nanos)))
    }

    fn read_map(map: &Node) -> Result<Self, String> {
        let delay = drawn(map, drawn::time).map_err(|(_, message)| message)?;
        match (problem_of(&delay), delay) {
            (Some(problem), _) => Err(problem),
            (None, crate::Value::EachTime(Random::Exponential { average: 0, .. })) => {
                Err("`average` has to be more than zero".to_owned())
            }
            (None, crate::Value::EachTime(random)) => Ok(Self(random)),
            (None, _) => Err(
                "a delay that varies does so all the time, so write it as {each_time: {from: 4ms, to: 9ms}}"
                    .to_owned(),
            ),
        }
    }
}

impl JsonSchema for Delay {
    fn schema_name() -> Cow<'static, str> {
        DelaySchema::schema_name()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        DelaySchema::json_schema(generator)
    }
}

impl Value for Phones {
    type Number = u32;

    fn number(self) -> u32 {
        self.0
    }

    fn read(text: &str) -> Result<Self, String> {
        Err(format!("invalid number {text:?}, expected a whole one"))
    }

    fn read_number(number: u64) -> Result<Self, String> {
        let number =
            u32::try_from(number).map_err(|_| "this is more than 4294967295".to_owned())?;
        if number == 0 {
            return Err("`phones` has to be more than zero".to_owned());
        }
        Ok(Self(number))
    }
}

impl<T: Value> Changed<T> {
    pub(super) fn into_limit(self) -> NewLimit<T::Number> {
        match self {
            Self::Is(value) => NewLimit::Is(value.number()),
            Self::Share(percent) => NewLimit::Share(percent),
            Self::None => NewLimit::None,
        }
    }

    fn read(text: &str) -> Result<Self, String> {
        let Some(digits) = text.strip_suffix('%') else {
            return if text == NONE {
                Ok(Self::None)
            } else {
                T::read(text).map(Self::Is)
            };
        };
        let is_plain =
            digits.bytes().all(|digit| digit.is_ascii_digit()) && !digits.starts_with('0');
        let percent = digits.parse().ok().filter(|_| is_plain);
        let percent = percent.filter(|percent| *percent <= MAX_SHARE);
        percent.map(Self::Share).ok_or_else(|| {
            format!(
                "invalid share {text:?}, expected a whole number from 1 to {MAX_SHARE} and a percent \
                 sign, such as 50%"
            )
        })
    }
}

/// What the file has in the place of a limit. It is read in the same way for all of them, because everybody who runs a core
/// in the browser downloads what is there for each.
enum Written {
    Text(String),
    Number(u64),
    Map(Node),
}

impl<'de> Deserialize<'de> for Written {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TextOrNumber;

        impl<'de> Visitor<'de> for TextOrNumber {
            type Value = Written;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a limit or `none`")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Written, E> {
                Ok(Written::Text(text.to_owned()))
            }

            fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<Written, E> {
                Ok(Written::Number(number))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Written, A::Error> {
                let map = Yaml::deserialize(MapAccessDeserializer::new(map))?;
                Ok(Written::Map(Node::new(map)))
            }
        }

        deserializer.deserialize_any(TextOrNumber)
    }
}

impl<'de, T: Value> Deserialize<'de> for Changed<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let read = match Written::deserialize(deserializer)? {
            Written::Text(text) => Self::read(&text),
            Written::Number(number) => T::read_number(number).map(Self::Is),
            Written::Map(map) => T::read_map(&map).map(Self::Is),
        };
        read.map_err(D::Error::custom)
    }
}

impl<'de, T: Value> Deserialize<'de> for OrNone<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Changed::deserialize(deserializer)? {
            Changed::Is(value) => Ok(Self::Is(value)),
            Changed::None => Ok(Self::None),
            Changed::Share(_) => Err(D::Error::custom(
                "only a step with `change_limits` can say a share",
            )),
        }
    }
}

/// The word for no limit.
#[derive(JsonSchema)]
#[serde(rename_all = "snake_case")]
#[expect(dead_code, reason = "only describes the word in the schema")]
pub(super) enum NoLimit {
    None,
}

/// A share of what holds without any step.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the text of a share in the schema")]
pub(super) struct ShareText(#[schemars(regex(pattern = r"^([1-9][0-9]{0,2}|1000)%$"))] String);

#[derive(JsonSchema)]
#[schemars(untagged, rename = "{T}OrNone")]
#[expect(dead_code, reason = "only describes a limit in the schema")]
pub(super) enum LimitSchema<T> {
    Is(T),
    None(NoLimit),
}

#[derive(JsonSchema)]
#[schemars(untagged, rename = "Changed{T}")]
#[expect(dead_code, reason = "only describes a limit in the schema")]
pub(super) enum ChangedSchema<T> {
    Is(T),
    Share(ShareText),
    None(NoLimit),
}

/// What the file says about a limit, or what holds if it says nothing.
pub(super) fn or_usual<T: Value>(
    written: Option<&Spanned<OrNone<T>>>,
    usual: Option<T::Number>,
) -> Option<T::Number> {
    match written.map(|written| written.value) {
        Some(OrNone::Is(value)) => Some(value.number()),
        Some(OrNone::None) => None,
        None => usual,
    }
}

/// So that it makes no difference whether a file spells out that something takes no time.
fn delay_or_usual(
    written: Option<&Spanned<OrNone<Delay>>>,
    usual: Option<Random>,
) -> Option<Random> {
    or_usual(written, usual).filter(|time| *time != Random::Fixed(0))
}

/// See [`delay_or_usual`].
pub(super) fn time_or_usual(
    written: Option<&Spanned<OrNone<Time>>>,
    usual: Option<Duration>,
) -> Option<Duration> {
    or_usual(written, usual).filter(|time| !time.is_zero())
}

impl CellFile {
    fn limits(&self, usual: CellLimits) -> CellLimits {
        CellLimits {
            downlink: or_usual(self.downlink.as_ref(), usual.downlink),
            uplink: or_usual(self.uplink.as_ref(), usual.uplink),
            delay: delay_or_usual(self.delay.as_ref(), usual.delay),
            queue: or_usual(self.queue.as_ref(), usual.queue),
            phones: or_usual(self.phones.as_ref(), usual.phones),
        }
    }

    /// A queue where nothing waits, and what is missing for that.
    fn useless_queue(&self, limits: &CellLimits) -> Option<(Location, String)> {
        let has_rate = limits.downlink.is_some() || limits.uplink.is_some();
        let at = written_at(self.queue.as_ref()).filter(|_| !has_rate)?;
        Some((at, useless_queue("`downlink` or `uplink`")))
    }
}

impl LinkFile {
    fn limits(&self, usual: LinkLimits) -> LinkLimits {
        LinkLimits {
            rate: or_usual(self.rate.as_ref(), usual.rate),
            delay: delay_or_usual(self.delay.as_ref(), usual.delay),
            queue: or_usual(self.queue.as_ref(), usual.queue),
        }
    }

    /// The same for a link.
    fn useless_queue(&self, limits: Option<&LinkLimits>) -> Option<(Location, String)> {
        let has_rate = limits.is_some_and(|limits| limits.rate.is_some());
        let at = written_at(self.queue.as_ref()).filter(|_| !has_rate)?;
        Some((at, useless_queue("`rate`")))
    }

    fn place(&self) -> Option<Location> {
        let all = [
            place(self.rate.as_ref()),
            place(self.delay.as_ref()),
            place(self.queue.as_ref()),
        ];
        all.into_iter()
            .flatten()
            .min_by_key(|at| (at.line(), at.column()))
    }
}

/// Whether one of these steps may give a rate to a link of this node on this interface. `is_kind` says which names
/// are of nodes like this one.
fn may_change(
    steps: &[LimitChange],
    on: FaultInterface,
    node: &Name,
    is_kind: impl Fn(&Name) -> bool,
) -> bool {
    steps.iter().any(|step| {
        let LimitChange::Links {
            interface,
            from,
            to,
            ..
        } = step
        else {
            return false;
        };
        let ends = || [from, to].into_iter().flatten();
        let others = ends().filter(|name| is_kind(name) && *name != node).count();
        // Only links on Xn have such a node at both ends.
        let most = usize::from(*interface == FaultInterface::Xn);
        *interface == on && others <= most
    })
}

/// Where a number is, if there is one and not `none`.
pub(super) fn written_at<T>(written: Option<&Spanned<OrNone<T>>>) -> Option<Location> {
    let written = written.filter(|written| matches!(written.value, OrNone::Is(_)));
    written.map(|written| written.referenced)
}

fn check_queue(queue: Option<&Spanned<OrNone<Size>>>, problems: &mut Problems) {
    if let Some(Spanned {
        value: OrNone::Is(size),
        referenced: at,
        ..
    }) = queue
        && size.0 < MIN_QUEUE
    {
        problems.add(*at, short_queue());
    }
}

pub(super) fn short_queue() -> String {
    "a queue needs at least 2kB, so that the longest packet has room".to_owned()
}

pub(super) fn useless_queue(rate: &str) -> String {
    format!("nothing ever waits here without {rate}, so this queue does nothing")
}

impl GnbLinksFile {
    fn each(&self) -> [(FaultInterface, &LinkFile); 3] {
        [
            (FaultInterface::N2, &self.n2),
            (FaultInterface::N3, &self.n3),
            (FaultInterface::Xn, &self.xn),
        ]
    }
}

impl UpfLinksFile {
    fn each(&self) -> [(FaultInterface, &LinkFile); 3] {
        [
            (FaultInterface::N3, &self.n3),
            (FaultInterface::N4, &self.n4),
            (FaultInterface::N6, &self.n6),
        ]
    }
}

impl LinksFile {
    /// All but the SBI.
    fn each(&self) -> [(FaultInterface, &LinkFile); 5] {
        [
            (FaultInterface::N2, &self.n2),
            (FaultInterface::N3, &self.n3),
            (FaultInterface::Xn, &self.xn),
            (FaultInterface::N4, &self.n4),
            (FaultInterface::N6, &self.n6),
        ]
    }
}

impl LimitsFile {
    fn limits(&self) -> Limited {
        let links = self.links.each().into_iter();
        let links = links.map(|(interface, link)| (interface, link.limits(LinkLimits::default())));
        let sbi = LinkLimits {
            delay: delay_or_usual(self.links.sbi.delay.as_ref(), None),
            ..LinkLimits::default()
        };
        let links = links.chain([(FaultInterface::Sbi, sbi)]);
        Limited {
            cell: self.cell.limits(CellLimits::default()),
            links: with_limits(links),
        }
    }
}

impl GnbLimitsFile {
    /// What holds for this gNB, if this is what holds for the others.
    fn limits(&self, usual: &Limited) -> Limited {
        let links = self.links.each().into_iter().map(|(interface, link)| {
            let usual = usual.links.get(&interface).copied();
            (interface, link.limits(usual.unwrap_or_default()))
        });
        Limited {
            cell: self.cell.limits(usual.cell),
            links: with_limits(links),
        }
    }
}

impl UpfLimitsFile {
    /// What holds for this UPF, if this is what holds for the others.
    fn links(&self, usual: &Limited) -> BTreeMap<FaultInterface, LinkLimits> {
        with_limits(self.links.each().into_iter().map(|(interface, link)| {
            let usual = usual.links.get(&interface).copied();
            (interface, link.limits(usual.unwrap_or_default()))
        }))
    }
}

fn with_limits(
    links: impl Iterator<Item = (FaultInterface, LinkLimits)>,
) -> BTreeMap<FaultInterface, LinkLimits> {
    links
        .filter(|(_, limits)| *limits != LinkLimits::default())
        .gather()
}

impl File {
    /// What steps give a rate.
    fn rates_of_steps(&self) -> Vec<LimitChange> {
        fn is_rate(change: Option<NewLimit<BitRate>>) -> bool {
            change.is_some_and(|change| change != NewLimit::None)
        }
        let is_function = |name: &Name| self.function(name).is_some();
        let changes = (self.timeline.values()).filter_map(|step| step.limit_change(is_function));
        let rates = changes.filter(|change| match change {
            LimitChange::Cell { change, .. } => is_rate(change.downlink) || is_rate(change.uplink),
            LimitChange::Links { change, .. } => is_rate(change.rate),
            LimitChange::Function { .. } => false,
        });
        rates.collect()
    }

    /// What gNBs say about limits, and what they have.
    fn limits_of_gnbs(&self, usual: &Limited) -> Vec<(&Name, &GnbLimitsFile, Limited)> {
        let gnbs = self.gnbs.iter().filter_map(|(name, gnb)| {
            let (written, mut limits) = (gnb.limits.as_ref()?, gnb.limits(usual));
            // What the gNB does not say itself, a UPF can say.
            if written.links.n3.queue.is_some()
                && let Some(link) = self.n3_to_upfs(name, gnb, usual)
            {
                limits.links.insert(FaultInterface::N3, link);
            }
            Some((name, written, limits))
        });
        gnbs.collect()
    }

    /// The same for the links of UPFs.
    fn limits_of_upfs(
        &self,
        usual: &Limited,
    ) -> Vec<(&Name, &UpfLimitsFile, BTreeMap<FaultInterface, LinkLimits>)> {
        let upfs = self.upfs().into_iter().flatten().filter_map(|(name, upf)| {
            let written = upf.value.limits.as_ref()?;
            let mut limits = written.links(usual);
            // A gNB can have the rate for a queue of its UPF.
            if written.links.n3.queue.is_some()
                && let Some(link) = self.n3_to_gnbs(name, &upf.value, usual)
            {
                limits.insert(FaultInterface::N3, link);
            }
            Some((name, written, limits))
        });
        upfs.collect()
    }

    /// The queues of gNBs where nothing waits. The gNBs of a group share one place in the file, so it has to be so for
    /// all of them.
    fn queue_hints_of_gnbs(
        &self,
        gnbs: &[(&Name, &GnbLimitsFile, Limited)],
        steps: &[LimitChange],
    ) -> Vec<Option<(Location, String)>> {
        let is_gnb = |name: &Name| self.gnbs.contains_key(name);
        let (mut useless, mut useful) = (Vec::new(), Vec::new());
        let mut note = |queue: Option<&Spanned<OrNone<Size>>>, hint: Option<_>| {
            let Some(at) = written_at(queue) else { return };
            match hint {
                Some(hint) if !useless.iter().any(|(other, _)| *other == at) => useless.push(hint),
                None if !useful.contains(&at) => useful.push(at),
                _ => {}
            }
        };
        for (name, own, limits) in gnbs {
            let has_step = (steps.iter())
                .any(|step| matches!(step, LimitChange::Cell { gnb, .. } if gnb == *name));
            let hint = own.cell.useless_queue(&limits.cell);
            note(own.cell.queue.as_ref(), hint.filter(|_| !has_step));
            for (on, link) in own.links.each() {
                let hint = link.useless_queue(limits.links.get(&on));
                let has_step = may_change(steps, on, name, is_gnb);
                note(link.queue.as_ref(), hint.filter(|_| !has_step));
            }
        }
        useless.retain(|(at, _)| !useful.contains(at));
        useless.into_iter().map(Some).collect()
    }

    /// Says where nothing waits in a queue, unless something else in the file may change that.
    fn queue_hints(&self, hints: &mut Problems) {
        // A file with the numbers of a preset written out has its queues too, which nobody chose.
        let is_copy = |limits: &&LimitsFile| {
            let preset = limits.based_on.as_ref();
            preset.is_some_and(|preset| Kind::Limits.unknown_one(&preset.value).is_none())
        };
        let of_all = self.limits.as_ref().filter(|limits| !is_copy(limits));
        let steps = self.rates_of_steps();
        let usual = self.usual_limits().all;
        let gnbs = self.limits_of_gnbs(&usual);
        let upfs = self.limits_of_upfs(&usual);
        let mut found = Vec::new();
        // A gNB may have a rate of its own.
        let has_step = (steps.iter()).any(|step| matches!(step, LimitChange::Cell { .. }));
        let cell = of_all.map(|limits| &limits.cell).filter(|cell| {
            let mut gnbs = gnbs.iter();
            !has_step && gnbs.all(|(_, _, of_gnb)| cell.useless_queue(&of_gnb.cell).is_some())
        });
        found.extend(cell.map(|cell| cell.useless_queue(&usual.cell)));
        // So may a UPF.
        let of_nodes = || {
            let of_gnbs = gnbs.iter().map(|(_, _, of_gnb)| &of_gnb.links);
            of_gnbs.chain(upfs.iter().map(|(_, _, of_upf)| of_upf))
        };
        let links = of_all.into_iter().flat_map(|limits| limits.links.each());
        let links = links.filter(|(on, link)| {
            let has_step = (steps.iter()).any(
                |step| matches!(step, LimitChange::Links { interface, .. } if interface == on),
            );
            let mut limits = of_nodes();
            !has_step && limits.all(|limits| link.useless_queue(limits.get(on)).is_some())
        });
        found.extend(links.map(|(on, link)| link.useless_queue(usual.links.get(&on))));
        found.extend(self.queue_hints_of_gnbs(&gnbs, &steps));
        let is_upf = |name: &Name| self.is_upf(name.as_str());
        for (name, own, of_upf) in &upfs {
            let links = own.links.each().into_iter();
            let links = links.filter(|(on, _)| !may_change(&steps, *on, name, is_upf));
            found.extend(links.map(|(on, link)| link.useless_queue(of_upf.get(&on))));
        }
        let functions = of_all.into_iter().flat_map(|limits| &limits.functions);
        let can_wait = self.functions_can_wait();
        for (name, function) in functions {
            let can_wait = can_wait.get(name).copied().unwrap_or_default();
            found.extend(function.value.useless_queues(can_wait));
        }
        let of_preset = self
            .limits
            .as_ref()
            .and_then(|limits| place(limits.preset.as_ref()));
        for (at, message) in found.into_iter().flatten() {
            // Whoever takes a preset did not write its queues.
            if of_preset != Some(at) {
                hints.add(at, message);
            }
        }
    }

    /// Says what is not wrong with the limits, but probably not what somebody wants.
    pub(super) fn limit_hints(&self, hints: &mut Problems) {
        self.queue_hints(hints);
        let Some(limits) = &self.limits else { return };
        if let Some(preset) = &limits.preset
            && let Some(newer) = Kind::Limits.newer(&preset.value)
        {
            let message = format!("there is a newer version of this preset, {newer}");
            hints.add(preset.referenced, message);
        }
        if let Some(preset) = &limits.based_on {
            let name = &preset.value;
            let message = Kind::Limits.unknown_one(name).or_else(|| {
                (limits.limits() == Limited::default() && limits.functions.is_empty()).then(|| {
                    format!(
                        "`based_on` only informs, so there are no limits. To get those of the preset, write \
                         `preset: {name}`"
                    )
                })
            });
            if let Some(message) = message {
                hints.add(preset.referenced, message);
            }
        }
    }

    /// What holds without any step, for gNBs that say nothing themselves. It is not scaled yet.
    pub(super) fn usual_limits(&self) -> NetworkLimits {
        let Some(limits) = &self.limits else {
            return NetworkLimits::default();
        };
        let usual = NetworkLimits::default().full_after;
        NetworkLimits {
            all: limits.limits(),
            functions: self.function_limits(),
            full_after: (limits.full_after.as_ref()).map_or(usual, |time| time.value.0),
            scale: limits.scale.map_or(crate::Scale::WHOLE, |scale| scale.0),
        }
    }

    pub(super) fn check_limits(&self, problems: &mut Problems) {
        self.check_function_limits(problems);
        let mut links = Vec::new();
        if let Some(limits) = &self.limits {
            check_queue(limits.cell.queue.as_ref(), problems);
            links.extend(limits.links.each());
        }
        for own in self.gnbs.values().filter_map(|gnb| gnb.limits.as_ref()) {
            check_queue(own.cell.queue.as_ref(), problems);
            links.extend(own.links.each());
        }
        let upfs = self.upfs().into_iter().flatten();
        for own in upfs.filter_map(|(_, upf)| upf.value.limits.as_ref()) {
            links.extend(own.links.each());
        }
        for (interface, written) in links {
            check_queue(written.queue.as_ref(), problems);
            if let Some(at) = written.place()
                && interface == FaultInterface::Xn
                && self.radio.is_none()
            {
                problems.add(at, NO_XN.to_owned());
            }
        }
    }
}

impl File {
    /// What a gNB has on N3 to one of the UPFs that reach it, with a rate if it has one to any of them. `None` if the
    /// file says of none that it does.
    fn n3_to_upfs(&self, name: &Name, gnb: &GnbFile, usual: &Limited) -> Option<LinkLimits> {
        let upfs = self.upfs().into_iter().flatten();
        let links = upfs
            .filter(|(upf, _)| self.is_connected(upf, name))
            .map(|(_, upf)| Self::usual_link(usual, FaultInterface::N3, Some(&upf.value)))
            .map(|of_upf| gnb.n3_limits(of_upf));
        links.max_by_key(|link| link.rate.is_some())
    }

    /// The same for a UPF and the gNBs that it reaches.
    fn n3_to_gnbs(&self, name: &Name, upf: &UpfFile, usual: &Limited) -> Option<LinkLimits> {
        let of_upf = Self::usual_link(usual, FaultInterface::N3, Some(upf));
        let gnbs = self.gnbs.iter();
        let links = gnbs
            .filter(|(gnb, _)| self.is_connected(name, gnb))
            .map(|(_, gnb)| gnb.n3_limits(of_upf));
        links.max_by_key(|link| link.rate.is_some())
    }

    /// What the links of a UPF can carry, if that is not what holds for every UPF, and already scaled.
    pub(super) fn limits_of_upf(&self, upf: &UpfFile) -> Option<UpfLimits> {
        let NetworkLimits {
            all: usual, scale, ..
        } = self.usual_limits();
        let own = upf.limits.as_ref()?.links(&usual);
        if own == UpfLimitsFile::default().links(&usual) {
            return None;
        }
        let of_all = own.get(&FaultInterface::N3).copied().unwrap_or_default();
        let gnbs = self.gnbs.iter().map(|(name, gnb)| {
            let written = gnb.limits.as_ref().map(|limits| &limits.links.n3);
            (name, written.map_or(of_all, |n3| n3.limits(of_all)))
        });
        let n3_to = gnbs.filter(|(_, limits)| *limits != of_all);
        let mut limits = UpfLimits {
            n3_to: n3_to.map(|(name, limits)| (name.clone(), limits)).collect(),
            links: own,
        };
        limits.scale(scale);
        Some(limits)
    }

    /// What a link on this interface has without any step, which goes to this UPF.
    pub(super) fn usual_link(
        usual: &Limited,
        interface: FaultInterface,
        upf: Option<&UpfFile>,
    ) -> LinkLimits {
        let usual = usual.links.get(&interface).copied().unwrap_or_default();
        let own = upf.and_then(|upf| upf.limits.as_ref()).and_then(|own| {
            let mut links = own.links.each().into_iter();
            links.find_map(|(on, link)| (on == interface).then_some(link))
        });
        own.map_or(usual, |own| own.limits(usual))
    }
}

impl GnbFile {
    /// What its N3 has to a UPF whose links have this.
    pub(super) fn n3_limits(&self, usual: LinkLimits) -> LinkLimits {
        let own = self.limits.as_ref();
        own.map_or(usual, |own| own.links.n3.limits(usual))
    }

    /// What its cell and its links can carry.
    pub(super) fn limits(&self, usual: &Limited) -> Limited {
        let own = self.limits.as_ref();
        own.map_or_else(|| usual.clone(), |own| own.limits(usual))
    }

    /// The same if it is not what holds for every gNB, and already scaled.
    pub(super) fn own_limits(&self, usual: &NetworkLimits) -> Option<Limited> {
        let mut own = self.limits.as_ref()?.limits(&usual.all);
        let of_all = GnbLimitsFile::default().limits(&usual.all);
        (own != of_all).then(|| {
            own.scale(usual.scale);
            own
        })
    }
}

/// The keys of a step with `change_limits`.
#[derive(Clone, Copy)]
pub(super) struct ChangeFile<'a> {
    pub(super) downlink: Option<&'a Spanned<Changed<Rate>>>,
    pub(super) uplink: Option<&'a Spanned<Changed<Rate>>>,
    pub(super) rate: Option<&'a Spanned<Changed<Rate>>>,
    pub(super) delay: Option<&'a Spanned<Changed<Delay>>>,
    pub(super) queue: Option<&'a Spanned<Changed<Room>>>,
    pub(super) phones: Option<&'a Spanned<Changed<Phones>>>,
    /// The others, which only a function has, and again its `queue`.
    pub(super) of_function: FunctionChangeFile<'a>,
}

/// What a step is about.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Place<'a> {
    Cell(&'a Name),
    Links {
        interface: FaultInterface,
        from: Option<&'a Name>,
        to: Option<&'a Name>,
    },
    Function(&'a Name),
}

pub(super) fn new<T: Value>(written: Option<&Spanned<Changed<T>>>) -> Option<NewLimit<T::Number>> {
    written.map(|written| written.value.into_limit())
}

impl Place<'_> {
    /// The same cell or function, or all links of the same kind.
    pub(super) const fn whole(self) -> Self {
        match self {
            Self::Links { interface, .. } => Self::Links {
                interface,
                from: None,
                to: None,
            },
            _ => self,
        }
    }
}

impl ChangeFile<'_> {
    pub(super) fn of_cell(&self) -> CellChange {
        CellChange {
            downlink: new(self.downlink),
            uplink: new(self.uplink),
            delay: new(self.delay),
            queue: new(self.queue),
            phones: new(self.phones),
        }
    }

    pub(super) fn of_link(&self) -> LinkChange {
        LinkChange {
            rate: new(self.rate),
            delay: new(self.delay),
            queue: new(self.queue),
        }
    }

    /// Every key by its name, and where it is.
    pub(super) fn keys(&self) -> impl Iterator<Item = (&'static str, Location)> + use<> {
        let keys = [
            ("downlink", place(self.downlink)),
            ("uplink", place(self.uplink)),
            ("rate", place(self.rate)),
            ("delay", place(self.delay)),
            ("queue", place(self.queue)),
            ("phones", place(self.phones)),
            ("at_once", place(self.of_function.at_once)),
            ("time", place(self.of_function.time)),
            ("user_plane", place(self.of_function.user_plane)),
        ];
        keys.into_iter().filter_map(|(key, at)| Some((key, at?)))
    }

    /// Reports keys that do not fit the place, and a step that has none. `is_upf` counts for a function.
    pub(super) fn check_keys(
        &self,
        of: Place<'_>,
        is_upf: bool,
        at: Location,
        problems: &mut Problems,
    ) {
        let (known, message): (&[&str], _) = match of {
            Place::Cell(_) => (
                &["downlink", "uplink", "delay", "queue", "phones"],
                "a cell only has `downlink`, `uplink`, `delay`, `queue` and `phones`",
            ),
            Place::Function(_) => (
                if is_upf {
                    &["at_once", "time", "queue", "user_plane"]
                } else {
                    &["at_once", "time", "queue"]
                },
                "a function only has `at_once`, `time`, `queue` and, if it is a UPF, `user_plane`",
            ),
            Place::Links {
                interface: FaultInterface::Sbi,
                ..
            } => (
                &["delay"],
                "messages on `sbi` have no size, so they can only have a `delay`",
            ),
            Place::Links { .. } => (
                &["rate", "delay", "queue"],
                "a link only has `rate`, `delay` and `queue`",
            ),
        };
        for (key, at) in self.keys().filter(|(key, _)| !known.contains(key)) {
            let message = match of {
                Place::Function(name) if is_upf && ["rate", "delay"].contains(&key) => format!(
                    "a UPF itself has no `{key}`, but its links have, such as \
                     `who: {{interface: n3, from: {name}}}`"
                ),
                _ => message.to_owned(),
            };
            problems.add(at, message);
        }
        if self.keys().next().is_none() {
            let known: Vec<_> = known.iter().map(|key| format!("`{key}`")).collect();
            let message = format!("this changes nothing, so add one of {}", known.join(", "));
            problems.add(at, message);
        }
    }

    /// Whether it sets a rate of a cell or link.
    pub(super) fn has_rate(&self) -> bool {
        let rates = [self.downlink, self.uplink, self.rate];
        let mut rates = rates.into_iter().filter_map(new);
        rates.any(|rate| rate != NewLimit::None)
    }

    /// Reports what makes no sense for a cell or link that has these limits without the step. `of` names it. Another
    /// step may give it a rate.
    pub(super) fn check_values(
        &self,
        of: &dyn fmt::Display,
        usual: Usual<'_>,
        may_get_rate: bool,
        problems: &mut Problems,
    ) {
        let (has, queue, has_rate): (Vec<_>, _, _) = match usual {
            Usual::Cell(usual) => {
                let new = usual.changed(&self.of_cell());
                let has = vec![
                    ("downlink", usual.downlink.is_some()),
                    ("uplink", usual.uplink.is_some()),
                    ("delay", usual.delay.is_some()),
                    ("queue", usual.queue.is_some()),
                    ("phones", usual.phones.is_some()),
                ];
                (
                    has,
                    new.queue,
                    new.downlink.is_some() || new.uplink.is_some(),
                )
            }
            Usual::Link(usual) => {
                let new = usual.changed(&self.of_link());
                let has = vec![
                    ("rate", usual.rate.is_some()),
                    ("delay", usual.delay.is_some()),
                    ("queue", usual.queue.is_some()),
                ];
                (has, new.queue, new.rate.is_some())
            }
        };
        let shares = [
            share(self.downlink),
            share(self.uplink),
            share(self.rate),
            share(self.delay),
            share(self.queue),
            share(self.phones),
        ];
        let shares: Vec<_> = shares
            .into_iter()
            .flatten()
            .map(|at| (at.line(), at.column()))
            .collect();
        for (key, at) in self.keys() {
            let is_share = shares.contains(&(at.line(), at.column()));
            if is_share && has.contains(&(key, false)) {
                problems.add(
                    at,
                    format!("{of} usually has no `{key}`, so there is no share of it"),
                );
            }
        }
        let Some(at) = place(self.queue) else { return };
        if let Some(Changed::Is(Room::Messages(_))) = self.queue.map(|queue| queue.value) {
            let message = "the queue of a cell or link needs a unit (B, kB, MB, GB), such as 2MB";
            problems.add(at, message.to_owned());
            return;
        }
        if queue.is_some_and(|queue| queue < MIN_QUEUE) {
            problems.add(at, short_queue());
        }
        if queue.is_some() && !has_rate && !may_get_rate {
            let rate = match usual {
                Usual::Cell(_) => "`downlink` or `uplink`",
                Usual::Link(_) => "`rate`",
            };
            problems.add(at, useless_queue(rate));
        }
    }
}

/// What holds without any step.
#[derive(Clone, Copy)]
pub(super) enum Usual<'a> {
    Cell(&'a CellLimits),
    Link(&'a LinkLimits),
}

pub(super) fn share<T: Value>(written: Option<&Spanned<Changed<T>>>) -> Option<Location> {
    written
        .filter(|written| matches!(written.value, Changed::Share(_)))
        .map(|written| written.referenced)
}
