use rusty_core_codec::{
    sbi::nudm::SessionData,
    session::{Ambr, SliceRates},
};
use rusty_core_crypto::key::{K, Opc, exposed};
use rusty_core_types::{Dnn, SmallMap, Snssai};
use serde::{Deserialize, Serialize};

use crate::{SequenceNumber, SubscribedSlices};

/// What the home network stores about one subscriber.
///
/// `Debug` hides the keys. Serde writes them, for snapshots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscriber {
    /// What is needed to authenticate the phone.
    pub authentication: Authentication,
    /// Slices that the phone may use.
    pub slices: SubscribedSlices,
    /// The most that all its sessions may use together, if there is such a limit.
    pub ue_ambr: Option<Ambr>,
    /// The most that its sessions in one slice may use together, for the slices with such a limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_rates: Option<SliceRates>,
    /// Data networks that the phone may use in each slice, and which sessions it may have
    /// there.
    pub data_networks: SmallMap<Snssai, SmallMap<Dnn, SessionData>>,
}

impl Subscriber {
    /// Which sessions the phone may have with a data network, if any.
    pub(crate) fn sessions(&self, slice: Snssai, dnn: &Dnn) -> Option<&SessionData> {
        self.data_networks.get(&slice)?.get(dnn)
    }
}

/// How a phone and its home network prove to each other who they are (TS 33.501 §6.1.1.1).
/// The home network decides, because every phone can do both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    /// 5G-AKA.
    #[default]
    FiveGAka,
    /// EAP-AKA'.
    EapAkaPrime,
}

/// The authentication subscription (TS 29.505 §5.4.2.2). The algorithm is always
/// Milenage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Authentication {
    /// How to authenticate the phone.
    pub method: Method,
    /// The permanent key, which the SIM also has.
    #[serde(with = "exposed")]
    pub k: K,
    /// The operator's part of Milenage, bound to `k`.
    #[serde(with = "exposed")]
    pub opc: Opc,
    /// The last sequence number used in a challenge.
    pub sqn: SequenceNumber,
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;

    fn subscriber() -> Subscriber {
        Subscriber {
            authentication: Authentication {
                method: Method::EapAkaPrime,
                k: K::from_bytes([0xab; 16]),
                opc: Opc::from_bytes([0xcd; 16]),
                sqn: SequenceNumber::default().next().unwrap(),
            },
            slices: SubscribedSlices::new(["1".parse().unwrap()], []).unwrap(),
            ue_ambr: None,
            data_networks: SmallMap::new(),
            slice_rates: None,
        }
    }

    #[test]
    fn a_saved_subscriber_is_restored() {
        let saved = serde_json::to_string(&subscriber()).unwrap();
        let restored: Subscriber = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored, subscriber());
    }

    #[test]
    fn debug_output_hides_the_keys() {
        let text = format!("{:?}", subscriber()).to_lowercase();
        assert!(text.contains("k: k(..), opc: opc(..)"), "{text}");
        // In hexadecimal and decimal.
        for octet in ["abab", "cdcd", "171", "205"] {
            assert!(!text.contains(octet), "{text}");
        }
    }
}
