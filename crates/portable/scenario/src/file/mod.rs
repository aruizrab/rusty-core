//! The file as written, with the position of every value that a later check
//! can complain about.

use std::cell::OnceCell;
use std::time::Duration;

use rusty_core_codec::nas;
use rusty_core_types::{
    Gather as _, GnbId, PduSessionId, Plmn, Snssai, Tac,
    collections::{BTreeMap, BTreeSet},
};
use schemars::JsonSchema;
use serde::de::value::Error as ValueError;
use serde::de::{DeserializeOwned, Error as _, IgnoredAny, IntoDeserializer as _};
use serde::{Deserialize, Deserializer};
use serde_saphyr::options::MergeKeyPolicy;
use serde_saphyr::{Budget, Location, UserMessageFormatter};

use crate::{
    Capture, Eir, Gnb, Interface, MEASURE_EVERY, Name, Network, Nssf, Pcf, Phone, Problem,
    ProfileName, RadioProtection, Scenario, Security, Stop, TableFormat, UpfChoice, What,
    events::TIMELINE,
    faults::{DATA_NETWORK, UPF},
    groups::traffic_end,
    limit_presets,
    limits::Scaled as _,
    spanned::Spanned,
    yaml::Node,
};

mod admission;
mod by_slice;
mod can_fill;
mod changes;
mod contracts;
mod data;
mod drawn;
mod flows;
mod functions;
mod gnb_groups;
mod groups;
mod growth;
mod habits;
mod limits;
mod moves;
mod old;
mod open;
mod order;
mod phones;
mod profiles;
mod radio;
mod spread;
mod start;
mod timeline;
mod traffic;
mod user_plane;
mod values;
mod who;

use admission::NsacfFile;
use contracts::ContractFiles;
use gnb_groups::GnbGroups;
use groups::GroupFile;
pub use growth::Growth;
use habits::TimeOfDay;
use limits::{GnbLimitsFile, LimitsFile};
pub use open::{Added, OpenScenario};
use phones::{PhoneFile, WrittenPhone};
use profiles::{Profiles, ReadProfiles};
use radio::{FIRST_CHANNEL, LAST_CHANNEL, PositionFile, RadioFile};
use timeline::StepFile;
use user_plane::{MAX_SERVERS, MAX_UPFS, Reach, ServerFile, ServerFiles, UpfFile, UpfFiles};

pub(crate) const FORMAT: u32 = 2;
/// The most slices that the subscription of one phone can have. This is our
/// choice: TS 23.501 §5.15.3 only limits how many the UDM sends to an AMF.
pub(crate) const MAX_SLICES: usize = 16;
/// The most slices that a phone can ask for (TS 24.501 §9.11.3.37).
const MAX_REQUESTED_SLICES: usize = 8;
/// The data session that a step is about if it does not say which, and the one of the
/// phones in a group.
pub(crate) const DEFAULT_SESSION: PduSessionId = match PduSessionId::new(1) {
    Ok(session) => session,
    Err(_) => panic!("1 is a valid number"),
};

const NO_XN: &str = "`xn` needs the section `radio`, because only moving phones need it";
/// Our choice. There are more than ten measurements for each interval, also if nothing happens.
pub(crate) const MIN_MEASURE_EVERY: Duration = Duration::from_millis(1);
/// Our choice. With less, the phone could be let go while the core still answers it.
const MIN_INACTIVITY: Duration = Duration::from_secs(1);
/// The same as in the AMF.
const DEFAULT_PERIODIC_UPDATE: Duration = Duration::from_hours(1);

/// Stands for a [`BTreeMap`] in the schema, because Schemars does not know ours.
#[expect(clippy::disallowed_types, reason = "only its schema is used")]
type SchemaMap<K, V> = std::collections::BTreeMap<K, V>;

