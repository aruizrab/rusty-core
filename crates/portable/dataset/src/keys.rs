//! The export of test keys, for scenarios that ask for it.
//!
//! This is the only place that writes a key to a file.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::num::NonZeroU8;

use rusty_core_codec::sbi::{
    RequestId, SupiOrSuci,
    nudm::{self, EapVector, GenerateAuthData, HomeVector, Vector},
};
use rusty_core_crypto::{
    EapKeys, NasAlgorithm, Profile,
    key::{HomeNetworkPrivateKey, K, KAmf, KAusf, KNasEnc, KNasInt, KSeaf, Opc, exposed},
};
use rusty_core_node::{EventId, NodeId};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{SimKeys, home_network_key, nas_ciphering, phone_supi};
use rusty_core_types::Supi;
use serde::Serialize;

/// What the network sends in every challenge so far (TS 33.501 §A.7.1).
const ABBA: [u8; 2] = [0; 2];

/// Writes the keys of a run as soon as they are known. To keep them until the end would take
/// more memory than anything else in a recording.
///
/// The file is an object with these fields, laid out for people to read:
///
/// - `phones`: [`PhoneKeys`] by name;
/// - `ciphering`: how NAS messages are encrypted;
/// - `home_network_key`: a [`HomeNetworkKey`], if phones conceal their identities;
/// - `authentications`: a list of [`Authentication`];
/// - `added_phones`: like `phones`, for those that somebody added during the run, if there are any.
pub(crate) struct KeyLog<W> {
    file: W,
    /// Whether no authentication is written yet.
    is_first: bool,
    seed: u64,
    /// Those that came during the run. The file has its place for them at the end.
    added: Vec<(String, Supi)>,
}

/// Follows the authentications of a run, which give phones their keys.
#[derive(Clone)]
pub(crate) struct Authentications {
    algorithm: NasAlgorithm,
    /// Requests to the UDM that have no answer yet, by who asked.
    asked: BTreeMap<(NodeId, RequestId), GenerateAuthData>,
}

/// What reveals the identities of phones: the key pair of the home network (TS 33.501
/// Annex C). The public key follows from this.
#[derive(Serialize)]
struct HomeNetworkKey {
    /// What phones call it.
    id: NonZeroU8,
    profile: Profile,
    #[serde(with = "exposed")]
    private_key: HomeNetworkPrivateKey,
}

/// What is in the SIM of a phone.
#[derive(Serialize)]
struct PhoneKeys {
    supi: Supi,
    #[serde(with = "exposed")]
    k: K,
    #[serde(with = "exposed")]
    opc: Opc,
}

/// The keys that follow from one challenge, if the phone accepts it.
#[derive(Clone, Serialize)]
pub(crate) struct Authentication {
    /// The event in which the UDM sent the challenge.
    pub(crate) event: EventId,
    pub(crate) supi: Supi,
    /// Finds the Authentication Request in the capture that this belongs to.
    #[serde(serialize_with = "hexadecimal")]
    pub(crate) rand: [u8; 16],
    #[serde(with = "exposed")]
    pub(crate) k_ausf: KAusf,
    #[serde(with = "exposed")]
    pub(crate) k_seaf: KSeaf,
    #[serde(with = "exposed")]
    pub(crate) k_amf: KAmf,
    #[serde(with = "exposed")]
    pub(crate) k_nas_enc: KNasEnc,
    #[serde(with = "exposed")]
    pub(crate) k_nas_int: KNasInt,
}

impl<W: Write> KeyLog<W> {
    pub(crate) fn new(scenario: &Scenario, mut file: W) -> io::Result<Self> {
        file.write_all(b"{\n  \"phones\": ")?;
        let phones = scenario.every_phone().into_iter();
        let phones = phones.map(|(name, phone)| (name.to_string(), phone.supi));
        phone_keys(&mut file, scenario.seed, phones)?;
        file.write_all(b",\n  \"ciphering\": ")?;
        value(&mut file, 1, &scenario.network.security.ciphering)?;
        if let Some((id, key)) = home_network_key(scenario) {
            let key = HomeNetworkKey {
                id,
                profile: key.profile,
                private_key: key.private_key,
            };
            file.write_all(b",\n  \"home_network_key\": ")?;
            value(&mut file, 1, &key)?;
        }
        file.write_all(b",\n  \"authentications\": [")?;
        Ok(Self {
            file,
            is_first: true,
            seed: scenario.seed,
            added: Vec::new(),
        })
    }

    pub(crate) fn add(&mut self, authentication: &Authentication) -> io::Result<()> {
        separate(&mut self.file, &mut self.is_first)?;
        value(&mut self.file, 2, authentication)
    }

