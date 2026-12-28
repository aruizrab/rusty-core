//! The file as written, with the position of every value that a later check
//! can complain about.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use rusty_core_codec::nas;
use rusty_core_types::{Dnn, GnbId, PduSessionId, Plmn, Snssai, Supi, Tac};
use schemars::JsonSchema;
use serde::de::value::Error as ValueError;
use serde::de::{DeserializeOwned, Error as _, IntoDeserializer as _};
use serde::{Deserialize, Deserializer};
use serde_saphyr::options::MergeKeyPolicy;
use serde_saphyr::{Budget, Location, Spanned, UserMessageFormatter};

use crate::live::check_format;
use crate::{
    Action, Authentication, Capture, Gnb, Interface, MEASURE_EVERY, Misbehavior, MisbehaviorKind,
    Name, Network, OpenSession, Phone, Problem, Scenario, Security, SessionType, Size, Step, Stop,
    Subscription, TableFormat,
};

mod faults;
mod groups;
mod nssf;
mod open;
mod pcf;
mod radio;

use faults::FaultFile;
use groups::GroupFile;
use nssf::NssfFile;
pub use open::{Added, Growth, OpenScenario};
use pcf::PcfFile;
use radio::{PositionFile, RadioFile};

pub(crate) const FORMAT: u32 = 1;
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

/// The time between two messages of a phone that misbehaves.
const DEFAULT_EVERY: Duration = Duration::from_millis(100);
/// Our choice. There are more than ten measurements for each interval, also if nothing happens.
pub(crate) const MIN_MEASURE_EVERY: Duration = Duration::from_millis(1);
/// Our choice. With less, the phone could be let go while the core still answers it.
const MIN_INACTIVITY: Duration = Duration::from_secs(1);
/// The same as in the AMF.
const DEFAULT_PERIODIC_UPDATE: Duration = Duration::from_hours(1);

/// A Rusty Core scenario: one complete experiment.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "Rusty Core scenario")]
pub(crate) struct File {
    /// Version of this file format. Always 1 for now.
    #[schemars(with = "u32", extend("const" = FORMAT))]
    format: Spanned<u32>,
    /// Start of every random stream. The same scenario, seed and version give
    /// the same bytes.
    #[schemars(with = "u64")]
    seed: Spanned<u64>,
    /// The core network.
    network: NetworkFile,
    /// How well phones hear the gNBs. Needed for groups that move.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "RadioFile", transform = without_default)]
    radio: Option<RadioFile>,
    /// Simulated base stations by name.
    gnbs: BTreeMap<Name, GnbFile>,
    /// Simulated phones by name.
    phones: BTreeMap<Name, PhoneFile>,
    /// Groups of simulated phones by name.
    #[serde(default)]
    groups: BTreeMap<Name, GroupFile>,
    /// What happens to the phones in `phones`, in order of time. Steps at the same
    /// time happen in the order written.
    timeline: Vec<StepFile>,
    /// What goes wrong on purpose, by name. The name tells apart what each fault did.
    #[serde(default)]
    faults: BTreeMap<Name, FaultFile>,
    /// What to record.
    capture: CaptureFile,
    /// When the run ends.
    stop: StopFile,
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
    /// The network slice selection function (NSSF). If absent, the network has none, and the
    /// AMF decides by itself which slices a phone gets.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "NssfFile", transform = without_default)]
    nssf: Option<NssfFile>,
    /// How often a phone without a connection says that it is still there, which is every hour
    /// if absent. If it is silent for longer, the core gives it up.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    periodic_update: Option<Spanned<Time>>,
    /// The policy control function (PCF). If absent, the network has none, and data sessions stay
    /// as they were opened.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "PcfFile", transform = without_default)]
    pcf: Option<PcfFile>,
    /// How signaling is protected.
    #[serde(default)]
    security: Security,
}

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
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PhoneFile {
    /// Permanent identity: "imsi-" and up to 15 digits that start with the
    /// PLMN of the network.
    #[schemars(with = "String", regex(pattern = r"^imsi-[0-9]{5,15}$"))]
    supi: Spanned<Supi>,
    /// Name of the gNB it connects to.
    #[schemars(with = "Name")]
    gnb: Spanned<Name>,
    /// What the core knows about this phone.
    #[serde(default, deserialize_with = "word")]
    subscription: Subscription,
    /// The slices that the phone asks for, 1 to 8. They need not be in the subscription or
    /// in the network, to see how the core refuses them. If absent, the core chooses.
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Vec<SliceText>",
        length(min = 1, max = MAX_REQUESTED_SLICES),
        extend("uniqueItems" = true),
        transform = without_default
    )]
    requested_slices: Option<Spanned<Vec<Spanned<Snssai>>>>,
    /// How this phone and the core authenticate each other.
    #[serde(default, deserialize_with = "word")]
    authentication: Authentication,
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StepFile {
    /// Virtual time since the start of the run, such as "250ms".
    #[schemars(with = "Time")]
    at: Spanned<Time>,
    /// Name of the phone it concerns.
    #[schemars(with = "Name")]
    phone: Spanned<Name>,
    /// What happens.
    #[serde(rename = "do")]
    #[schemars(with = "ActionWord")]
    action: Spanned<Word<ActionWord>>,
    /// Number of the data session that `open_session`, `close_session`,
    /// `network_close_session` or `ping` is about. 1 if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u8", range(min = 1, max = 15), extend("default" = DEFAULT_SESSION.get()))]
    session: Option<Spanned<PduSessionId>>,
    /// What the session of `open_session` should carry. `ipv4` if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "SessionType", extend("default" = SessionType::default()))]
    session_type: Option<Spanned<Word<SessionType>>>,
    /// Name of the data network that `open_session` asks for, such as "internet". The
    /// core chooses if it is absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "DnnText", transform = without_default)]
    dnn: Option<Spanned<Dnn>>,
    /// How many messages a phone sends that misbehaves. 1 if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), extend("default" = 1))]
    count: Option<Spanned<u32>>,
    /// The time between two messages of a phone that misbehaves. More than zero.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", extend("default" = "100ms"))]
    every: Option<Spanned<Time>>,
}

