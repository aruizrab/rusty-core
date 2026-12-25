//! The export of test keys, for scenarios that ask for it.
//!
//! This is the only place that writes a key to a file.

use std::{collections::BTreeMap, num::NonZeroU8};

use rusty_core_codec::sbi::{
    RequestId, SupiOrSuci,
    nudm::{self, GenerateAuthData},
};
use rusty_core_crypto::{
    NasAlgorithm, Profile,
    key::{HomeNetworkPrivateKey, K, KAmf, KAusf, KNasEnc, KNasInt, KSeaf, Opc, exposed},
};
use rusty_core_node::{EventId, NodeId};
use rusty_core_scenario::{Ciphering, Name, Scenario};
use rusty_core_setup::{SimKeys, home_network_key, nas_ciphering};
use rusty_core_types::Supi;
use serde::Serialize;

/// What the network sends in every challenge so far (TS 33.501 §A.7.1).
const ABBA: [u8; 2] = [0; 2];

/// Collects the keys of a run.
pub(crate) struct KeyLog {
    export: KeyExport,
    algorithm: NasAlgorithm,
    /// Requests to the UDM that have no answer yet, by who asked.
    asked: BTreeMap<(NodeId, RequestId), GenerateAuthData>,
}

/// The content of `keys.json`.
#[derive(Serialize)]
pub(crate) struct KeyExport {
    phones: BTreeMap<Name, PhoneKeys>,
    /// How NAS messages are encrypted.
    ciphering: Ciphering,
    /// What reveals the identities of phones, if they conceal them.
    #[serde(skip_serializing_if = "Option::is_none")]
    home_network_key: Option<HomeNetworkKey>,
    authentications: Vec<Authentication>,
}

/// The key pair of the home network (TS 33.501 Annex C). The public key follows from this.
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
#[derive(Serialize)]
struct Authentication {
    /// The event in which the UDM sent the challenge.
    event: EventId,
    supi: Supi,
    /// Finds the Authentication Request in the capture that this belongs to.
    #[serde(serialize_with = "hexadecimal")]
    rand: [u8; 16],
    #[serde(with = "exposed")]
    k_ausf: KAusf,
    #[serde(with = "exposed")]
    k_seaf: KSeaf,
    #[serde(with = "exposed")]
    k_amf: KAmf,
    #[serde(with = "exposed")]
    k_nas_enc: KNasEnc,
    #[serde(with = "exposed")]
    k_nas_int: KNasInt,
}

impl KeyLog {
    pub(crate) fn new(scenario: &Scenario) -> Self {
        let phones = scenario.every_phone().into_iter().map(|(name, phone)| {
            let supi = phone.supi;
            let SimKeys { k, opc } = SimKeys::derive(scenario.seed, supi);
            (name, PhoneKeys { supi, k, opc })
        });
        Self {
            export: KeyExport {
                phones: phones.collect(),
                ciphering: scenario.network.security.ciphering,
                home_network_key: home_network_key(scenario).map(|(id, key)| HomeNetworkKey {
                    id,
                    profile: key.profile,
                    private_key: key.private_key,
                }),
                authentications: Vec::new(),
            },
            algorithm: nas_ciphering(scenario),
            asked: BTreeMap::new(),
        }
    }

    /// Looks at a message between the UDM and who asks it. It has its keys.
    pub(crate) fn sent(
        &mut self,
        event: EventId,
        [from, to]: [NodeId; 2],
        message: &nudm::Message,
    ) {
        match message {
            nudm::Message::GenerateAuthData(request) => {
                let asked = request.operation.clone();
                self.asked.insert((from, request.id), asked);
            }
            nudm::Message::GenerateAuthDataResponse(response) => {
                let asked = self.asked.remove(&(to, response.id));
                if let (Some(asked), Ok(data)) = (asked, &response.result) {
                    self.export.authentications.extend(authentication(
                        event,
                        &asked,
                        data,
                        self.algorithm,
                    ));
                }
            }
            _ => {}
        }
    }

    pub(crate) fn into_export(self) -> KeyExport {
        self.export
    }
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
    let k_ausf = data.vector.k_ausf.clone();
    let network = asked.serving_network.to_string();
    let k_seaf = KSeaf::derive(&k_ausf, &network).expect(FITS);
    let k_amf = KAmf::derive(&k_seaf, &supi.without_prefix(), &ABBA).expect(FITS);
    Some(Authentication {
        event,
        supi,
        rand: data.vector.challenge.rand,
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
