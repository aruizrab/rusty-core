//! The keys of a core in real time.
//!
//! An error here only says where it is and what belongs there. It never repeats what the file
//! says, because that may be a key in the wrong place.

use std::collections::BTreeMap;
use std::num::NonZeroU8;

use rusty_core_crypto::Profile;
use rusty_core_crypto::key::{HomeNetworkPrivateKey, K, Opc};
use rusty_core_types::{Snssai, Supi};
use serde::Deserialize;
use serde_saphyr::{Location, Spanned};

use super::{Configuration, check_format};
use crate::file::{self, Problems};
use crate::{Authentication, Problem};

/// The subscribers of a core in real time, and the keys that reveal concealed identities.
///
/// `Debug` hides the keys.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyFile {
    /// The keys of the home network, by the identifier that phones send.
    pub home_network: BTreeMap<NonZeroU8, HomeNetworkKeySection>,
    /// The subscribers. Each belongs to the network of the configuration.
    pub subscribers: BTreeMap<Supi, SubscriberSection>,
}

/// A key that reveals concealed identities (TS 33.501 §6.12.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HomeNetworkKeySection {
    /// The profile that it is for.
    pub profile: Profile,
    /// The private key.
    pub private_key: HomeNetworkPrivateKey,
}

/// A subscriber.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubscriberSection {
    /// The permanent key, which the SIM also has.
    pub k: K,
    /// The operator's part of Milenage, bound to `k`.
    pub opc: Opc,
    /// How the phone and the core authenticate each other.
    pub authentication: Authentication,
    /// The slices that the phone may use, sorted: some of the network, or all.
    pub slices: Vec<Snssai>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: Spanned<u32>,
    #[serde(default)]
    home_network: Vec<HomeNetworkKeyFile>,
    subscribers: Vec<SubscriberFile>,
}

// Whatever could hold a key by mistake is read as text, and understood here.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HomeNetworkKeyFile {
    id: Spanned<String>,
    profile: Spanned<String>,
    private_key: Spanned<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubscriberFile {
    supi: Spanned<String>,
    k: Spanned<String>,
    opc: Spanned<String>,
    #[serde(default, deserialize_with = "file::present")]
    authentication: Option<Spanned<String>>,
    #[serde(default, deserialize_with = "file::present")]
    slices: Option<Spanned<Vec<Spanned<String>>>>,
}