/// A Rusty Core scenario: one complete experiment.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "Rusty Core scenario")]
pub(crate) struct File {
    /// Version of this file format, which is 2.
    #[schemars(with = "u32", extend("const" = FORMAT))]
    format: Spanned<u32>,
    /// Start of every random stream. The same scenario, seed and version give
    /// the same bytes.
    #[schemars(with = "u64")]
    seed: Spanned<u64>,
    /// The time of day at the start of the run, such as "06:00". Only `habits` with several parts of the day
    /// need it. Steps count from the start of the run anyway.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "TimeOfDay", transform = without_default)]
    starts_at: Option<Spanned<TimeOfDay>>,
    /// The core network.
    network: NetworkFile,
    /// How well phones hear the gNBs. Needed for groups that move.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RadioFile", transform = without_default)]
    radio: Option<RadioFile>,
    /// What the network can carry, so that it can get full. If absent, everything arrives at once and nothing gets
    /// lost.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "LimitsFile", transform = without_default)]
    limits: Option<LimitsFile>,
    /// Simulated base stations by name.
    #[schemars(with = "SchemaMap<Name, GnbFile>")]
    gnbs: BTreeMap<Name, GnbFile>,
    /// Groups of simulated base stations by name.
    #[serde(default)]
    #[schemars(with = "SchemaMap<Name, gnb_groups::GnbGroupFile>")]
    gnb_groups: GnbGroups,
    /// Simulated phones by name.
    #[serde(rename = "phones")]
    #[schemars(with = "SchemaMap<Name, WrittenPhone>")]
    written_phones: BTreeMap<Name, WrittenPhone>,
    /// Those of them that do nothing by themselves and are nowhere. The others are in `groups`.
    #[serde(skip)]
    phones: BTreeMap<Name, PhoneFile>,
    /// What the network lets phones do, by the name of the contract. As soon as a file has this, phones, gNBs
    /// and UPFs drop what is more than a rate.
    #[serde(default)]
    #[schemars(with = "SchemaMap<Name, contracts::ContractFile>")]
    contracts: ContractFiles,
    /// What phones are and do by themselves, by the name of the profile.
    #[serde(default, rename = "profiles")]
    #[schemars(with = "SchemaMap<ProfileName, changes::WrittenProfile>", transform = without_default)]
    #[expect(dead_code, reason = "they are read by themselves")]
    written_profiles: Option<IgnoredAny>,
    /// What these say, and the presets that groups name themselves.
    #[serde(skip)]
    profiles: Profiles,
    /// Groups of simulated phones by name.
    #[serde(default)]
    #[schemars(with = "SchemaMap<Name, groups::WrittenGroup>")]
    groups: BTreeMap<Name, GroupFile>,
    /// Everything that happens, by the name of the step. Steps at the same time happen in the
    /// order of their names.
    #[schemars(with = "SchemaMap<Name, StepFile>")]
    timeline: BTreeMap<Name, StepFile>,
    /// What to record.
    capture: CaptureFile,
    /// When the run ends.
    stop: StopFile,
    /// What the UPFs reach, once somebody has asked.
    #[serde(skip)]
    reach: OnceCell<Reach>,
    /// The numbers of the steps that a run has already, if something is added to one.
    #[serde(skip)]
    numbers: BTreeMap<Name, u32>,
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NetworkFile {
    /// Mobile country code and network code, such as "999-70".
    #[schemars(with = "String", regex(pattern = r"^[0-9]{3}-[0-9]{2,3}$"))]
    plmn: Plmn,
    /// Slices that every gNB supports and every phone may use.
    #[schemars(with = "Vec<SliceText>", length(min = 1, max = MAX_SLICES), extend("uniqueItems" = true))]
    slices: Spanned<Vec<Spanned<Snssai>>>,
    /// The network slice selection function (NSSF), as `{}`. If absent, the network has none, and
    /// the AMF decides by itself which slices a phone gets.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "NssfFile", transform = without_default)]
    nssf: Option<NssfFile>,
    /// The equipment identity register (5G-EIR), which keeps devices out of the network. If
    /// absent, the network has none, and no phone is asked which device it is.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "EirFile", transform = without_default)]
    eir: Option<EirFile>,
    /// The network slice admission control function (NSACF), which counts the phones and data sessions
    /// in slices and lets nobody in once a slice is full. If absent, slices take any number.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "NsacfFile", transform = without_default)]
    nsacf: Option<NsacfFile>,
    /// How often a phone without a connection says that it is still there, which is every hour
    /// if absent. If it is silent for longer, the core gives it up.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    periodic_update: Option<Spanned<Time>>,
    /// After how long without a packet a data session gives its radio back, although the phone is
    /// connected: whole seconds. If absent, never.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    session_inactivity_timer: Option<Spanned<Time>>,
    /// Whether gNBs tell the core each time that a phone starts or stops resting. Needs a gNB with
    /// `rest_after`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "bool", transform = without_default)]
    report_rests: Option<Spanned<bool>>,
    /// The policy control function (PCF), as `{}`. If absent, the network has none, and data
    /// sessions stay as they were opened.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "PcfFile", transform = without_default)]
    pcf: Option<PcfFile>,
    /// The user plane functions (UPFs), which forward the packets of phones, by name. If absent, the
    /// network has one called `upf`, which reaches every gNB and server.
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "SchemaMap<Name, UpfFile>",
        extend("minProperties" = 1, "maxProperties" = MAX_UPFS),
        transform = without_default
    )]
    upfs: Option<UpfFiles>,
    /// What decides which UPF a data session gets, among those that work, reach the gNB of the phone
    /// and serve the slice. Needs the key `upfs`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "UpfChoice", extend("default" = "nearest"))]
    upf_choice: Option<Spanned<Word<UpfChoice>>>,
    /// Servers in the data network by name, such as one near some gNBs. There is always one called
    /// `internet` in the center. They answer all that phones send them.
    #[serde(default)]
    #[schemars(with = "SchemaMap<Name, ServerFile>", extend("maxProperties" = MAX_SERVERS))]
    servers: ServerFiles,
    /// How signaling and the packets of phones are protected.
    #[serde(default)]
    security: Security,
}

/// The function that tells the core which slices a phone gets.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Nssf")]
struct NssfFile {}

/// The register of devices that are not allowed.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Eir")]
struct EirFile {
    /// The phones and groups whose devices are not allowed, such as stolen ones. The core
    /// refuses them when they register.
    #[serde(default)]
    #[schemars(with = "Vec<Name>", extend("uniqueItems" = true))]
    prohibited: Vec<Spanned<Name>>,
}

impl EirFile {
    fn into_eir(self) -> Eir {
        let prohibited = self.prohibited.into_iter().map(|name| name.value);
        Eir {
            prohibited: prohibited.gather(),
        }
    }
}

/// The function that tells the core what data sessions may do.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Pcf")]
struct PcfFile {}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GnbFile {
    /// gNB ID, unique in the network: hexadecimal digits, a slash and its size
    /// from 22 to 32 bits, such as "000001/24".
    #[schemars(
        with = "String",
        regex(pattern = r"^[0-9A-Fa-f]{6,8}/(2[2-9]|3[0-2])$")
    )]
    id: Spanned<GnbId>,
    /// Tracking area code of its cell: six hexadecimal digits.
    #[schemars(with = "String", regex(pattern = r"^[0-9A-Fa-f]{6}$"))]
    tracking_area: Spanned<Tac>,
    /// After how long without a message or packet it ends the connection of a phone, such as
    /// "10s". At least one second. The phone stays registered, and connects again when it has
    /// something to send or the core calls it. If absent, never.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    inactivity_timer: Option<Spanned<Time>>,
    /// After how long without a message or packet it lets a phone rest (`RRC_INACTIVE`), such as "2s". At
    /// least one second, and less than the `inactivity_timer`. For the core, the phone stays connected. The
    /// gNB keeps what comes for it, and calls it. If absent, phones never rest here.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    rest_after: Option<Spanned<Time>>,
    /// The gNBs to which it is connected over Xn, so that they can hand phones over to each other
    /// without the AMF. Both have to want that. If absent, all gNBs that share a group of moving
    /// phones with it. Needs the section `radio`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<Name>", extend("uniqueItems" = true), transform = without_default)]
    xn: Option<Spanned<Vec<Spanned<Name>>>>,
    /// Where its antenna is. Needed with the section `radio`, and only possible then.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "PositionFile", transform = without_default)]
    position: Option<Spanned<PositionFile>>,
    /// Height of its antenna above the ground in meters. If absent, what is usual in the
    /// `environment`: 35, 25 or 10.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u8", range(min = 10, max = 150), transform = without_default)]
    height: Option<Spanned<u8>>,
    /// What its cell and links can carry, where that is not as in the section `limits`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "GnbLimitsFile", transform = without_default)]
    limits: Option<GnbLimitsFile>,
    /// Number of the channel of its cell, if that is not the one in `radio` (NR-ARFCN, TS 38.104 §5.4.2.1).
    /// Needs the section `radio`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = FIRST_CHANNEL, max = LAST_CHANNEL), transform = without_default)]
    channel: Option<Spanned<u32>>,
    /// What it cannot do for the packets of phones on the radio. It refuses data sessions that
    /// require it.
    #[serde(default)]
    #[schemars(with = "Vec<RadioProtection>", extend("uniqueItems" = true))]
    cannot_protect: Vec<Spanned<Word<RadioProtection>>>,
}