/// Takes out the default `null`, which the key does not accept.
fn without_default(schema: &mut schemars::Schema) {
    schema.remove("default");
}

/// Something that happens to a phone.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "Action")]
enum ActionWord {
    /// The phone starts an initial registration (TS 23.502 §4.2.2.2).
    Register,
    /// The phone deregisters and stays on (TS 24.501 §5.5.2.2).
    Deregister,
    /// The phone deregisters because it is being switched off, so it does not
    /// wait for an answer (TS 24.501 §5.5.2.2).
    SwitchOff,
    /// The network deregisters the phone (TS 24.501 §5.5.2.3).
    NetworkDeregister,
    /// The phone asks for a data session (TS 24.501 §6.4.1).
    OpenSession,
    /// The phone asks to release a data session (TS 24.501 §6.4.3).
    CloseSession,
    /// The network releases a data session (TS 24.501 §6.3.3).
    NetworkCloseSession,
    /// The phone sends one ping to a host in the data network of a session.
    Ping,
    /// The phone misbehaves: it sends again what it sent before.
    Replay,
    /// The phone misbehaves: it asks to be registered again and again, each time on a new
    /// connection, and never answers.
    Flood,
    /// The phone misbehaves: it sends damaged and random messages, also with valid protection.
    Malformed,
    /// The phone misbehaves: it protects messages with keys that the core does not have.
    WrongKeys,
}