impl KeyFile {
    /// Parses and validates the keys for a core with this configuration.
    ///
    /// # Errors
    ///
    /// Returns the first syntax or type error, or else every other one, ordered by line. They
    /// say nothing of what is in the file.
    pub fn parse(yaml: &str, configuration: &Configuration) -> Result<Self, Vec<Problem>> {
        let file: File = file::read(yaml).map_err(|problem| {
            let message = "this does not fit in a file with keys, see docs/run.md. What is there \
                           is not shown, because it could be a key";
            vec![Problem {
                message: message.to_owned(),
                ..problem
            }]
        })?;
        let mut problems = Problems::default();
        check_format(&file.format, &mut problems);

        let mut home_network = BTreeMap::new();
        let mut lines = Vec::new();
        for key in &file.home_network {
            let id = expect(&key.id, "a number from 1 to 255", &mut problems, |text| {
                text.parse().ok()
            });
            let profile = expect(
                &key.profile,
                "`a` or `b`",
                &mut problems,
                |text| match text {
                    "a" => Some(Profile::A),
                    "b" => Some(Profile::B),
                    _ => None,
                },
            );
            let what = "a private key of 64 hexadecimal digits";
            let private_key = expect(&key.private_key, what, &mut problems, octets);
            if let Some(id) = id {
                lines.push((key.id.referenced, id));
            }
            let (Some(profile), Some(private_key)) = (profile, private_key) else {
                continue;
            };
            let private_key = HomeNetworkPrivateKey::from_bytes(private_key);
            if private_key.public_key(profile).is_none() {
                let message = "this is not a key for this profile".to_owned();
                problems.add(key.private_key.referenced, message);
            }
            if let Some(id) = id {
                let key = HomeNetworkKeySection {
                    profile,
                    private_key,
                };
                home_network.insert(id, key);
            }
        }
        problems.repeats(lines, |id, line| {
            format!("there is already a key {id} on line {line}")
        });

        let mut subscribers = BTreeMap::new();
        let mut lines = Vec::new();
        for subscriber in &file.subscribers {
            let what = "`imsi-` and 6 to 15 digits";
            let supi = expect(&subscriber.supi, what, &mut problems, |text| {
                text.parse::<Supi>().ok()
            });
            if let Some(supi) = supi {
                let at = subscriber.supi.referenced;
                lines.push((at, supi));
                let plmn = configuration.plmn;
                if !matches!(supi, Supi::Imsi(imsi) if imsi.msin(plmn).is_some()) {
                    problems.add(at, file::foreign_supi(plmn));
                }
            }
            let what = "a key of 32 hexadecimal digits";
            let k = expect(&subscriber.k, what, &mut problems, octets);
            let opc = expect(&subscriber.opc, what, &mut problems, octets);
            let authentication = subscriber.authentication(&mut problems);
            let slices = subscriber.slices(configuration, &mut problems);
            if let (Some(supi), Some(k), Some(opc)) = (supi, k, opc) {
                let subscriber = SubscriberSection {
                    k: K::from_bytes(k),
                    opc: Opc::from_bytes(opc),
                    authentication,
                    slices,
                };
                subscribers.insert(supi, subscriber);
            }
        }
        problems.repeats(lines, |_, line| {
            format!("this subscriber is already on line {line}")
        });

        problems.into_result()?;
        Ok(Self {
            home_network,
            subscribers,
        })
    }
}

impl SubscriberFile {
    fn authentication(&self, problems: &mut Problems) -> Authentication {
        let method = self.authentication.as_ref().and_then(|method| {
            let what = "`5g_aka` or `eap_aka_prime`";
            expect(method, what, problems, |text| match text {
                "5g_aka" => Some(Authentication::FiveGAka),
                "eap_aka_prime" => Some(Authentication::EapAkaPrime),
                _ => None,
            })
        });
        method.unwrap_or_default()
    }

    fn slices(&self, configuration: &Configuration, problems: &mut Problems) -> Vec<Snssai> {
        let Some(slices) = &self.slices else {
            return configuration.slices.clone();
        };
        if slices.value.is_empty() {
            let message = "a subscriber needs at least one slice. Without `slices`, it may use all";
            problems.add(slices.referenced, message.to_owned());
        }
        let mut found = Vec::<(Location, Snssai)>::new();
        for slice in &slices.value {
            let what = "a slice of the network";
            let known = expect(slice, what, problems, |text| {
                let slice = text.parse().ok()?;
                configuration.slices.contains(&slice).then_some(slice)
            });
            found.extend(known.map(|known| (slice.referenced, known)));
        }
        let mut slices: Vec<_> = found.iter().map(|(_, slice)| *slice).collect();
        slices.sort();
        problems.repeats(found, |slice, line| {
            format!("slice {slice} is already on line {line}")
        });
        slices
    }
}

/// Understands a value, or says what belongs there.
fn expect<T>(
    text: &Spanned<String>,
    what: &str,
    problems: &mut Problems,
    understand: impl FnOnce(&str) -> Option<T>,
) -> Option<T> {
    let value = understand(&text.value);
    if value.is_none() {
        problems.add(text.referenced, format!("this has to be {what}"));
    }
    value
}

/// Reads as many octets in hexadecimal as fit exactly.
fn octets<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != 2 * N || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let mut octets = [0; N];
    for (at, octet) in octets.iter_mut().enumerate() {
        *octet = u8::from_str_radix(text.get(2 * at..2 * at + 2)?, 16).ok()?;
    }
    Some(octets)
}