/// Takes out the default `null`, which the key does not accept.
fn without_default(schema: &mut schemars::Schema) {
    schema.remove("default");
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CaptureFile {
    /// Interfaces to capture. `n2` has the messages of `n1` inside.
    #[schemars(with = "Vec<Interface>", extend("uniqueItems" = true))]
    interfaces: Vec<Spanned<Word<Interface>>>,
    /// Write the generated test keys to the dataset, so that encrypted
    /// signaling can be read.
    #[serde(default)]
    export_keys: bool,
    /// Write a copy of the messages of `n1` that is not encrypted, next to the captures of what
    /// was sent. It needs no keys to be read, and has none.
    #[serde(default)]
    decrypted_n1: bool,
    /// The formats in which the table of events is written: `parquet`, `jsonl` or both. They have
    /// the same rows, but `jsonl` takes many times the space of `parquet`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Vec<TableFormat>",
        length(min = 1),
        extend("uniqueItems" = true, "default" = ["parquet"])
    )]
    tables: Option<TablesFile>,
    /// The length of the intervals for which measurements are computed, such as the number
    /// of registrations. At least `1ms`.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", extend("default" = "1s"))]
    measure_every: Option<Spanned<Time>>,
}

/// The formats of the event table, as a file lists them.
pub(crate) type TablesFile = Spanned<Vec<Spanned<Word<TableFormat>>>>;

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StopFile {
    /// Virtual time at which the run ends. Every step happens before it.
    at: Time,
}

/// A slice: its type (SST) in decimal, optionally followed by a hyphen and a
/// differentiator (SD) of six hexadecimal digits. Examples: "1", "1-0000FF".
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the text of a slice in the schema")]
pub(super) struct SliceText(#[schemars(regex(pattern = r"^[0-9]{1,3}(-[0-9A-Fa-f]{6})?$"))] String);

/// Labels of letters, digits and hyphens with dots in between. A label has at most 63
/// characters, and all of them 99.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the text of a name in the schema")]
struct DnnText(
    #[schemars(
        length(max = 99),
        regex(
            pattern = r"^[0-9A-Za-z]([0-9A-Za-z-]{0,61}[0-9A-Za-z])?(\.[0-9A-Za-z]([0-9A-Za-z-]{0,61}[0-9A-Za-z])?)*$"
        )
    )]
    String,
);

/// Virtual time: a whole number and one of the units ns, us, ms, s, min and h.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
pub(crate) struct Time(
    #[schemars(with = "String", regex(pattern = r"^[0-9]+(ns|us|ms|s|min|h)$"))] pub(crate) Duration,
);

impl TryFrom<String> for Time {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        let (number, unit) = text.split_at(digits);
        let nanos: u64 = match unit {
            "ns" => 1,
            "us" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "min" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => 0,
        };
        if number.is_empty() || nanos == 0 {
            return Err(format!(
                "invalid time {text:?}, expected a whole number and a unit (ns, us, ms, s, min, h), such as 250ms"
            ));
        }
        number
            .parse::<u64>()
            .ok()
            .and_then(|number| number.checked_mul(nanos))
            .map(|nanos| Self(Duration::from_nanos(nanos)))
            .ok_or_else(|| format!("time {text:?} is too long, the limit is about 584 years"))
    }
}

/// Reads a time as scenario files have it: a whole number and one of the units ns, us, ms, s, min and h.
///
/// # Errors
///
/// What is wrong with it.
pub fn duration(text: &str) -> Result<Duration, String> {
    Time::try_from(text.to_owned()).map(|Time(time)| time)
}

/// A share: a whole number from 0 to 100 and a percent sign.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
struct Percent(#[schemars(with = "String", regex(pattern = r"^(100|[1-9]?[0-9])%$"))] u8);

impl TryFrom<String> for Percent {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let number = text.strip_suffix('%').filter(|digits| {
            let is_plain = digits.bytes().all(|digit| digit.is_ascii_digit());
            is_plain && (*digits == "0" || !digits.starts_with('0'))
        });
        number
            .and_then(|digits| digits.parse().ok())
            .filter(|&number| number <= 100)
            .map(Self)
            .ok_or_else(|| {
                format!(
                    "invalid share {text:?}, expected a whole number from 0 to 100 and a \
                     percent sign, such as 10%"
                )
            })
    }
}

/// One of a fixed set of words. The YAML library would also read an enum from a
/// map with one key, such as `{register: }`, which the schema does not allow.
#[derive(Clone)]
pub(crate) struct Word<T>(pub(crate) T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Word<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        word(deserializer).map(Self)
    }
}

/// Reads a [`Word`]. Every enum in the file must be read in one of these ways.
pub(crate) fn word<'de, T, D>(deserializer: D) -> Result<T, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    let text = String::deserialize(deserializer)?;
    // An error of the library's own type would be reported at the key.
    T::deserialize(text.into_deserializer()).map_err(|error: ValueError| D::Error::custom(error))
}

/// Reads a key that may be absent. Without this, it could also be there without a value,
/// which the schema does not allow.
pub(crate) fn present<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Reports a list that has no format, or one twice.
pub(crate) fn check_tables(tables: Option<&TablesFile>, problems: &mut Problems) {
    let Some(tables) = tables else { return };
    if tables.value.is_empty() {
        let message = "a recorded run needs its events in at least one format. Leave `tables` out \
                       to write Parquet";
        problems.add(tables.referenced, message.to_owned());
    }
    let formats = tables.value.iter();
    problems.repeats(
        formats
            .map(|format| (format.referenced, format.value.0))
            .collect(),
        |_, place| format!("this format is already {place}"),
    );
}