impl ActionWord {
    const fn misbehavior(self) -> Option<MisbehaviorKind> {
        Some(match self {
            Self::Replay => MisbehaviorKind::Replay,
            Self::Flood => MisbehaviorKind::Flood,
            Self::Malformed => MisbehaviorKind::Malformed,
            Self::WrongKeys => MisbehaviorKind::WrongKeys,
            Self::Register
            | Self::Deregister
            | Self::SwitchOff
            | Self::NetworkDeregister
            | Self::OpenSession
            | Self::CloseSession
            | Self::NetworkCloseSession
            | Self::Ping => return None,
        })
    }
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
struct SliceText(#[schemars(regex(pattern = r"^[0-9]{1,3}(-[0-9A-Fa-f]{6})?$"))] String);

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

pub(crate) fn parse(yaml: &str) -> Result<Scenario, Vec<Problem>> {
    let file = read::<File>(yaml).map_err(|problem| vec![problem])?;
    checked(file)
}

fn checked(file: File) -> Result<Scenario, Vec<Problem>> {
    let mut problems = Problems::default();
    file.check(&mut problems);
    problems.into_result()?;
    Ok(file.into_scenario())
}

pub(crate) fn size(yaml: &str) -> Result<Size, Problem> {
    read(yaml).map(|file: File| size_of_file(&file))
}

fn size_of_file(file: &File) -> Size {
    let (phones, gnbs, faults) = (file.phones.len(), file.gnbs.len(), file.faults.len());
    let end = file.stop.at.0;
    let mut size = size_of(phones, gnbs, &file.groups, faults, end);
    let xn = file.gnbs.values().filter_map(|gnb| gnb.xn.as_ref());
    size.listed_gnbs += xn.map(|others| others.value.len()).sum::<usize>();
    size
}

fn size_of(
    phones: usize,
    gnbs: usize,
    groups: &BTreeMap<Name, GroupFile>,
    faults: usize,
    end: Duration,
) -> Size {
    let in_groups: u64 = groups.values().map(GroupFile::count).sum();
    let points = groups.values().map(GroupFile::points);
    let turns = groups.values().map(|group| group.turns(end));
    Size {
        phones: phones as u64 + in_groups,
        gnbs,
        faults,
        listed_gnbs: groups.values().map(GroupFile::listed_gnbs).sum(),
        points: points.max().unwrap_or(0),
        turns: turns.max().unwrap_or(0),
    }
}

/// Reads a scenario with another seed. The text is the same file with this seed in it.
pub(crate) fn parse_with_seed(yaml: &str, seed: u64) -> Result<(String, Scenario), Vec<Problem>> {
    let file = read::<File>(yaml).map_err(|problem| vec![problem])?;
    let at = file.seed.referenced;
    let mut scenario = checked(file)?;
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
        if self.found.is_empty() {
            Ok(())
        } else {
            Err(self.found)
        }
    }

    pub(crate) fn add(&mut self, at: Location, message: String) {
        let (line, column) = (at.line(), at.column());
        self.found.push(Problem {
            line,
            column,
            message,
        });
    }

    /// Whether this is in what the run has already.
    fn is_known(&self, at: Location) -> bool {
        at.line() <= self.known_lines
    }

    /// The line in its own text, if it is not known.
    fn line(&self, at: Location) -> u64 {
        at.line().saturating_sub(self.known_lines)
    }

    /// Reports each value that repeats an earlier one in the file. `message` gets the value and
    /// where the earlier one is, such as "on line 7".
    pub(crate) fn repeats<T: Ord>(
        &mut self,
        mut values: Vec<(Location, T)>,
        message: impl Fn(&T, &str) -> String,
    ) {
        values.sort_by_key(|(at, _)| (at.line(), at.column()));
        let mut seen = BTreeMap::new();
        for (at, value) in values {
            if let Some(&first) = seen.get(&value) {
                let place = if self.is_known(first) {
                    "in the run".to_owned()
                } else {
                    format!("on line {}", self.line(first))
                };
                self.add(at, message(&value, &place));
            } else {
                seen.insert(value, at);
            }
        }
    }
}

pub(crate) fn foreign_supi(plmn: Plmn) -> String {
    format!("this SUPI does not belong to network {plmn}, and roaming is not supported")
}

fn no_gnb(name: &Name) -> String {
    format!("there is no gNB named {name}")
}

fn no_phone(name: &Name) -> String {
    format!("there is no phone named {name}")
}

fn no_registration(phone: &Name) -> String {
    format!("{phone} has no registration left that this step could end")
}

fn no_session(phone: &Name, session: PduSessionId) -> String {
    format!("{phone} has no session {session} that this step could close")
}

impl StepFile {
    fn session(&self) -> PduSessionId {
        let written = self.session.as_ref().map(|session| session.value);
        written.unwrap_or(DEFAULT_SESSION)
    }

