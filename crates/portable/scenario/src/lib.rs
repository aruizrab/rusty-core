//! The files that users write: scenarios, and the configuration of a core in real time.
//!
//! [`Scenario::parse`] turns a YAML file into a [`Scenario`] in which every
//! reference is known to resolve. `docs/scenarios.md` describes the format.
//! [`Configuration`] and [`KeyFile`] are for a core that radios from outside connect to, and
//! [`ServerConfiguration`] is for the server of the control API.

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::str::FromStr;
use std::time::Duration;

use rusty_core_codec::session::{BitRate, FiveQi};
use rusty_core_types::{Dnn, GnbId, PduSessionId, Plmn, Snssai, Supi, Tac};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest, Sha256};

mod faults;
mod file;
mod groups;
mod live;
mod radio;
mod server;
mod traffic;

pub use faults::{Fault, FaultInterface, FaultKind, MessageEffect, MessageFault};
pub use groups::{Arrival, ArrivalPattern, Group};
pub use live::{
    Access, Block, Configuration, HomeNetworkKeySection, InvalidBlock, KeyFile, Limits,
    LiveCapture, N2, N6, SctpChoice, SubscriberSection,
};
pub use radio::{Movement, Radio, Site};
pub use server::{ServerConfiguration, TlsFiles};
pub use traffic::{Device, GroupTraffic, Timing, Traffic};

/// A validated experiment. Together with the version of the program, it
/// determines every byte of a simulated run.
///
/// The hash covers the serialized form, so adding, renaming or reordering a
/// field changes the hash of every scenario. Give a new optional field
/// `skip_serializing_if` for its default, so that older files keep their hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Scenario {
    /// Version of the file format.
    pub format: u32,
    /// Start of every random stream. Not part of the hash.
    #[serde(skip)]
    pub seed: u64,
    /// The core network.
    pub network: Network,
    /// What the radio is like. If absent, every phone hears its gNB.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio: Option<Radio>,
    /// Simulated base stations by name.
    pub gnbs: BTreeMap<Name, Gnb>,
    /// Simulated phones that the file lists one by one, by name.
    /// [`Scenario::every_phone`] also has those of the groups.
    pub phones: BTreeMap<Name, Phone>,
    /// Groups of simulated phones by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<Name, Group>,
    /// What happens to the listed phones, in order. Steps at the same time keep this
    /// order. [`Scenario::every_step`] also has those of the groups.
    pub timeline: Vec<Step>,
    /// What goes wrong on purpose, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub faults: BTreeMap<Name, Fault>,
    /// What to record.
    pub capture: Capture,
    /// When the run ends.
    pub stop: Stop,
}

/// The core network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Network {
    /// The network's identity, which every gNB broadcasts.
    pub plmn: Plmn,
    /// Slices that every gNB supports and every phone may use, sorted.
    pub slices: Vec<Snssai>,
    /// The function that decides which slices a phone gets. If absent, the AMF does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nssf: Option<Nssf>,
    /// How often a phone without a connection says that it is still there, if not as often as
    /// usual.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub periodic_update: Option<Duration>,
    /// The function that decides what data sessions may do. If absent, they stay as they were
    /// opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pcf: Option<Pcf>,
    /// How signaling is protected.
    pub security: Security,
}

/// The network slice selection function (NSSF).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Nssf {
    /// When slices are not there, sorted. No two take the same slice away in the same place at
    /// the same time.
    pub outages: Vec<Outage>,
}

/// A time during which a slice is not there.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[non_exhaustive]
pub struct Outage {
    /// When it goes away, as time since the start of the run.
    #[serde(serialize_with = "as_nanos")]
    pub from: Duration,
    /// When it comes back. Never if absent.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub until: Option<Duration>,
    /// The slice, one of [`Network::slices`].
    pub slice: Snssai,
    /// The tracking areas where it goes away. Everywhere if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracking_areas: Option<BTreeSet<Tac>>,
}

/// The policy control function (PCF).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Pcf {
    /// When it decides something else for a slice, sorted. No two are about the same slice at the
    /// same time.
    pub changes: Vec<PolicyChange>,
    /// When all data sessions of a phone may use another rate together, sorted. No two are at the
    /// same time.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub phone_limits: Vec<PhoneLimit>,
}