/// The listed formats, sorted. Parquet without a list.
pub(crate) fn table_formats(tables: Option<TablesFile>) -> Vec<TableFormat> {
    let Some(tables) = tables else {
        return TableFormat::DEFAULT.to_vec();
    };
    let formats = tables.value.into_iter();
    let mut formats: Vec<_> = formats.map(|format| format.value.0).collect();
    formats.sort();
    formats
}

/// Reads a scenario, or says what has to change in one of an older format, also if only its
/// `format` is new. Also returns what is wrong with groups of gNBs, for [`checked`] to say with the rest.
fn read_scenario(yaml: &str) -> Result<(File, Problems), Vec<Problem>> {
    let mut file = read_folded(yaml)?;
    let problems = file.unfold_gnbs()?;
    Ok((file, problems))
}

/// Does not list the gNBs of groups one by one, which can take a lot of memory.
fn read_folded(yaml: &str) -> Result<File, Vec<Problem>> {
    let tree = read_tree(yaml).map_err(|problem| vec![problem])?;
    let mut file = read_file(&tree).map_err(|found| old::problems(&tree).unwrap_or(found))?;
    file.find_members();
    Ok(file)
}

fn read_file(tree: &Node) -> Result<File, Vec<Problem>> {
    let limits = limit_presets::merged(tree).map_err(|(at, message)| vec![problem(at, message)])?;
    let mut file: File = match limits {
        Some(limits) => read_type(&tree.with("limits", limits)),
        None => read_type(tree),
    }
    .map_err(|problem| vec![problem])?;
    if file.format.value != FORMAT {
        // Whoever calls this says more about it.
        return Err(Vec::new());
    }
    let mut problems = Problems::default();
    let phones = std::mem::take(&mut file.written_phones);
    file.phones = phones::sort(phones, &mut file.groups, &mut problems);
    problems.into_result()?;
    let written = tree.value.get("profiles");
    let read = ReadProfiles::new(written, file.groups.values(), &Profiles::new())?;
    file.profiles = read.presets;
    file.profiles.extend(read.own.named);
    Ok(file)
}

pub(crate) fn parse(yaml: &str) -> Result<Scenario, Vec<Problem>> {
    let (file, problems) = read_scenario(yaml)?;
    checked(&file, problems)?;
    Ok(file.into_scenario())
}

/// Also says what is not wrong, but probably not what somebody wants, in the order of the file.
pub(crate) fn parse_with_hints(yaml: &str) -> Result<(Scenario, Vec<Problem>), Vec<Problem>> {
    let (file, problems) = read_scenario(yaml)?;
    checked(&file, problems)?;
    let mut hints = Problems::default();
    file.limit_hints(&mut hints);
    file.profile_hints(&mut hints);
    file.reach_hints(&mut hints);
    file.contract_hints(&mut hints);
    file.flow_hints(&mut hints);
    file.admission_hints(&mut hints);
    let chosen = file.chosen_kinds();
    let (serving, admission) = (file.serving_priority(), file.admission_priority());
    let guaranteed: Vec<_> = file.guaranteed().collect();
    let has_slice_rates = file.has_slice_rates();
    let scenario = file.into_scenario();
    let largest = scenario.largest_cell();
    for (at, rates) in guaranteed {
        let rates = [rates.guaranteed_uplink, rates.guaranteed_downlink];
        let mut rates = rates.into_iter().zip(largest);
        if rates.any(|(rate, most)| most.is_some_and(|most| rate.get() > most)) {
            let message = "no cell ever carries that much, so every gNB refuses this flow";
            hints.add(at, message.to_owned());
        }
    }
    for step in scenario.for_nobody() {
        if let Some((at, what)) = chosen.get(step) {
            let message = format!("nobody who could do this step gets such a {what}");
            hints.add(*at, message);
        }
    }
    let is_limited = scenario.has_limited_cell();
    // Not only a cell can have no room for a guaranteed rate.
    let admission = admission.filter(|(_, can_matter)| !can_matter || !has_slice_rates);
    for (at, can_matter) in serving.map(|at| (at, true)).into_iter().chain(admission) {
        let message = if !can_matter {
            "this changes nothing, because no flow has a guaranteed rate, and everything else always gets in"
        } else if !is_limited {
            "this changes nothing, because no cell ever gets full. Only a cell with `downlink` or \
             `uplink` in `limits` does"
        } else {
            continue;
        };
        hints.add(at, message.to_owned());
    }
    let hints = hints.into_result().err().unwrap_or_default();
    Ok((scenario, hints))
}

/// Says everything that is wrong, together with these problems.
fn checked(file: &File, mut problems: Problems) -> Result<(), Vec<Problem>> {
    file.check(&mut problems);
    order::check(file, &mut problems);
    problems.into_result()
}

/// Reads a scenario with another seed. The text is the same file with this seed in it.
pub(crate) fn parse_with_seed(yaml: &str, seed: u64) -> Result<(String, Scenario), Vec<Problem>> {
    let mut scenario = parse(yaml)?;
    let tree = read_tree(yaml).map_err(|problem| vec![problem])?;
    let at = tree
        .value
        .get("seed")
        .map_or(Location::UNKNOWN, |seed| seed.referenced);
    scenario.seed = seed;
    let changed = replace(yaml, at, &seed.to_string());
    // With an alias or an anchor, there would be more to change than this number.
    let is_right = |changed: &String| parse(changed).is_ok_and(|found| found == scenario);
    if let Some(changed) = changed.filter(is_right) {
        return Ok((changed, scenario));
    }
    let message = "another seed cannot be put here. Write it as a plain number";
    Err(vec![Problem {
        line: at.line().max(1),
        column: at.column().max(1),
        message: message.to_owned(),
    }])
}

