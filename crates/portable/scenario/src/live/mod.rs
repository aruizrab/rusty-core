//! The configuration of a core in real time: the network, and where it listens.
//!
//! The keys are in a [file of their own](KeyFile). So this one can be shown and recorded.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use rusty_core_types::{
    Gather as _, GnbId, Plmn, Snssai,
    collections::{BTreeMap, BTreeSet},
};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};

use crate::file::{
    self, MIN_MEASURE_EVERY, Problems, TablesFile, Time, Word, check_periodic_update, check_slices,
    check_tables, other_than_usual, present, table_formats, word,
};
use crate::{
    Ciphering, Interface, MEASURE_EVERY, Problem, TableFormat, UserTraffic, spanned::Spanned,
};

mod keys;
mod n6;

pub use keys::{HomeNetworkKeySection, KeyFile, SubscriberSection};
pub use n6::{Access, Block, InvalidBlock, N6};

/// Only this machine reaches it. It is not `127.0.0.1`, so that a simulator on the same machine
/// can have that address, with the same port.
const LOCAL: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 5);
/// The usual port of a program that Prometheus asks through OpenTelemetry. That of Prometheus
/// itself, 9090, is taken at every address of a machine that has one.
const METRICS_PORT: u16 = 9464;

/// A validated configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Configuration {
    /// The identity of the network.
    pub plmn: Plmn,
    /// The slices that it has, sorted.
    pub slices: Vec<Snssai>,
    /// Encryption of NAS signaling.
    pub ciphering: Ciphering,
    /// Protection of the packets of phones on the radio.
    pub user_traffic: UserTraffic,
    /// How often a phone without a connection says that it is still there, if not as often as
    /// usual.
    pub periodic_update: Option<Duration>,
    /// Where gNBs connect to the AMF.
    pub n2: N2,
    /// The address at which the UPF gets the packets of gNBs.
    pub n3_address: Ipv4Addr,
    /// What phones reach.
    pub n6: N6,
    /// The gNBs that may attach, with the addresses that they have on N2 and N3. Without a
    /// list, every gNB may.
    pub gnbs: Option<BTreeMap<GnbId, BTreeSet<IpAddr>>>,
    /// Whether something else protects N2 and N3 on the way to gNBs, as TS 33.501 §9.2 and §9.3
    /// want. The core cannot see that.
    pub protected_links: bool,
    /// Where Prometheus can ask for measurements. Without an address, it cannot.
    pub metrics: Option<SocketAddr>,
    /// What to record, if anything is recorded.
    pub capture: LiveCapture,
}

/// Where gNBs connect to the AMF.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct N2 {
    /// The addresses. SCTP tells gNBs all of them.
    pub addresses: Vec<IpAddr>,
    /// Which SCTP to use.
    pub sctp: SctpChoice,
    /// How much strangers can use up.
    pub limits: Limits,
}

/// How much strangers can make the AMF remember.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[non_exhaustive]
pub struct Limits {
    /// How many gNBs can be connected.
    #[serde(deserialize_with = "at_least_one")]
    pub gnbs: usize,
    /// How many connected phones can be there that never proved who they are.
    #[serde(deserialize_with = "at_least_one")]
    pub new_phones: usize,
    /// The same at each gNB, so that one cannot use up all.
    #[serde(deserialize_with = "at_least_one")]
    pub new_phones_at_gnb: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            gnbs: 256,
            new_phones: 10_000,
            new_phones_at_gnb: 1000,
        }
    }
}

fn at_least_one<'de, D: Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    // More makes no sense with one process, and could not be there on every machine.
    u32::deserialize(deserializer)
        .ok()
        .filter(|&limit| limit > 0)
        .and_then(|limit| usize::try_from(limit).ok())
        .ok_or_else(|| D::Error::custom("a limit has to be a number from 1 to 4294967295"))
}

