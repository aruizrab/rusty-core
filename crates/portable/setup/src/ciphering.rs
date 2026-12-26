use rusty_core_crypto::NasAlgorithm;
use rusty_core_scenario::{Ciphering, Scenario};

/// The encryption that the AMF of this scenario chooses for NAS signaling. A phone
/// learns it from the Security Mode Command.
#[must_use]
pub fn nas_ciphering(scenario: &Scenario) -> NasAlgorithm {
    nas_algorithm(scenario.network.security.ciphering)
}

pub(crate) const fn nas_algorithm(ciphering: Ciphering) -> NasAlgorithm {
    match ciphering {
        Ciphering::Nea2 => NasAlgorithm::Aes,
        Ciphering::Nea0 => NasAlgorithm::Null,
    }
}