/// The text with something else at one place.
fn replace(text: &str, at: Location, with: &str) -> Option<String> {
    let start = usize::try_from(at.span().byte_offset()?).ok()?;
    let length = usize::try_from(at.span().byte_len()?).ok()?;
    let before = text.get(..start)?;
    let after = text.get(start.checked_add(length)?..)?;
    Some([before, with, after].concat())
}

/// Reads any YAML with the place of everything in it.
pub(crate) fn read_tree(yaml: &str) -> Result<Node, Problem> {
    Node::parse(yaml, read)
}

/// Reads a type from a file that was read before. Fails at the first thing that it does not understand.
///
/// The library has a lot of code for each type that it reads. In a browser, everybody would have to
/// download that, so all parts of a scenario are read from a tree.
fn read_type<T: DeserializeOwned>(tree: &Node) -> Result<T, Problem> {
    tree.read().map_err(|wrong| {
        let (at, message) = wrong.into_parts();
        problem(at.unwrap_or(tree.referenced), message)
    })
}

fn problem(at: Location, message: String) -> Problem {
    Problem {
        line: at.line().max(1),
        column: at.column().max(1),
        message,
    }
}

/// Reads a file without looking for contradictions. Fails at the first thing that it does not
/// understand.
pub(crate) fn read<T: DeserializeOwned>(yaml: &str) -> Result<T, Problem> {
    // The usual limits, but a long file can hold more: at most a value per octet, each with a
    // beginning and an end. More than that can only come from aliases.
    let mut budget = Budget::default();
    budget.max_nodes = budget.max_nodes.max(yaml.len());
    budget.max_events = budget.max_events.max(yaml.len().saturating_mul(2));
    budget.max_total_scalar_bytes = budget.max_total_scalar_bytes.max(yaml.len());
    let options = serde_saphyr::options! {
        budget: Some(budget),
        // YAML features that let a file mean something other than it seems to.
        merge_keys: MergeKeyPolicy::Error,
        strict_booleans: true,
        reject_unsupported_tags: true,
        with_snippet: false,
    };
    serde_saphyr::from_str_with_options(yaml, options).map_err(|error| {
        let at = error.location().unwrap_or(Location::UNKNOWN);
        let (line, column) = (at.line().max(1), at.column().max(1));
        let text = error.render_with_formatter(&UserMessageFormatter);
        let suffix = format!(" at line {line}, column {column}");
        let message = text.strip_suffix(&suffix).unwrap_or(&text).to_owned();
        Problem {
            line,
            column,
            message,
        }
    })
}

/// Contradictions found so far.
#[derive(Default)]
pub(crate) struct Problems {
    found: Vec<Problem>,
    /// Lines up to this one are not in the text that somebody waits for an answer about, but in
    /// what the run has already.
    known_lines: u64,
}

impl Problems {
    /// Returns them in the order of the file, if there are any.
    pub(crate) fn into_result(mut self) -> Result<(), Vec<Problem>> {
        (self.found).sort_by_key(|problem| (problem.line, problem.column));
        // The gNBs of a group are at the same place, and often wrong for the same reasons.
        let mut said = BTreeSet::new();
        self.found
            .retain(|problem| said.insert((problem.line, problem.column, problem.message.clone())));
        if self.found.is_empty() {
            Ok(())
        } else {
            Err(self.found)
        }
    }

    fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    fn append(&mut self, mut others: Self) {
        self.found.append(&mut others.found);
    }

    pub(crate) fn add(&mut self, at: Location, message: String) {
        let (line, column) = (at.line(), at.column());
        self.found.push(Problem {
            line,
            column,
            message,
        });
    }

    /// Whether this is about something that is added to a run.
    const fn has_known(&self) -> bool {
        self.known_lines > 0
    }

    /// Whether this is in what the run has already.
    fn is_known(&self, at: Location) -> bool {
        at.line() <= self.known_lines
    }

    /// The line in its own text, if it is not known.
    fn line(&self, at: Location) -> u64 {
        at.line().saturating_sub(self.known_lines)
    }

    /// Where this is, such as "on line 7".
    fn place(&self, at: Location) -> String {
        if self.is_known(at) {
            "in the run".to_owned()
        } else {
            format!("on line {}", self.line(at))
        }
    }

    /// Reports each value that repeats an earlier one in the file. `message` gets the value and
    /// where the earlier one is, such as "on line 7".
    pub(crate) fn repeats<T: Ord + Clone>(
        &mut self,
        mut values: Vec<(Location, T)>,
        message: impl Fn(&T, &str) -> String,
    ) {
        values.sort_by_key(|(at, _)| (at.line(), at.column()));
        let mut seen = BTreeMap::new();
        for (at, value) in values {
            if let Some(&first) = seen.get(&value) {
                let place = self.place(first);
                self.add(at, message(&value, &place));
            } else {
                seen.insert(value, at);
            }
        }
    }

    /// Reports what a gNB, or each of a group, cannot do and that is in its list more than once.
    fn repeated_protection(&mut self, cannot_protect: &[Spanned<Word<RadioProtection>>]) {
        let missing = cannot_protect.iter();
        self.repeats(
            missing.map(|it| (it.referenced, it.value.0)).collect(),
            |_, place| format!("this protection is already {place}"),
        );
    }
}

fn place<T>(found: Option<&Spanned<T>>) -> Option<Location> {
    found.map(|found| found.referenced)
}

pub(crate) fn foreign_supi(plmn: Plmn) -> String {
    format!("this SUPI does not belong to network {plmn}, and roaming is not supported")
}

fn no_gnb(name: &Name) -> String {
    format!("there is no gNB named {name}")
}

/// Reports what is wrong with the slices that a phone asks for.
fn check_requested_slices(slices: &Spanned<Vec<Spanned<Snssai>>>, problems: &mut Problems) {
    if slices.value.is_empty() {
        let message = "without a slice, leave out the key `requested_slices`".to_owned();
        problems.add(slices.referenced, message);
    }
    if slices.value.len() > MAX_REQUESTED_SLICES {
        let message = format!("a phone can ask for at most {MAX_REQUESTED_SLICES} slices");
        problems.add(slices.referenced, message);
    }
    check_repeated_slices(slices, problems);
}