/// A time during which all data sessions of a phone together may use another rate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[non_exhaustive]
pub struct PhoneLimit {
    /// When it starts, as time since the start of the run.
    #[serde(serialize_with = "as_nanos")]
    pub from: Duration,
    /// When it ends. Never if absent.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub until: Option<Duration>,
    /// The most that they may send, if that is different.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uplink: Option<BitRate>,
    /// The most that they may receive, if that is different.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downlink: Option<BitRate>,
}

/// A time during which the data sessions of a slice may do something else.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[non_exhaustive]
pub struct PolicyChange {
    /// When it starts, as time since the start of the run.
    #[serde(serialize_with = "as_nanos")]
    pub from: Duration,
    /// When it ends. Never if absent.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub until: Option<Duration>,
    /// The slice, one of [`Network::slices`].
    pub slice: Snssai,
    /// The most that a data session may send, if that is different.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uplink: Option<BitRate>,
    /// The most that it may receive, if that is different.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downlink: Option<BitRate>,
    /// How its traffic is treated, if that is different.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_qi: Option<FiveQi>,
}

/// A simulated base station with one cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Gnb {
    /// gNB ID, unique in the network.
    pub id: GnbId,
    /// Tracking area of its cell.
    pub tracking_area: Tac,
    /// After how long without a message or packet it lets a phone go, which stays registered.
    /// If absent, never.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inactivity_timer: Option<Duration>,
    /// The gNBs to which it is connected over Xn, if both want that. If absent, all that phones
    /// can go to from here. Only possible if [`Scenario::radio`] is present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xn: Option<BTreeSet<Name>>,
    /// Where its antenna is. Every gNB has a place if [`Scenario::radio`] is present, and none
    /// otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<Site>,
}

/// A simulated phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Phone {
    /// Permanent identity, which belongs to the network of the scenario.
    pub supi: Supi,
    /// The gNB it connects to: a key of [`Scenario::gnbs`].
    pub gnb: Name,
    /// What the core knows about it.
    pub subscription: Subscription,
    /// How it and the core authenticate each other.
    #[serde(skip_serializing_if = "Authentication::is_default")]
    pub authentication: Authentication,
    /// The only slice in its subscription. If absent, it may use every slice of the
    /// network.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slice: Option<Snssai>,
    /// The slices that it asks for, up to 8. If absent, it asks for none, and the core
    /// gives it the default one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub requested_slices: Vec<Snssai>,
    /// How it moves, if its group says so. This is not a part of the hash, because no listed
    /// phone has it.
    #[serde(skip)]
    pub movement: Option<Box<Movement>>,
}

/// One entry of the timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Step {
    /// Virtual time since the start of the run.
    #[serde(serialize_with = "as_nanos")]
    pub at: Duration,
    /// The phone it concerns: a key of [`Scenario::every_phone`].
    pub phone: Name,
    /// What happens.
    #[serde(rename = "do")]
    pub action: Action,
}

/// When the run ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Stop {
    /// Virtual time since the start of the run.
    #[serde(serialize_with = "as_nanos")]
    pub at: Duration,
}

/// What to record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Capture {
    /// Interfaces to capture, sorted.
    pub interfaces: Vec<Interface>,
    /// Whether the dataset contains the generated test keys.
    pub export_keys: bool,
    /// Whether the dataset contains a copy of N1 without encryption.
    #[serde(skip_serializing_if = "is_off")]
    pub decrypted_n1: bool,
    /// The formats of the event table, sorted. At least one.
    #[serde(skip_serializing_if = "is_only_parquet")]
    pub tables: Vec<TableFormat>,
    /// The length of the intervals for which measurements are computed.
    #[serde(
        serialize_with = "as_nanos",
        skip_serializing_if = "is_measured_by_default"
    )]
    pub measure_every: Duration,
}

/// How often measurements are computed if the scenario does not say it.
const MEASURE_EVERY: Duration = Duration::from_secs(1);

