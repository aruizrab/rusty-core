//! The files that users write: scenarios, and the configuration of a core in real time.
//!
//! [`Scenario::parse`] turns a YAML file into a [`Scenario`] in which every
//! reference is known to resolve. `docs/scenarios.md` describes the format.
//! An [`OpenScenario`] can grow while it runs.
//! [`Configuration`] and [`KeyFile`] are for a core that radios from outside connect to, and
//! [`ServerConfiguration`] is for the server of the control API.

use std::borrow::Borrow;
use std::fmt::{self, Write as _};
use std::num::NonZeroU32;
use std::str::FromStr;
use std::time::Duration;

use rusty_core_radio::Mobility;
use rusty_core_types::{
    Dnn, GnbId, PduSessionId, Plmn, Snssai, Supi, Tac,
    collections::{BTreeMap, BTreeSet},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest, Sha256};

pub mod chance;
mod contracts;
mod events;
mod faults;
mod file;
mod groups;
mod habits;
mod limits;
mod live;
mod presets;
mod profile;
mod protection;
mod radio;
mod server;
mod spanned;
mod start;
mod timeline;
mod traffic;
mod user_plane;
mod value;
mod yaml;

pub use contracts::{
    Contract, ContractMix, Contracts, FirstRenewal, Flow, IncludedData, Rates, Then,
};
pub use events::{
    EXCHANGES, EventInterface, EventLimit, EventPattern, Exchange, Kind, LimitRows, REPORTS,
    Reports, SeenKind, limit_rows,
};
pub use faults::{FaultInterface, MessageEffect, MessageFault};
pub use file::{Added, Growth, OpenScenario, duration};
pub use groups::{Group, Member, traffic_end};
pub use habits::{DayPart, GroupBehavior, GroupHabits};
pub use limits::{
    ASK_GNBS, BACK_OFF, CellChange, CellLimits, FunctionChange, FunctionLimits, LimitChange,
    Limited, LinkChange, LinkLimits, MIN_QUEUE, NetworkLimits, NewLimit, Quantity, Scale,
    TELL_OTHERS, UserPlaneChange, UserPlaneLimits,
};
pub use live::{
    Access, Block, Configuration, HomeNetworkKeySection, InvalidBlock, KeyFile, Limits,
    LiveCapture, N2, N6, SctpChoice, SubscriberSection,
};
pub use presets::Preset;
pub use profile::{Mix, Portion, Profile};
pub use protection::{Protection, RadioProtection, UserTraffic};
pub use radio::{Movement, Neighbors, Radio, Site};
pub use server::{RecordingsConfiguration, RunLimitsConfiguration, ServerConfiguration, TlsFiles};
pub use start::{Anchor, Span, Start, When};
pub use timeline::{
    Decibels, FlowChange, NamedStep, Part, PhoneRate, PolicyChange, RateChange, Repeat, Spread,
    Stage, Step, What, Who, Withdrawal,
};
pub use traffic::{BurstSize, FirstBurst, GroupStream, GroupTraffic, Source, traffic_key};
pub use user_plane::{Upf, UpfChoice, UpfLimits};
pub use value::Value;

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
    /// What cells and links can carry.
    #[serde(skip_serializing_if = "NetworkLimits::is_default")]
    pub limits: NetworkLimits,
    /// Simulated base stations by name.
    pub gnbs: BTreeMap<Name, Gnb>,
    /// Groups of simulated base stations by name. [`Scenario::gnbs`] has all of theirs too.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub gnb_groups: BTreeMap<Name, GnbGroup>,
    /// Simulated phones that the file lists one by one, by name.
    /// [`Scenario::every_phone`] also has those of the groups.
    pub phones: BTreeMap<Name, Phone>,
    /// What the network lets phones do, by the name of the contract.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub contracts: BTreeMap<Name, Contract>,
    /// Groups of simulated phones by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<Name, Group>,
    /// Everything that happens, by the name of the step.
    pub timeline: BTreeMap<Name, Step>,
    /// What to record.
    pub capture: Capture,
    /// The time of day at the start of the run, if the file says it. The habits of phones need it if they
    /// change during the day.
    #[serde(
        serialize_with = "as_nanos_if_there",
        skip_serializing_if = "Option::is_none"
    )]
    pub starts_at: Option<Duration>,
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
    /// After how long without a packet a data session gives its radio back, although the phone is
    /// connected. If absent, never.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_inactivity_timer: Option<Duration>,
    /// Whether gNBs tell the core each time that a phone starts or stops resting.
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    pub report_rests: bool,
    /// The function that decides what data sessions may do. If absent, they stay as they were
    /// opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pcf: Option<Pcf>,
    /// The register that keeps devices that are not allowed out of the network. Without it,
    /// no phone is asked which device it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eir: Option<Eir>,
    /// The function that keeps phones and data sessions out of slices that are full. Without it, slices
    /// take any number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nsacf: Option<Nsacf>,
    /// The functions that forward packets, by name. If empty, there is one called `upf`, which
    /// reaches every gNB and server.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub upfs: BTreeMap<Name, Upf>,
    /// What decides which of them a data session gets.
    #[serde(skip_serializing_if = "UpfChoice::is_default")]
    pub upf_choice: UpfChoice,
    /// The names of the servers in the data network, besides `internet`, which is always there.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub servers: BTreeSet<Name>,
    /// How signaling and the packets of phones are protected.
    pub security: Security,
}