/// The slices that a phone asks for, sorted.
fn requested_slices(slices: Option<Spanned<Vec<Spanned<Snssai>>>>) -> Vec<Snssai> {
    let slices = slices.into_iter().flat_map(|slices| slices.value);
    let mut slices: Vec<_> = slices.map(|slice| slice.value).collect();
    slices.sort();
    slices
}

/// The network tells the phones this time, and can only name some (TS 24.008 §10.5.7.4a).
pub(crate) fn check_periodic_update(every: Option<&Spanned<Time>>, problems: &mut Problems) {
    let Some(every) = every else {
        return;
    };
    let time = every.value.0;
    let is_whole = time.subsec_nanos() == 0;
    let is_possible = is_whole && nas::Timer::Seconds(time.as_secs()).fits_periodic_updates();
    if !is_possible {
        let message = "phones cannot be told this time. `periodic_update` has to be 1 to 31 times \
                       `2s`, `30s`, `1min`, `10min`, `1h`, `10h` or `320h`";
        problems.add(every.referenced, message.to_owned());
    }
}

impl GnbFile {
    fn check_rest(&self, problems: &mut Problems) {
        let Some(rest) = &self.rest_after else {
            return;
        };
        if rest.value.0 < MIN_INACTIVITY {
            let message = "`rest_after` has to be at least `1s`".to_owned();
            problems.add(rest.referenced, message);
        } else if let Some(timer) = &self.inactivity_timer
            && rest.value.0 >= timer.value.0
        {
            let message = "`rest_after` has to be less than the `inactivity_timer`".to_owned();
            problems.add(rest.referenced, message);
        }
    }
}

/// The SMF tells the UPF this time in 32 bits of seconds, where 0 means never (TS 29.244 §8.2.83).
fn check_session_inactivity(time: Option<&Spanned<Time>>, problems: &mut Problems) {
    let Some(time) = time else {
        return;
    };
    let Time(length) = time.value;
    let is_whole = length.subsec_nanos() == 0;
    if !is_whole || !(1..=u64::from(u32::MAX)).contains(&length.as_secs()) {
        let message = "`session_inactivity_timer` has to be a number of whole seconds, from `1s` to \
                       `4294967295s`, because the UPF is told seconds in 32 bits";
        problems.add(time.referenced, message.to_owned());
    }
}

/// The time in which phones say that they are there, or `None` if it is the usual one, so that it
/// makes no difference whether a file spells that out.
pub(crate) fn other_than_usual(every: Option<Spanned<Time>>) -> Option<Duration> {
    let time = every?.value.0;
    (time != DEFAULT_PERIODIC_UPDATE).then_some(time)
}

/// Reports what is wrong with the slices of a network.
pub(crate) fn check_slices(slices: &Spanned<Vec<Spanned<Snssai>>>, problems: &mut Problems) {
    if slices.value.is_empty() {
        problems.add(
            slices.referenced,
            "a network needs at least one slice".to_owned(),
        );
    }
    if slices.value.len() > MAX_SLICES {
        problems.add(
            slices.referenced,
            format!("a network has at most {MAX_SLICES} slices, because every phone may use all"),
        );
    }

    check_repeated_slices(slices, problems);
}

fn check_repeated_slices(slices: &Spanned<Vec<Spanned<Snssai>>>, problems: &mut Problems) {
    let each = slices.value.iter();
    problems.repeats(
        each.map(|slice| (slice.referenced, &slice.value)).collect(),
        |slice, place| format!("slice {slice} is already {place}"),
    );
}

/// Whether one of these has both.
fn have_both(all: &BTreeSet<BTreeSet<&Name>>, one: &Name, other: &Name) -> bool {
    (all.iter()).any(|gnbs| gnbs.contains(one) && gnbs.contains(other))
}

fn sorted<T: Ord>(values: impl Iterator<Item = T>) -> Vec<T> {
    let mut values: Vec<_> = values.collect();
    values.sort();
    values
}

impl File {
    /// What each gNB says about its connections, where that is not the default, which can also be
    /// spelled out.
    fn chosen_xn(&self) -> BTreeMap<Name, BTreeSet<Name>> {
        let moving = self.gnbs_of_moving_phones();
        let chosen = self.gnbs.iter().filter_map(|(name, gnb)| {
            let others = gnb.xn.as_ref()?.value.iter();
            let others: BTreeSet<_> = others.map(|other| other.value.clone()).gather();
            let mut all = self.gnbs.keys().filter(|other| *other != name);
            let is_default =
                all.all(|other| others.contains(other) || !have_both(&moving, name, other));
            (!is_default).then(|| (name.clone(), others))
        });
        chosen.gather()
    }

    /// For groups of phones that can go from one gNB to another, those that they can use. Many can have the same.
    fn gnbs_of_moving_phones(&self) -> BTreeSet<BTreeSet<&Name>> {
        let moving = self.groups.values().filter(|group| group.place().is_some());
        let gnbs = moving.map(|group| group.gnbs.value.iter().map(|gnb| &gnb.value).gather());
        gnbs.gather()
    }

    /// Whether any two of these gNBs are connected. What only one of two wants is reported elsewhere.
    fn are_some_connected(&self, gnbs: &BTreeSet<&Name>) -> bool {
        let xn = |name| Some(self.gnbs.get(name)?.xn.as_ref());
        // Without `xn`, a gNB is connected to each that does not refuse.
        let open = gnbs.iter().filter(|name| matches!(xn(**name), Some(None)));
        let mut named = gnbs.iter().filter_map(|name| xn(*name)?);
        open.count() > 1 || named.any(|xn| xn.value.iter().any(|other| gnbs.contains(&other.value)))
    }

