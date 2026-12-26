//! The configuration of a core in real time: the network, and where it listens.
//!
//! The keys are in a [file of their own](KeyFile). So this one can be shown and recorded.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use rusty_core_types::{Plmn, Snssai};
use serde::Deserialize;
use serde_saphyr::Spanned;

use crate::file::{
    self, FORMAT, MIN_MEASURE_EVERY, Problems, Time, Word, check_slices, present, word,
};
use crate::{Ciphering, Interface, MEASURE_EVERY, Problem};

mod keys;

pub use keys::{HomeNetworkKeySection, KeyFile, SubscriberSection};

/// Only this machine reaches it. It is not `127.0.0.1`, so that a simulator on the same machine
/// can have that address, with the same port.
const LOCAL: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 5);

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
    /// Where gNBs connect to the AMF.
    pub n2: N2,
    /// The address at which the UPF gets the packets of gNBs.
    pub n3_address: Ipv4Addr,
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
    /// Interfaces to capture, sorted. Never N1, which only exists inside N2 here.
    pub interfaces: Vec<Interface>,
    /// The length of the intervals for which measurements are computed.
    pub measure_every: Duration,
}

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
    capture: CaptureFile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkFile {
    plmn: Plmn,
    slices: Spanned<Vec<Spanned<Snssai>>>,
    #[serde(default, deserialize_with = "word")]
    ciphering: Ciphering,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct N2File {
    #[serde(default, deserialize_with = "present")]
    addresses: Option<Spanned<Vec<Spanned<IpAddr>>>>,
    #[serde(default, deserialize_with = "word")]
    sctp: SctpChoice,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct N3File {
    #[serde(default, deserialize_with = "present")]
    address: Option<Spanned<Ipv4Addr>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureFile {
    #[serde(default)]
    interfaces: Vec<Spanned<Word<Interface>>>,
    #[serde(default, deserialize_with = "present")]
    measure_every: Option<Spanned<Time>>,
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
                |address, line| format!("the address {address} is already on line {line}"),
            );
        }
        if let Some(address) = &file.n3.address {
            check_address(address.referenced, address.value.into(), &mut problems);
        }
        let interfaces = file.capture.interfaces.iter();
        problems.repeats(
            interfaces
                .clone()
                .map(|interface| (interface.referenced, interface.value.0))
                .collect(),
            |_, line| format!("this interface is already on line {line}"),
        );
        for interface in interfaces {
            if interface.value.0 == Interface::N1 {
                let message = "phones outside send N1 inside N2, so capture `n2`".to_owned();
                problems.add(interface.referenced, message);
            }
        }
        if let Some(every) = &file.capture.measure_every
            && every.value.0 < MIN_MEASURE_EVERY
        {
            let message = "`measure_every` has to be at least `1ms`".to_owned();
            problems.add(every.referenced, message);
        }
        problems.into_result()?;
        Ok(file.into_configuration())
    }
}

/// Reports a version of the file format that this program does not know.
fn check_format(format: &Spanned<u32>, problems: &mut Problems) {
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
    } else if address.is_multicast() || address == IpAddr::V4(Ipv4Addr::BROADCAST) {
        problems.add(at, format!("{address} is not the address of one machine"));
    }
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
        let every = self.capture.measure_every;
        Configuration {
            plmn: self.network.plmn,
            slices,
            ciphering: self.network.ciphering,
            n2: N2 {
                addresses: addresses.unwrap_or_else(|| vec![LOCAL.into()]),
                sctp: self.n2.sctp,
            },
            n3_address: self.n3.address.map_or(LOCAL, |address| address.value),
            capture: LiveCapture {
                interfaces,
                measure_every: every.map_or(MEASURE_EVERY, |every| every.value.0),
            },
        }
    }
}