/// The equipment identity register (5G-EIR).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Eir {
    /// The phones and groups whose devices are not allowed, such as stolen ones.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub prohibited: BTreeSet<Name>,
}

/// The network slice admission control function (NSACF).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Nsacf {
    /// The slices that can be full, each once, in order.
    pub slices: Vec<(Snssai, SliceLimits)>,
}

/// How many may use a slice at the same time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct SliceLimits {
    /// Phones that are registered in it. Any number if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phones: Option<NonZeroU32>,
    /// Data sessions. Any number if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sessions: Option<NonZeroU32>,
}

/// The network slice selection function (NSSF). Steps make slices go away.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Nssf {}

/// The policy control function (PCF). Steps make it decide something else.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Pcf {}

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
    /// After how long without a message or packet it lets a phone rest. If absent, never.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rest_after: Option<Duration>,
    /// The gNBs to which it is connected over Xn, if both want that. If absent, all that phones
    /// can go to from here. Only possible if [`Scenario::radio`] is present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xn: Option<BTreeSet<Name>>,
    /// Where its antenna is. Every gNB has a place if [`Scenario::radio`] is present, and none
    /// otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<Site>,
    /// What its cell carries, its links to the core, and what it sends to other gNBs. If absent, what
    /// [`Scenario::limits`] says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limited>,
    /// What it cannot do for the packets of phones.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub cannot_protect: BTreeSet<RadioProtection>,
    /// Whether it is off until a step switches it on.
    #[serde(skip_serializing_if = "is_off")]
    pub off_at_start: bool,
}

/// Simulated base stations whose names and IDs follow each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct GnbGroup {
    /// The ID of the first one. Each other one is one higher than the one before.
    pub first_id: GnbId,
    /// How many these are.
    pub count: u32,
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
    /// Its contract, one of [`Scenario::contracts`]. If absent, the usual rates count for it. This is not a
    /// part of the hash, because no phone in [`Scenario::phones`] has one.
    #[serde(skip)]
    pub contract: Option<Name>,
    /// How it moves, if it is somewhere. This is not a part of the hash, because no phone in
    /// [`Scenario::phones`] has it.
    #[serde(skip)]
    pub movement: Option<Box<Movement>>,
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

/// How signaling and the packets of phones are protected. The integrity protection of signaling is
/// always 128-NIA2.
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
    /// Protection of the packets of phones on the radio.
    #[serde(default, skip_serializing_if = "UserTraffic::is_default")]
    pub user_traffic: UserTraffic,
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
    /// The phone is gone from one moment to the next, and tells nobody.
    Vanish {
        /// Whether it still has its keys when it comes back.
        keeps_keys: bool,
    },
    /// The network deregisters the phone (TS 24.501 §5.5.2.3).
    NetworkDeregister,
    /// The phone asks for a data session (TS 24.501 §6.4.1).
    OpenSession(OpenSession),
    /// The phone asks to release this data session (TS 24.501 §6.4.3).
    CloseSession(PduSessionId),
    /// The network releases this data session (TS 24.501 §6.3.3).
    NetworkCloseSession(PduSessionId),
    /// The phone sends one ping.
    Ping(Ping),
    /// The phone moves like this from now on.
    Move(Mobility),
    /// The phone has this traffic in place of what it had, or none.
    ChangeTraffic(Option<GroupTraffic>),
    /// The phone has this behavior in place of what it had, which is one of its own.
    Behave(Name),
    /// The phone goes on with its own traffic, whatever steps had changed.
    ResumeHabits,
    /// The phone may use this many more octets before its included data counts as used up.
    AddData(u64),
    /// This many octets of its data are gone, or all that is left.
    UseUpData(Option<u64>),
    /// A new period of its data begins.
    RenewData,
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
    /// How many messages it sends. If absent, until the end of the run, or of the turn if it is a habit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<u32>,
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
    /// It says that it comes from another gNB, to take over the connection of a phone that does.
    TakeOver,
}