/// Which SCTP carries N2 (ADR 7).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SctpChoice {
    /// Whichever works.
    #[default]
    Auto,
    /// Our own.
    UserSpace,
    /// That of the kernel.
    Kernel,
}

/// What to record of a core in real time.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LiveCapture {
    /// Interfaces to capture, sorted. Never N1, which only exists inside N2 here, or Xn, which
    /// the core does not see.
    pub interfaces: Vec<Interface>,
    /// The formats of the event table, sorted. At least one.
    pub tables: Vec<TableFormat>,
    /// The length of the intervals for which measurements are computed, also if nothing is
    /// recorded.
    pub measure_every: Duration,
    /// Whether to record the permanent identities of phones, and not others in their place.
    pub real_identities: bool,
    /// Whether to record the packets of phones, and not zeros in their place.
    pub user_packets: bool,
    /// How many octets the files of a recording may have. It ends there.
    pub size_limit: u64,
    /// Whether events may be missing if they come faster than they are recorded. Otherwise the core
    /// waits.
    pub allow_gaps: bool,
}

/// A size in a configuration.
#[derive(Clone, Copy)]
pub(crate) struct Mebibytes(pub(crate) u32);

impl<'de> Deserialize<'de> for Mebibytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let why = "a size in MiB has to be a whole number up to 4294967295";
        let size = u32::deserialize(deserializer);
        size.map(Self).map_err(|_| D::Error::custom(why))
    }
}