    /// Reports the keys that mean nothing in this step.
    fn check_keys(&self, problems: &mut Problems) {
        let action = self.action.value.0;
        let opens = action == ActionWord::OpenSession;
        let uses = matches!(
            action,
            ActionWord::CloseSession | ActionWord::NetworkCloseSession | ActionWord::Ping
        );
        let session = self.session.as_ref().map(|session| session.referenced);
        let session_type = (self.session_type.as_ref()).map(|found| found.referenced);
        let dnn = self.dnn.as_ref().map(|dnn| dnn.referenced);
        let misbehaves = action.misbehavior().is_some();
        let misbehaviors = "`replay`, `flood`, `malformed` and `wrong_keys`";
        let count = self.count.as_ref().map(|count| count.referenced);
        let every = self.every.as_ref().map(|every| every.referenced);
        for (key, found, allowed, only) in [
            (
                "session",
                session,
                opens || uses,
                "`open_session`, `close_session`, `network_close_session` and `ping`",
            ),
            ("session_type", session_type, opens, "`open_session`"),
            ("dnn", dnn, opens, "`open_session`"),
            ("count", count, misbehaves, misbehaviors),
            ("every", every, misbehaves, misbehaviors),
        ] {
            if let Some(at) = found
                && !allowed
            {
                problems.add(at, format!("`{key}` only belongs to {only}"));
            }
        }
        let no_count = self.count.as_ref().filter(|count| count.value == 0);
        let no_time = (self.every.as_ref()).filter(|every| every.value.0.is_zero());
        for (key, at) in [
            ("count", no_count.map(|count| count.referenced)),
            ("every", no_time.map(|every| every.referenced)),
        ] {
            if let Some(at) = at {
                problems.add(at, format!("`{key}` has to be more than zero"));
            }
        }
    }

    fn misbehavior(&self, how: MisbehaviorKind) -> Action {
        Action::Misbehave(Misbehavior {
            how,
            count: self.count.as_ref().map_or(1, |count| count.value),
            every: self
                .every
                .as_ref()
                .map_or(DEFAULT_EVERY, |every| every.value.0),
        })
    }

    fn action(&self) -> Action {
        match self.action.value.0 {
            ActionWord::Register => Action::Register,
            ActionWord::Deregister => Action::Deregister,
            ActionWord::SwitchOff => Action::SwitchOff,
            ActionWord::NetworkDeregister => Action::NetworkDeregister,
            ActionWord::OpenSession => {
                let session_type = self.session_type.as_ref();
                Action::OpenSession(OpenSession {
                    session: self.session(),
                    session_type: session_type
                        .map_or_else(SessionType::default, |found| found.value.0),
                    dnn: self.dnn.as_ref().map(|dnn| dnn.value.clone()),
                })
            }
            ActionWord::CloseSession => Action::CloseSession(self.session()),
            ActionWord::NetworkCloseSession => Action::NetworkCloseSession(self.session()),
            ActionWord::Ping => Action::Ping(self.session()),
            ActionWord::Replay => self.misbehavior(MisbehaviorKind::Replay),
            ActionWord::Flood => self.misbehavior(MisbehaviorKind::Flood),
            ActionWord::Malformed => self.misbehavior(MisbehaviorKind::Malformed),
            ActionWord::WrongKeys => self.misbehavior(MisbehaviorKind::WrongKeys),
        }
    }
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

impl File {
    /// What each gNB says about its connections, where that is not the default, which can also be
    /// spelled out.
    fn chosen_xn(&self) -> BTreeMap<Name, BTreeSet<Name>> {
        let chosen = self.gnbs.iter().filter_map(|(name, gnb)| {
            let others = gnb.xn.as_ref()?.value.iter();
            let others: BTreeSet<_> = others.map(|other| other.value.clone()).collect();
            let mut all = self.gnbs.keys().filter(|other| *other != name);
            let is_default =
                all.all(|other| others.contains(other) || !self.share_moving_phones(name, other));
            (!is_default).then(|| (name.clone(), others))
        });
        chosen.collect()
    }