    /// Reports gNBs that cannot be connected as they say.
    fn check_xn(&self, problems: &mut Problems) {
        let moving = self.gnbs_of_moving_phones();
        let wanted = self.gnbs.iter().filter_map(|(name, gnb)| {
            let others = gnb.xn.as_ref()?.value.iter();
            Some((name, others.map(|other| &other.value).gather()))
        });
        let wanted: BTreeMap<&Name, BTreeSet<&Name>> = wanted.gather();
        // One name in the file can stand for a whole group of gNBs.
        let mut reported = BTreeSet::new();
        // Such a name is only wrong if none of them needs the connection.
        let mut needed = BTreeSet::new();
        let mut not_needed = Vec::new();
        for (name, gnb) in &self.gnbs {
            let Some(others) = &gnb.xn else { continue };
            if self.radio.is_none() {
                problems.add(others.referenced, NO_XN.to_owned());
            }
            let others = others.value.iter();
            problems.repeats(
                others
                    .clone()
                    .map(|other| (other.referenced, &other.value))
                    .collect(),
                |other, place| format!("{other} is already {place}"),
            );
            for other in others {
                let place = (other.referenced.line(), other.referenced.column());
                let message = if other.value == *name {
                    "a gNB has no connection to itself".to_owned()
                } else if self.gnbs.contains_key(&other.value) {
                    let is_needed = self.radio.is_none() || have_both(&moving, name, &other.value);
                    let wanted = wanted.get(&other.value);
                    let message = if wanted.is_some_and(|wanted| !wanted.contains(name)) {
                        format!(
                            "both gNBs have to want the connection, but {} does not name {name}",
                            other.value
                        )
                    } else if is_needed {
                        needed.insert(place);
                        continue;
                    } else {
                        format!(
                            "no group with `area` or `points` has both {name} and {}, so they need no connection",
                            other.value
                        )
                    };
                    if !is_needed {
                        not_needed.push((place, other.referenced, message));
                        continue;
                    }
                    message
                } else {
                    self.no_gnb(&other.value)
                };
                if reported.insert(place) {
                    problems.add(other.referenced, message);
                }
            }
        }
        for (place, at, message) in not_needed {
            if !needed.contains(&place) && reported.insert(place) {
                problems.add(at, message);
            }
        }
    }

    /// Reports everything that is wrong, except for the order of what each phone does.
    fn check(&self, problems: &mut Problems) {
        check_slices(&self.network.slices, problems);
        check_periodic_update(self.network.periodic_update.as_ref(), problems);
        check_session_inactivity(self.network.session_inactivity_timer.as_ref(), problems);
        // Those of groups were compared when they came to the others.
        let listed = self.gnbs.iter();
        let listed = listed.filter(|(name, _)| self.gnb_group_of(name).is_none());
        problems.repeats(
            listed
                .map(|(_, gnb)| (gnb.id.referenced, gnb.id.value))
                .collect(),
            |id, place| format!("gNB ID {id} is already used {place}"),
        );
        for gnb in self.gnbs.values() {
            let area = gnb.tracking_area.value;
            if area.is_reserved() {
                problems.add(
                    gnb.tracking_area.referenced,
                    format!("{area} is reserved and cannot be the code of a tracking area"),
                );
            }
            if let Some(timer) = &gnb.inactivity_timer
                && timer.value.0 < MIN_INACTIVITY
            {
                let message = "`inactivity_timer` has to be at least `1s`".to_owned();
                problems.add(timer.referenced, message);
            }
            gnb.check_rest(problems);
            problems.repeated_protection(&gnb.cannot_protect);
        }
        let mut gnbs = self.gnbs.values();
        if let Some(reports) = &self.network.report_rests
            && reports.value
            && gnbs.all(|gnb| gnb.rest_after.is_none())
        {
            let message = "`report_rests` needs a gNB with `rest_after`".to_owned();
            problems.add(reports.referenced, message);
        }
        self.check_xn(problems);
        self.check_user_plane(problems);
        let phones = self.phones.values().map(|phone| &phone.supi);
        let others = self.groups.values().filter(|group| group.is_listed);
        let phones = phones.chain(others.map(|phone| &phone.first_supi));
        problems.repeats(
            phones.map(|supi| (supi.referenced, &supi.value)).collect(),
            |_, place| format!("this SUPI is already used {place}"),
        );
        let interfaces = self.capture.interfaces.iter();
        problems.repeats(
            interfaces
                .map(|interface| (interface.referenced, interface.value.0))
                .collect(),
            |_, place| format!("this interface is already {place}"),
        );
        check_tables(self.capture.tables.as_ref(), problems);

        let plmn = self.network.plmn;
        for phone in self.phones.values() {
            let supi = phone.supi.value;
            if !self.has_supi(supi) {
                problems.add(phone.supi.referenced, foreign_supi(plmn));
            }
            if !self.gnbs.contains_key(&phone.gnb.value) {
                problems.add(phone.gnb.referenced, self.no_gnb(&phone.gnb.value));
            }
            if let Some(requested) = &phone.requested_slices {
                check_requested_slices(requested, problems);
            }
        }
        self.check_profiles(problems);
        self.check_contracts(problems);
        self.check_flows(problems);
        self.check_time_of_day(problems);
        self.check_groups(problems);
        self.check_radio(problems);
        self.check_limits(problems);
        if let Some(every) = &self.capture.measure_every
            && every.value.0 < MIN_MEASURE_EVERY
        {
            let message = "`measure_every` has to be at least `1ms`".to_owned();
            problems.add(every.referenced, message);
        }
        self.check_names(problems);
        self.check_prohibited(problems);
        self.check_admission(problems);
        self.check_steps(problems);
    }

    /// The register can only forbid the devices of phones and groups that the file has.
    fn check_prohibited(&self, problems: &mut Problems) {
        let names = self.network.eir.iter().flat_map(|eir| &eir.prohibited);
        problems.repeats(
            names
                .clone()
                .map(|name| (name.referenced, &name.value))
                .collect(),
            |name, place| format!("{name} is already listed {place}"),
        );
        for name in names {
            let value = &name.value;
            if self.phones.contains_key(value) || self.groups.contains_key(value) {
                continue;
            }
            let message = match self.group_of(value) {
                Some(group) => format!(
                    "{value} is a phone of the group {group}, of which only all phones can be listed"
                ),
                None => format!("there is no phone or group called {value}"),
            };
            problems.add(name.referenced, message);
        }
    }