/// Leaves out what an older version of a scenario does not have, so that its hash stays.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "Serde passes a reference"
)]
fn is_off(switch: &bool) -> bool {
    !switch
}

/// Like [`is_off`].
fn is_measured_by_default(every: &Duration) -> bool {
    *every == MEASURE_EVERY
}

/// How signaling is protected. Integrity protection is always 128-NIA2.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Security {
    /// Encryption of NAS signaling.
    #[serde(default, deserialize_with = "file::word")]
    pub ciphering: Ciphering,
    /// Concealment of the permanent identity when a phone sends it.
    #[serde(default, deserialize_with = "file::word")]
    pub concealment: Concealment,
}

/// Encryption of NAS signaling (TS 33.501 §5.5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Ciphering {
    /// 128-NEA2, which is AES in counter mode.
    #[default]
    Nea2,
    /// No encryption, so that captures are readable without keys.
    Nea0,
}

/// Protection scheme for the permanent identity (TS 33.501 Annex C).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Concealment {
    /// ECIES profile A.
    #[default]
    ProfileA,
    /// ECIES profile B.
    ProfileB,
    /// The null scheme: the identity is sent in the clear.
    None,
}

/// What the core knows about a phone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Subscription {
    /// Phone and core share the same key, derived from the seed.
    #[default]
    Valid,
    /// The core has a different key for this phone.
    WrongKey,
    /// The core does not know this phone.
    Unknown,
}

/// How a phone and the core authenticate each other (TS 33.501 §6.1.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Authentication {
    /// 5G-AKA, in which the serving network also checks the answer of the phone.
    #[default]
    #[serde(rename = "5g_aka")]
    FiveGAka,
    /// EAP-AKA', in which only the home network checks it.
    #[serde(rename = "eap_aka_prime")]
    EapAkaPrime,
}

impl Authentication {
    /// The default is not a part of the hash of a scenario, so that hashes from before there was
    /// a choice stay the same.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes a reference to the field"
    )]
    const fn is_default(&self) -> bool {
        matches!(self, Self::FiveGAka)
    }
}

/// Something that happens to a phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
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
    OpenSession(OpenSession),
    /// The phone asks to release this data session (TS 24.501 §6.4.3).
    CloseSession(PduSessionId),
    /// The network releases this data session (TS 24.501 §6.3.3).
    NetworkCloseSession(PduSessionId),
    /// The phone sends one ping in this data session.
    Ping(PduSessionId),
    /// The phone exchanges traffic with a host in the data network from now on. Only phones
    /// in groups do this.
    StartTraffic(Traffic),
    /// The phone does what no honest one does. Until it registers again, nobody can say in
    /// which state it is.
    Misbehave(Misbehavior),
}

/// What a phone does that no honest one does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Misbehavior {
    /// What it does.
    pub how: MisbehaviorKind,
    /// How many messages it sends.
    pub count: u32,
    /// The time between two messages.
    #[serde(serialize_with = "as_nanos")]
    pub every: Duration,
}

/// The ways in which a phone can misbehave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MisbehaviorKind {
    /// It sends again what it sent before.
    Replay,
    /// It asks to be registered again and again, and never answers.
    Flood,
    /// It sends damaged and random messages.
    Malformed,
    /// It sends messages protected with keys that the core does not have.
    WrongKeys,
}

/// The data session that a phone asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct OpenSession {
    /// The number that the phone gives it.
    pub session: PduSessionId,
    /// What it should carry.
    pub session_type: SessionType,
    /// The data network. The core chooses if it is absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dnn: Option<Dnn>,
}

/// What a data session carries (TS 23.501 §5.6.10).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionType {
    /// IPv4 packets.
    #[default]
    Ipv4,
    /// IPv6 packets.
    Ipv6,
    /// Packets of both.
    Ipv4v6,
    /// Ethernet frames.
    Ethernet,
    /// Data that the network does not look into.
    Unstructured,
}

/// An interface whose messages can be captured.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Interface {
    /// Between phone and AMF.
    N1,
    /// Between gNB and AMF.
    N2,
    /// Between gNB and UPF.
    N3,
    /// Between SMF and UPF.
    N4,
    /// Between two gNBs.
    Xn,
}