    /// Reports gNBs that cannot be connected as they say.
    fn check_xn(&self, problems: &mut Problems) {
        for (name, gnb) in &self.gnbs {
            let Some(others) = &gnb.xn else { continue };
            if self.radio.is_none() {
                let message = "`xn` needs the section `radio`, because only moving phones need it";
                problems.add(others.referenced, message.to_owned());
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
                let message = if other.value == *name {
                    "a gNB has no connection to itself".to_owned()
                } else if let Some(peer) = self.gnbs.get(&other.value) {
                    let wanted = peer.xn.as_ref().map(|xn| &xn.value);
                    if wanted.is_some_and(|xn| xn.iter().all(|it| it.value != *name)) {
                        format!(
                            "both gNBs have to want the connection, but {} does not name {name}",
                            other.value
                        )
                    } else if self.radio.is_none() || self.share_moving_phones(name, &other.value) {
                        continue;
                    } else {
                        format!(
                            "no group with `mobility` has both {name} and {}, so they need no connection",
                            other.value
                        )
                    }
                } else {
                    no_gnb(&other.value)
                };
                problems.add(other.referenced, message);
            }
        }
    }

    fn check(&self, problems: &mut Problems) {
        check_format(&self.format, problems);
        check_slices(&self.network.slices, problems);
        check_periodic_update(self.network.periodic_update.as_ref(), problems);
        let gnbs = self.gnbs.values();
        problems.repeats(
            gnbs.map(|gnb| (gnb.id.referenced, gnb.id.value)).collect(),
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
        }
        self.check_xn(problems);
        let phones = self.phones.values();
        problems.repeats(
            phones
                .map(|phone| (phone.supi.referenced, &phone.supi.value))
                .collect(),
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
                problems.add(phone.gnb.referenced, no_gnb(&phone.gnb.value));
            }
            if let Some(requested) = &phone.requested_slices {
                check_requested_slices(requested, problems);
            }
        }
        self.check_nssf(problems);
        self.check_pcf(problems);
        self.check_groups(problems);
        self.check_radio(problems);
        self.check_timeline(problems);
        if let Some(every) = &self.capture.measure_every
            && every.value.0 < MIN_MEASURE_EVERY
        {
            let message = "`measure_every` has to be at least `1ms`".to_owned();
            problems.add(every.referenced, message);
        }
        self.check_faults(problems);
    }

    /// Reports a step that is too early or too late. `latest` is the time of the steps before it.
    fn check_time(&self, step: &StepFile, latest: &mut Duration, problems: &mut Problems) {
        let at = step.at.value.0;
        if at < *latest {
            problems.add(
                step.at.referenced,
                "this step is earlier than a step before it".to_owned(),
            );
        }
        *latest = at.max(*latest);
        if at >= self.stop.at.0 {
            problems.add(
                step.at.referenced,
                "this step never happens, because the run stops first".to_owned(),
            );
        }
    }