    /// Reports things that have the same name, because a step names only one of them.
    fn check_names(&self, problems: &mut Problems) {
        const GNBS: &str = "group of gNBs";
        let gnbs = self.gnbs.iter();
        let gnbs = gnbs.map(|(name, gnb)| ("gNB", name, gnb.id.referenced));
        let gnb_groups = self.gnb_groups.iter();
        let gnb_groups = gnb_groups.map(|(name, it)| (GNBS, name, it.count.referenced));
        let phones = self.phones.iter();
        let phones = phones.map(|(name, phone)| ("phone", name, phone.supi.referenced));
        let groups = self.groups.iter();
        let groups = groups.map(|(name, group)| (group.kind(), name, group.count.referenced));
        let upfs = self.upfs().into_iter().flatten();
        let upfs = upfs.map(|(name, upf)| ("UPF", name, upf.referenced));
        let servers = self.network.servers.iter();
        let servers = servers.map(|(name, server)| ("server", name, server.referenced));
        let kinds = gnbs
            .chain(gnb_groups)
            .chain(phones)
            .chain(groups)
            .chain(upfs)
            .chain(servers);
        // The gNBs of a group are all at one place.
        let mut reported = BTreeSet::new();
        for (kind, name, at) in kinds {
            let taken = |name: &str| {
                self.functions()
                    .chain([DATA_NETWORK, TIMELINE])
                    .chain((kind != "UPF").then_some(UPF))
                    .any(|other| other == name)
            };
            let in_core = matches!(kind, "UPF" | "server");
            let other = if taken(name.as_str()) {
                format!(
                    "`{name}` is the name of a part of every run, so give this {kind} another one"
                )
            } else if kind != "phone" && self.is_listed(name)
                || !matches!(kind, "phone" | GNBS) && self.gnb_groups.contains_key(name)
                || (kind == "group" || in_core) && self.gnbs.contains_key(name)
                || in_core && self.is_group(name)
                || kind == "server" && self.is_upf(name.as_str())
            {
                format!("this {kind} and something else are both called {name}")
            } else if let Some(group) = self.group_of(name).filter(|_| kind != "phone") {
                format!("this {kind} is called {name}, like a phone in the group {group}")
            } else {
                continue;
            };
            if reported.insert((at.line(), at.column())) {
                problems.add(at, other);
            }
        }
    }

    /// When the phones stop sending traffic.
    const fn traffic_end(&self) -> Duration {
        traffic_end(self.stop.at.0)
    }

    fn into_scenario(self) -> Scenario {
        let mut xn = self.chosen_xn();
        let mut limits = self.usual_limits();
        let scale = limits.scale;
        let mut inherited = self.inherited();
        let upfs = self.all_upfs();
        let functions: BTreeSet<_> = self.function_names().into_iter().collect();
        // With one UPF, there is nothing to choose.
        let upf_choice = self.network.upf_choice.as_ref().filter(|_| upfs.len() > 1);
        let upf_choice = upf_choice.map_or(UpfChoice::Nearest, |choice| choice.value.0);
        let slices = self.network.slices.value.into_iter();
        let slices = sorted(slices.map(|slice| slice.value));
        let interfaces = self.capture.interfaces.into_iter();
        let interfaces = sorted(interfaces.map(|interface| interface.value.0));
        let radio = self.radio.as_ref().map(RadioFile::radio);
        let gnbs = self.gnbs.into_iter().map(|(name, gnb)| {
            let gnb = Gnb {
                xn: xn.remove(&name),
                inactivity_timer: gnb.inactivity_timer.as_ref().map(|time| time.value.0),
                rest_after: gnb.rest_after.as_ref().map(|time| time.value.0),
                site: gnb.site(radio.as_ref()),
                limits: gnb.own_limits(&limits),
                cannot_protect: gnb.cannot_protect.iter().map(|it| it.value.0).gather(),
                id: gnb.id.value,
                tracking_area: gnb.tracking_area.value,
            };
            (name, gnb)
        });
        let gnb_groups = self.gnb_groups.into_iter();
        let gnb_groups = gnb_groups.map(|(name, group)| (name, group.into_group()));
        let phones = self.phones.into_iter().map(|(name, phone)| {
            let phone = Phone {
                supi: phone.supi.value,
                gnb: phone.gnb.value,
                subscription: phone.subscription,
                authentication: phone.authentication,
                slice: None,
                requested_slices: requested_slices(phone.requested_slices),
                contract: None,
                movement: None,
            };
            (name, phone)
        });
        let groups = self.groups.into_iter();
        let groups = groups.map(|(name, group)| (name, group.into_group(&self.profiles)));
        let timeline = self.timeline.into_iter().filter_map(|(name, step)| {
            let inherited = inherited.remove(&name);
            let mut step = step.into_step(inherited, &functions)?;
            if let What::ChangeLimits(change) = &mut step.what {
                change.scale(scale);
            }
            Some((name, step))
        });
        let gnbs = gnbs.gather();
        limits.scale(scale);
        Scenario {
            format: self.format.value,
            seed: self.seed.value,
            network: Network {
                plmn: self.network.plmn,
                slices,
                nssf: self.network.nssf.map(|NssfFile {}| Nssf {}),
                eir: self.network.eir.map(EirFile::into_eir),
                nsacf: self.network.nsacf.map(NsacfFile::into_nsacf),
                periodic_update: other_than_usual(self.network.periodic_update),
                session_inactivity_timer: self
                    .network
                    .session_inactivity_timer
                    .map(|it| it.value.0),
                report_rests: self.network.report_rests.is_some_and(|it| it.value),
                pcf: self.network.pcf.map(|PcfFile {}| Pcf {}),
                upfs,
                upf_choice,
                servers: self.network.servers.into_keys().gather(),
                security: self.network.security,
            },
            gnbs,
            gnb_groups: gnb_groups.gather(),
            radio,
            limits,
            phones: phones.gather(),
            contracts: (self.contracts.into_iter())
                .map(|(name, contract)| (name, contract.value.into_contract()))
                .gather(),
            groups: groups.gather(),
            timeline: timeline.gather(),
            capture: Capture {
                interfaces,
                export_keys: self.capture.export_keys,
                decrypted_n1: self.capture.decrypted_n1,
                tables: table_formats(self.capture.tables),
                measure_every: (self.capture.measure_every)
                    .map_or(MEASURE_EVERY, |every| every.value.0),
            },
            starts_at: self.starts_at.map(|time| time.value.0),
            stop: Stop { at: self.stop.at.0 },
        }
    }
}