/// A ping of a phone.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Ping {
    /// The data session that it uses.
    pub session: PduSessionId,
    /// The server that has to answer: one of [`Network::servers`]. The one called `internet` if
    /// absent.
    pub server: Option<Name>,
}

/// Only the number of the session if there is no server, so that files without one keep their hash.
impl Serialize for Ping {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self { session, server } = self;
        match server {
            None => session.serialize(serializer),
            Some(server) => (session, server).serialize(serializer),
        }
    }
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
    /// Between a gNB and a UPF.
    N3,
    /// Between the SMF and a UPF.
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
    /// The steps that strike messages, or that restart, switch off or disconnect a node.
    pub faults: usize,
    /// What phones are told to do, one by one, and each round of steps for others that repeat.
    pub phone_steps: u64,
    /// All entries in the lists of gNBs that groups and gNBs have, and in the lists of UPFs. A list
    /// that a UPF leaves out counts with all that it stands for.
    pub listed_gnbs: usize,
    /// The most points that a phone passes on its way.
    pub points: usize,
    /// Roughly how often a phone turns until the scenario ends, at most.
    pub turns: u64,
    /// How many other gNBs all gNBs have to know together, at most, because phones can go there.
    pub neighbors: u64,
    /// The streams of traffic that all phones have together.
    pub streams: u64,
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

impl OpenSession {
    /// A data session with the usual properties.
    #[must_use]
    pub fn new(session: PduSessionId) -> Self {
        Self {
            session,
            session_type: SessionType::default(),
            dnn: None,
        }
    }
}

impl TableFormat {
    /// What a run writes without being asked.
    pub(crate) const DEFAULT: [Self; 1] = [Self::Parquet];
}

fn is_only_parquet(tables: &[TableFormat]) -> bool {
    tables == TableFormat::DEFAULT
}

/// Name of a gNB, a UPF, a server, a phone, a group or a step: 1 to 63 lowercase letters, digits and hyphens.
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

/// The name of a profile. That of a preset has its version, such as `simple_phone/1`. Any other is
/// like a [`Name`].
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
pub struct ProfileName(
    #[schemars(regex(pattern = r"^([a-z0-9-]{1,63}|[a-z0-9_]{1,63}/[1-9][0-9]{0,3})$"))] String,
);

impl ProfileName {
    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The name of a preset without its version, and the version. `None` if this is no preset.
    fn preset(&self) -> Option<(&str, &str)> {
        self.0.split_once('/')
    }
}

impl TryFrom<String> for ProfileName {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        let fits = |part: &str, other: u8| {
            let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == other;
            (1..=Name::MAX_LENGTH).contains(&part.len()) && part.bytes().all(allowed)
        };
        let is_valid = match text.split_once('/') {
            None => fits(&text, b'-'),
            Some((name, version)) => {
                let is_number = version.bytes().all(|b| b.is_ascii_digit());
                let is_plain = (1..=4).contains(&version.len()) && !version.starts_with('0');
                fits(name, b'_') && is_number && is_plain
            }
        };
        if is_valid {
            Ok(Self(text))
        } else {
            Err(format!(
                "invalid name {text:?}, expected 1 to 63 lowercase letters, digits and hyphens, \
                 or a preset with its version, such as {}",
                presets::EXAMPLE
            ))
        }
    }
}

impl fmt::Display for ProfileName {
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

    /// Like [`Scenario::parse`], but also returns what is not wrong in the file, but probably not
    /// what somebody wants, ordered by line.
    ///
    /// # Errors
    ///
    /// The same.
    pub fn parse_with_hints(yaml: &str) -> Result<(Self, Vec<Problem>), Vec<Problem>> {
        file::parse_with_hints(yaml)
    }

    /// How much there is of what costs time and memory, before anybody looks whether it makes
    /// sense. That can take long for a scenario that is beyond all bounds.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or what is different in an older format.
    pub fn size(yaml: &str) -> Result<Size, Vec<Problem>> {
        Growth::start(yaml).map(|growth| growth.size())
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