/// How large a recording gets if the configuration does not say it.
const SIZE_LIMIT_MIB: u32 = 10 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: Spanned<u32>,
    network: NetworkFile,
    #[serde(default)]
    n2: N2File,
    #[serde(default)]
    n3: N3File,
    #[serde(default)]
    n6: n6::N6File,
    #[serde(default, deserialize_with = "present")]
    gnbs: Option<Spanned<Vec<GnbFile>>>,
    #[serde(default)]
    protected_links: bool,
    #[serde(default, deserialize_with = "present")]
    metrics: Option<MetricsFile>,
    #[serde(default)]
    capture: CaptureFile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkFile {
    plmn: Plmn,
    slices: Spanned<Vec<Spanned<Snssai>>>,
    #[serde(default, deserialize_with = "word")]
    ciphering: Ciphering,
    #[serde(default)]
    user_traffic: UserTraffic,
    #[serde(default, deserialize_with = "present")]
    periodic_update: Option<Spanned<Time>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct N2File {
    #[serde(default, deserialize_with = "present")]
    addresses: Option<Spanned<Vec<Spanned<IpAddr>>>>,
    #[serde(default, deserialize_with = "word")]
    sctp: SctpChoice,
    #[serde(default)]
    limits: Limits,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct N3File {
    #[serde(default, deserialize_with = "present")]
    address: Option<Spanned<Ipv4Addr>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GnbFile {
    id: Spanned<GnbId>,
    addresses: Spanned<Vec<Spanned<IpAddr>>>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct MetricsFile {
    address: Spanned<IpAddr>,
    port: Spanned<u16>,
}

impl Default for MetricsFile {
    fn default() -> Self {
        let nowhere = serde_saphyr::Location::UNKNOWN;
        Self {
            address: Spanned::new(LOCAL.into(), nowhere),
            port: Spanned::new(METRICS_PORT, nowhere),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureFile {
    #[serde(default)]
    interfaces: Vec<Spanned<Word<Interface>>>,
    #[serde(default, deserialize_with = "present")]
    tables: Option<TablesFile>,
    #[serde(default, deserialize_with = "present")]
    measure_every: Option<Spanned<Time>>,
    #[serde(default)]
    real_identities: bool,
    #[serde(default)]
    user_packets: bool,
    #[serde(default, deserialize_with = "present")]
    size_limit_mib: Option<Spanned<Mebibytes>>,
    #[serde(default)]
    allow_gaps: bool,
}

impl Configuration {
    /// Parses and validates a configuration.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or else every contradiction, ordered by line.
    pub fn parse(yaml: &str) -> Result<Self, Vec<Problem>> {
        let file: File = file::read(yaml).map_err(|problem| vec![problem])?;
        let mut problems = Problems::default();
        check_format(&file.format, &mut problems);
        check_slices(&file.network.slices, &mut problems);
        if let Some(addresses) = &file.n2.addresses {
            if addresses.value.is_empty() {
                let message = "N2 needs at least one address".to_owned();
                problems.add(addresses.referenced, message);
            }
            for address in &addresses.value {
                check_address(address.referenced, address.value, &mut problems);
            }
            let each = addresses.value.iter();
            problems.repeats(
                each.map(|address| (address.referenced, address.value.to_canonical()))
                    .collect(),
                |address, place| format!("the address {address} is already {place}"),
            );
        }
        if let Some(address) = &file.n3.address {
            check_address(address.referenced, address.value.into(), &mut problems);
        }
        file.n6.check(&mut problems);
        if let Some(gnbs) = &file.gnbs {
            let core = file.n3.address.as_ref();
            check_gnbs(gnbs, core.map_or(LOCAL, |it| it.value), &mut problems);
        }
        if let Some(metrics) = &file.metrics {
            check_metrics(metrics, &mut problems);
        }
        let interfaces = file.capture.interfaces.iter();
        problems.repeats(
            interfaces
                .clone()
                .map(|interface| (interface.referenced, interface.value.0))
                .collect(),
            |_, place| format!("this interface is already {place}"),
        );
        for interface in interfaces {
            if interface.value.0 == Interface::N1 {
                let message = "phones outside send N1 inside N2, so capture `n2`".to_owned();
                problems.add(interface.referenced, message);
            }
            if interface.value.0 == Interface::Xn {
                let message = "gNBs outside do not send Xn to the core".to_owned();
                problems.add(interface.referenced, message);
            }
        }
        check_tables(file.capture.tables.as_ref(), &mut problems);
        if let Some(every) = &file.capture.measure_every
            && every.value.0 < MIN_MEASURE_EVERY
        {
            let message = "`measure_every` has to be at least `1ms`".to_owned();
            problems.add(every.referenced, message);
        }
        if let Some(limit) = &file.capture.size_limit_mib
            && limit.value.0 == 0
        {
            let message = "`size_limit_mib` has to be at least 1".to_owned();
            problems.add(limit.referenced, message);
        }
        check_periodic_update(file.network.periodic_update.as_ref(), &mut problems);
        problems.into_result()?;
        Ok(file.into_configuration())
    }
}

/// The version of the format of these files, which is not the one of scenarios.
const FORMAT: u32 = 1;

/// Reports a version of the file format that this program does not know.
pub(crate) fn check_format(format: &Spanned<u32>, problems: &mut Problems) {
    let found = format.value;
    if found != FORMAT {
        let message =
            format!("format {found} is not supported, this version reads format {FORMAT}");
        problems.add(format.referenced, message);
    }
}

/// Both protocols tell gNBs the address, so it has to be a real one.
fn check_address(at: serde_saphyr::Location, address: IpAddr, problems: &mut Problems) {
    // IPv6 can also write addresses of IPv4.
    let address = address.to_canonical();
    if address.is_unspecified() {
        let message = "gNBs are told this address, so \"any\" is not possible here. Name those of \
                       this machine";
        problems.add(at, message.to_owned());
    } else if !is_one_machine(address) {
        problems.add(at, format!("{address} is not the address of one machine"));
    }
}

/// Reports a list with which a gNB could not work. The core is at `core` on N3.
fn check_gnbs(gnbs: &Spanned<Vec<GnbFile>>, core: Ipv4Addr, problems: &mut Problems) {
    if gnbs.value.is_empty() {
        let message = "no gNB could attach. Leave `gnbs` out to accept all".to_owned();
        problems.add(gnbs.referenced, message);
    }
    let ids = gnbs.value.iter();
    problems.repeats(
        ids.map(|gnb| (gnb.id.referenced, gnb.id.value)).collect(),
        |id, place| format!("gNB {id} is already {place}"),
    );
    for gnb in &gnbs.value {
        for address in &gnb.addresses.value {
            let found = address.value.to_canonical();
            if !is_one_machine(found) {
                let message = format!("{found} is not the address of one machine");
                problems.add(address.referenced, message);
            } else if found == core {
                let message = format!("{found} is the address of the core itself");
                problems.add(address.referenced, message);
            }
        }
        // N3 is only on IPv4.
        let mut addresses = gnb.addresses.value.iter();
        if !addresses.any(|address| address.value.to_canonical().is_ipv4()) {
            let message = "a gNB needs an IPv4 address, for N3".to_owned();
            problems.add(gnb.addresses.referenced, message);
        }
    }
}

/// Unlike gNBs, nobody is told this address, so "any" is possible.
fn check_metrics(metrics: &MetricsFile, problems: &mut Problems) {
    let address = metrics.address.value.to_canonical();
    if !address.is_unspecified() && !is_one_machine(address) {
        let message = format!("{address} is not the address of one machine");
        problems.add(metrics.address.referenced, message);
    }
    if metrics.port.value == 0 {
        let message = "Prometheus needs to know the port, so 0 is not possible".to_owned();
        problems.add(metrics.port.referenced, message);
    }
}

fn is_one_machine(address: IpAddr) -> bool {
    !address.is_unspecified()
        && !address.is_multicast()
        && address != IpAddr::V4(Ipv4Addr::BROADCAST)
}

impl File {
    fn into_configuration(self) -> Configuration {
        let slices = self.network.slices.value.into_iter();
        let mut slices: Vec<_> = slices.map(|slice| slice.value).collect();
        slices.sort();
        let interfaces = self.capture.interfaces.into_iter();
        let mut interfaces: Vec<_> = interfaces.map(|interface| interface.value.0).collect();
        interfaces.sort();
        let addresses = self.n2.addresses.map(|addresses| {
            let addresses = addresses.value.into_iter();
            addresses
                .map(|address| address.value.to_canonical())
                .collect()
        });
        let gnbs = self.gnbs.map(|gnbs| {
            let gnbs = gnbs.value.into_iter().map(|gnb| {
                let addresses = gnb.addresses.value.into_iter();
                let addresses = addresses.map(|address| address.value.to_canonical());
                (gnb.id.value, addresses.gather())
            });
            gnbs.gather()
        });
        let every = self.capture.measure_every;
        let limit = self.capture.size_limit_mib;
        Configuration {
            plmn: self.network.plmn,
            slices,
            ciphering: self.network.ciphering,
            user_traffic: self.network.user_traffic,
            periodic_update: other_than_usual(self.network.periodic_update),
            n2: N2 {
                addresses: addresses.unwrap_or_else(|| vec![LOCAL.into()]),
                sctp: self.n2.sctp,
                limits: self.n2.limits,
            },
            n3_address: self.n3.address.map_or(LOCAL, |address| address.value),
            n6: self.n6.into(),
            gnbs,
            protected_links: self.protected_links,
            metrics: self.metrics.map(|metrics| {
                let address = metrics.address.value.to_canonical();
                SocketAddr::new(address, metrics.port.value)
            }),
            capture: LiveCapture {
                interfaces,
                tables: table_formats(self.capture.tables),
                measure_every: every.map_or(MEASURE_EVERY, |every| every.value.0),
                real_identities: self.capture.real_identities,
                user_packets: self.capture.user_packets,
                size_limit: u64::from(limit.map_or(SIZE_LIMIT_MIB, |limit| limit.value.0)) << 20,
                allow_gaps: self.capture.allow_gaps,
            },
        }
    }
}