    /// Learns which nodes are new, before any of them does something.
    pub(crate) fn learn<'a>(&mut self, nodes: impl Iterator<Item = (NodeId, &'a str)>) {
        let phones = nodes.filter_map(|(node, name)| Some((name.to_owned(), phone_supi(node)?)));
        self.added.extend(phones);
    }

    /// Completes the file.
    pub(crate) fn finish(mut self) -> io::Result<W> {
        (self.file).write_all(if self.is_first { b"]" } else { b"\n  ]" })?;
        if !self.added.is_empty() {
            self.file.write_all(b",\n  \"added_phones\": ")?;
            phone_keys(&mut self.file, self.seed, self.added.into_iter())?;
        }
        self.file.write_all(b"\n}\n")?;
        Ok(self.file)
    }
}

impl Authentications {
    pub(crate) fn new(scenario: &Scenario) -> Self {
        Self {
            algorithm: nas_ciphering(scenario),
            asked: BTreeMap::new(),
        }
    }

    /// Looks at a message between the UDM and who asks it, with its keys. An answer to a request for
    /// a challenge is an authentication.
    pub(crate) fn sent(
        &mut self,
        event: EventId,
        [from, to]: [NodeId; 2],
        message: &nudm::Message,
    ) -> Option<Authentication> {
        match message {
            nudm::Message::GenerateAuthData(request) => {
                let asked = request.operation.clone();
                self.asked.insert((from, request.id), asked);
                None
            }
            nudm::Message::GenerateAuthDataResponse(response) => {
                let asked = self.asked.remove(&(to, response.id))?;
                let data = response.result.as_ref().ok()?;
                authentication(event, &asked, data, self.algorithm)
            }
            _ => None,
        }
    }
}

/// Writes the keys of these phones as an object that is a field of the file.
fn phone_keys(
    file: &mut impl Write,
    seed: u64,
    phones: impl Iterator<Item = (String, Supi)>,
) -> io::Result<()> {
    file.write_all(b"{")?;
    let mut is_first = true;
    for (name, supi) in phones {
        let SimKeys { k, opc } = SimKeys::derive(seed, supi);
        separate(file, &mut is_first)?;
        serde_json::to_writer(&mut *file, &name)?;
        file.write_all(b": ")?;
        value(file, 2, &PhoneKeys { supi, k, opc })?;
    }
    file.write_all(if is_first { b"}" } else { b"\n  }" })
}

/// Begins the next entry of an object or a list that is a field of the file.
fn separate(file: &mut impl Write, is_first: &mut bool) -> io::Result<()> {
    let is_first = std::mem::replace(is_first, false);
    file.write_all(if is_first { b"\n    " } else { b",\n    " })
}

/// Writes JSON for people to read, inside of as many objects and lists as `depth` says.
fn value(file: &mut impl Write, depth: usize, value: &impl Serialize) -> io::Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    // A line break in a text would be escaped, so each one here begins a line.
    file.write_all(
        text.replace('\n', &format!("\n{:1$}", "", 2 * depth))
            .as_bytes(),
    )
}

/// `None` if nobody said which phone it is, which the UDM must do.
fn authentication(
    event: EventId,
    asked: &GenerateAuthData,
    data: &nudm::AuthData,
    algorithm: NasAlgorithm,
) -> Option<Authentication> {
    const FITS: &str = "names and identities are much shorter than 65,535 octets";
    let supi = match asked.identity {
        SupiOrSuci::Supi(supi) => supi,
        SupiOrSuci::Suci(_) => data.supi?,
    };
    let (challenge, k_ausf) = match &data.vector {
        Vector::FiveGAka(HomeVector {
            challenge, k_ausf, ..
        }) => (challenge, k_ausf.clone()),
        Vector::EapAkaPrime(EapVector {
            challenge,
            ck_prime,
            ik_prime,
            ..
        }) => {
            let keys = EapKeys::derive(ck_prime, ik_prime, &supi.without_prefix());
            (challenge, keys.k_ausf)
        }
    };
    let network = asked.serving_network.to_string();
    let k_seaf = KSeaf::derive(&k_ausf, &network).expect(FITS);
    let k_amf = KAmf::derive(&k_seaf, &supi.without_prefix(), &ABBA).expect(FITS);
    Some(Authentication {
        event,
        supi,
        rand: challenge.rand,
        k_nas_enc: KNasEnc::derive(&k_amf, algorithm),
        k_nas_int: KNasInt::derive(&k_amf, NasAlgorithm::Aes),
        k_ausf,
        k_seaf,
        k_amf,
    })
}

fn hexadecimal<S: serde::Serializer>(octets: &[u8; 16], to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(&format_args!("{:032x}", u128::from_be_bytes(*octets)))
}