    fn check_timeline(&self, problems: &mut Problems) {
        let mut latest = Duration::ZERO;
        // Phones that can still end their latest registration, and phones whose
        // registration the network can still end. These are apart because the
        // two may collide (TS 24.501 §5.5.2.2.6 and §5.5.2.3.5), which is worth
        // simulating.
        let mut by_phone = BTreeSet::new();
        let mut by_network = BTreeSet::new();
        // The same for data sessions (TS 24.501 §6.3.3.5 c).
        let mut sessions = BTreeSet::new();
        let mut sessions_by_network = BTreeSet::new();
        for step in &self.timeline {
            self.check_time(step, &mut latest, problems);
            let phone = &step.phone.value;
            if !self.phones.contains_key(phone) {
                let message = match self.group_of(phone) {
                    Some(group) => format!(
                        "{phone} is in the group {group}, and the timeline is only for phones \
                         in `phones`"
                    ),
                    None => no_phone(phone),
                };
                problems.add(step.phone.referenced, message);
                continue;
            }
            step.check_keys(problems);
            let session = step.session();
            let problem = match step.action.value.0 {
                ActionWord::Register => {
                    by_phone.insert(phone);
                    by_network.insert(phone);
                    sessions.retain(|(other, _)| *other != phone);
                    sessions_by_network.retain(|(other, _)| *other != phone);
                    None
                }
                ActionWord::Deregister | ActionWord::SwitchOff => {
                    sessions.retain(|(other, _)| *other != phone);
                    sessions_by_network.retain(|(other, _)| *other != phone);
                    (!by_phone.remove(phone)).then(|| no_registration(phone))
                }
                ActionWord::NetworkDeregister => {
                    (!by_network.remove(phone)).then(|| no_registration(phone))
                }
                ActionWord::OpenSession => {
                    // Also if it is open, because the network may have refused or closed it.
                    if by_phone.contains(phone) {
                        sessions.insert((phone, session));
                        sessions_by_network.insert((phone, session));
                        None
                    } else {
                        Some(format!(
                            "{phone} is not registered, so it cannot open a session"
                        ))
                    }
                }
                ActionWord::CloseSession => {
                    (!sessions.remove(&(phone, session))).then(|| no_session(phone, session))
                }
                ActionWord::NetworkCloseSession => (!sessions_by_network.remove(&(phone, session)))
                    .then(|| no_session(phone, session)),
                // Without a session, there is no answer, which is worth simulating. And an
                // attacker need not be registered.
                ActionWord::Ping
                | ActionWord::Replay
                | ActionWord::Flood
                | ActionWord::Malformed
                | ActionWord::WrongKeys => None,
            };
            if let Some(problem) = problem {
                problems.add(step.action.referenced, problem);
            }
        }
    }

    fn into_scenario(self) -> Scenario {
        let mut xn = self.chosen_xn();
        let mut slices: Vec<_> = self
            .network
            .slices
            .value
            .into_iter()
            .map(|slice| slice.value)
            .collect();
        slices.sort();
        let mut interfaces: Vec<_> = self
            .capture
            .interfaces
            .into_iter()
            .map(|interface| interface.value.0)
            .collect();
        interfaces.sort();
        let radio = self.radio.as_ref().map(RadioFile::radio);
        let gnbs = self.gnbs.into_iter().map(|(name, gnb)| {
            let gnb = Gnb {
                xn: xn.remove(&name),
                inactivity_timer: gnb.inactivity_timer.as_ref().map(|time| time.value.0),
                site: gnb.site(radio.as_ref()),
                id: gnb.id.value,
                tracking_area: gnb.tracking_area.value,
            };
            (name, gnb)
        });
        let phones = self.phones.into_iter().map(|(name, phone)| {
            let phone = Phone {
                supi: phone.supi.value,
                gnb: phone.gnb.value,
                subscription: phone.subscription,
                authentication: phone.authentication,
                slice: None,
                requested_slices: requested_slices(phone.requested_slices),
                movement: None,
            };
            (name, phone)
        });
        let groups = self.groups.into_iter();
        let groups = groups.map(|(name, group)| (name, group.into_group()));
        let timeline = self.timeline.into_iter().map(|step| Step {
            at: step.at.value.0,
            action: step.action(),
            phone: step.phone.value,
        });
        let stop = self.stop.at.0;
        let faults = self.faults.into_iter();
        let faults = faults.filter_map(|(name, fault)| Some((name, fault.into_fault(stop)?)));
        Scenario {
            format: self.format.value,
            seed: self.seed.value,
            network: Network {
                plmn: self.network.plmn,
                slices,
                nssf: self.network.nssf.map(NssfFile::into_nssf),
                periodic_update: other_than_usual(self.network.periodic_update),
                pcf: self.network.pcf.map(PcfFile::into_pcf),
                security: self.network.security,
            },
            gnbs: gnbs.collect(),
            radio,
            phones: phones.collect(),
            groups: groups.collect(),
            timeline: timeline.collect(),
            faults: faults.collect(),
            capture: Capture {
                interfaces,
                export_keys: self.capture.export_keys,
                decrypted_n1: self.capture.decrypted_n1,
                tables: table_formats(self.capture.tables),
                measure_every: (self.capture.measure_every)
                    .map_or(MEASURE_EVERY, |every| every.value.0),
            },
            stop: Stop { at: self.stop.at.0 },
        }
    }
}
