use rusty_core_crypto::key::{K, Opc};
use rusty_core_types::Supi;
use sha2::{Digest, Sha256};

/// The secrets in the SIM of a simulated phone.
///
/// They are test keys: whoever knows the scenario can compute them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimKeys {
    /// The permanent key.
    pub k: K,
    /// The operator's part of Milenage, bound to `k`.
    pub opc: Opc,
}

impl SimKeys {
    /// The secrets of one phone in a run with this seed.
    ///
    /// They depend on nothing else, so adding a phone to a scenario leaves the
    /// keys of the others as they were.
    #[must_use]
    pub fn derive(seed: u64, supi: Supi) -> Self {
        Self {
            k: K::from_bytes(secret("K", seed, supi)),
            opc: Opc::from_bytes(secret("OPc", seed, supi)),
        }
    }
}

/// A key other than [`SimKeys::k`], for a core that has the wrong one.
pub(crate) fn wrong_k(seed: u64, supi: Supi) -> K {
    K::from_bytes(secret("wrong K", seed, supi))
}

/// The first half of a SHA-256 hash. `purpose` separates the secrets of a phone.
fn secret(purpose: &str, seed: u64, supi: Supi) -> [u8; 16] {
    let input = format!("rusty-core test key/{purpose}/{seed}/{supi}");
    let hash = Sha256::digest(input);
    std::array::from_fn(|i| hash[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(number: u64) -> Supi {
        let supi = format!("imsi-9997000000{number:05}");
        supi.parse().expect("a valid SUPI")
    }

    /// Changing these values changes every run, so do it only on purpose and say
    /// so in the changelog. Computed with `sha256sum`.
    #[test]
    fn keys_stay_the_same_between_versions() {
        let hex = |bytes: &[u8; 16]| format!("{:032x}", u128::from_be_bytes(*bytes));
        let keys = SimKeys::derive(1, phone(1));
        assert_eq!(hex(keys.k.as_bytes()), "c7dc6fbf2339257aa49b37f38ea89d51");
        assert_eq!(hex(keys.opc.as_bytes()), "28790586456e8285b57543d0819314b2");
        let wrong = wrong_k(1, phone(1));
        assert_eq!(hex(wrong.as_bytes()), "def68bd7d777431921ab1f10a45663a9");
    }

    #[test]
    fn keys_differ_between_seeds_and_phones() {
        let keys = SimKeys::derive(1, phone(1));
        for other in [SimKeys::derive(2, phone(1)), SimKeys::derive(1, phone(2))] {
            assert_ne!(keys.k, other.k);
            assert_ne!(keys.opc, other.opc);
        }
    }
}