/// How much there is in a scenario. See [`Scenario::size`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    /// All phones, with those of the groups.
    pub phones: u64,
    /// The gNBs.
    pub gnbs: usize,
    /// The faults.
    pub faults: usize,
    /// All entries in the lists of gNBs that groups and gNBs have.
    pub listed_gnbs: usize,
    /// The most points that a phone passes on its way.
    pub points: usize,
    /// Roughly how often a phone turns until the scenario ends, at most.
    pub turns: u64,
}

/// A format of the event table. Each has the same rows.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum TableFormat {
    /// Lines of JSON.
    Jsonl,
    /// Apache Parquet.
    Parquet,
}

impl TableFormat {
    /// What a run writes without being asked.
    pub(crate) const DEFAULT: [Self; 1] = [Self::Parquet];
}

fn is_only_parquet(tables: &[TableFormat]) -> bool {
    tables == TableFormat::DEFAULT
}

/// Name of a gNB or phone: 1 to 63 lowercase letters, digits and hyphens.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
pub struct Name(#[schemars(regex(pattern = r"^[a-z0-9-]{1,63}$"))] String);

impl Name {
    /// The most characters that a name has.
    const MAX_LENGTH: usize = 63;

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Name {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        if (1..=Self::MAX_LENGTH).contains(&text.len()) && text.bytes().all(allowed) {
            Ok(Self(text))
        } else {
            Err(format!(
                "invalid name {text:?}, expected 1 to 63 lowercase letters, digits and hyphens"
            ))
        }
    }
}

impl FromStr for Name {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        text.to_owned().try_into()
    }
}

/// Lets maps with this key be searched by `&str`.
impl Borrow<str> for Name {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One reason why a file is not a valid scenario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Line in the file, starting at 1.
    pub line: u64,
    /// Column in characters, starting at 1.
    pub column: u64,
    /// What is wrong.
    pub message: String,
}

/// Formats as `line:column: message`.
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for Problem {}

impl Scenario {
    /// Parses and validates a scenario file.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or else every contradiction
    /// between parts of the file, ordered by line.
    pub fn parse(yaml: &str) -> Result<Self, Vec<Problem>> {
        file::parse(yaml)
    }

    /// How much there is of what costs time and memory, before anybody looks whether it makes
    /// sense. That can take long for a scenario that is beyond all bounds.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error.
    pub fn size(yaml: &str) -> Result<Size, Problem> {
        file::size(yaml)
    }

    /// Like [`Scenario::parse`], but with this seed instead of the one in the file. Also returns
    /// the file with this seed in it, which describes the same scenario.
    ///
    /// # Errors
    ///
    /// Those of [`Scenario::parse`], or that the seed of the file is written in a way that
    /// nothing else can be put in its place.
    pub fn parse_with_seed(yaml: &str, seed: u64) -> Result<(String, Self), Vec<Problem>> {
        file::parse_with_seed(yaml, seed)
    }

    /// SHA-256 of what the scenario means, in hexadecimal.
    ///
    /// Formatting, comments, the order of names and spelling out a default do
    /// not change it. The seed is not included, because a run is identified by
    /// scenario, seed and version separately.
    ///
    /// # Panics
    ///
    /// Never: a scenario always serializes.
    #[must_use]
    pub fn hash(&self) -> String {
        let json = serde_json::to_vec(self).expect("a scenario always serializes");
        let mut text = String::new();
        for byte in Sha256::digest(json) {
            write!(text, "{byte:02x}").expect("writing to a string never fails");
        }
        text
    }
}

/// The JSON Schema of the file format, for editors and other tools.
///
/// It cannot express every rule: only [`Scenario::parse`] finds contradictions.
#[must_use]
pub fn json_schema() -> String {
    format!("{:#}\n", schemars::schema_for!(file::File).as_value())
}

/// For a time that is left out if there is none.
#[expect(clippy::ref_option, reason = "serde calls it so")]
fn as_nanos_if_there<S: Serializer>(
    value: &Option<Duration>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.map(|time| time.as_nanos()).serialize(serializer)
}

fn as_nanos<S: Serializer>(value: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_u128(value.as_nanos())
}
