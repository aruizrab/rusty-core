//! How the gNB protects the packets of its phones on the radio (TS 33.501 §6.6.1). The simulated radio
//! carries no encrypted packets, so the gNB only decides and says it.

use rusty_core_codec::{
    ngap::CauseRadioNetwork,
    session::{Protected, Protection, SecurityPolicy},
};

use crate::{Config, DataSession};

/// Whether the gNB does what the SMF wants. `None` if it has to and cannot.
const fn decide(wanted: Protection, can: bool) -> Option<bool> {
    match wanted {
        Protection::Required if !can => None,
        Protection::Required | Protection::Preferred => Some(can),
        Protection::NotNeeded => Some(false),
    }
}

impl Config {
    /// What the gNB does for a session with this policy, or why it cannot serve it (TS 38.413
    /// §8.2.1.2).
    pub(crate) fn protect(&self, policy: SecurityPolicy) -> Result<Protected, CauseRadioNetwork> {
        let (wanted, can) = (policy.wanted, self.protects);
        let integrity = decide(wanted.integrity, can.integrity);
        let ciphering = decide(wanted.ciphering, can.ciphering);
        Ok(Protected {
            integrity: integrity.ok_or(CauseRadioNetwork::UpIntegrityProtectionNotPossible)?,
            ciphering: ciphering
                .ok_or(CauseRadioNetwork::UpConfidentialityProtectionNotPossible)?,
        })
    }
}

impl DataSession {
    /// What the gNB says that it does. It has to say it if something is only preferred (TS 38.413
    /// §8.2.1.2 and §8.4.2.2, TS 38.423 §8.3.1.2).
    pub(crate) fn report(&self) -> Option<Protected> {
        let (policy, protected) = self.security?;
        policy.wanted.asks_for_report().then_some(protected)
    }
}
