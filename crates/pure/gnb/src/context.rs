//! What the gNB keeps about a phone to send it to another gNB without the AMF (TS 33.501
//! §6.9.2.3.2).
//!
//! The radio is not encrypted. The gNB uses the keys only for that, and to recognize the phones that
//! arrive from other gNBs.

use rusty_core_codec::{
    ngap::{self, CellIdentity, ChainingCount, SecurityContext, UeSecurityCapabilities},
    rrc::{self, InactiveRnti},
};
use rusty_core_crypto::{
    TargetCell,
    key::{KGnb, NextHop, ResumeMacI, exposed},
};
use rusty_core_types::Guami;
use serde::{Deserialize, Serialize};

use crate::Cell;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Context {
    /// The AMF of the phone.
    pub(crate) guami: Guami,
    /// The algorithms that the phone supports.
    pub(crate) capabilities: UeSecurityCapabilities,
    #[serde(with = "exposed")]
    key: KGnb,
    /// Which key of the AMF that one comes from.
    chaining_count: ChainingCount,
    /// The key of the AMF for the next gNB.
    next: Option<Next>,
    /// How many keys for a second gNB came from this one: `SN Counter` (TS 33.501 §6.10.3.1).
    #[serde(default)]
    second_keys: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Next {
    chaining_count: ChainingCount,
    #[serde(with = "exposed")]
    hop: NextHop,
}

impl Context {
    /// The phone has this key here.
    pub(crate) fn new(
        guami: Guami,
        capabilities: UeSecurityCapabilities,
        key: KGnb,
        chaining_count: ChainingCount,
    ) -> Self {
        Self {
            guami,
            capabilities,
            key,
            chaining_count,
            next: None,
            second_keys: 0,
        }
    }

    /// Starts to use another key of the AMF, which came while the phone is here.
    pub(crate) fn take_key(&mut self, from: &SecurityContext, here: TargetCell) {
        self.key = key_from(from, here);
        self.chaining_count = from.chaining_count;
        self.next = None;
        self.second_keys = 0;
    }

    /// A new key for a second gNB, and the counter from which the phone makes it too (TS 33.501
    /// §6.10.3). There is none after 65,536 of them. A real gNB would then change its own key first.
    pub(crate) fn key_for_second(&mut self) -> Option<(u16, ngap::KGnb)> {
        let counter = u16::try_from(self.second_keys).ok()?;
        self.second_keys += 1;
        let key = self.key.for_second_gnb(counter);
        Some((counter, ngap::KGnb::from_bytes(*key.as_bytes())))
    }

    /// Keeps a key for the next gNB. It replaces one that was not used (§6.9.2.3.2).
    pub(crate) fn keep_next(&mut self, next: &SecurityContext) {
        self.next = Some(Next {
            chaining_count: next.chaining_count,
            hop: NextHop::from_bytes(*next.next_hop.as_bytes()),
        });
    }

    /// Which key of the AMF [`Self::key_for`] uses.
    pub(crate) fn next_count(&self) -> ChainingCount {
        (self.next.as_ref()).map_or(self.chaining_count, |next| next.chaining_count)
    }

    /// Whether a phone that rested in the cell with the physical identity `source` has the key of this one. It
    /// shows a code for the cell where it wants to come back (TS 38.331 §5.3.13.3).
    pub(crate) fn proves(
        &self,
        source: u16,
        target: CellIdentity,
        identity: InactiveRnti,
        code: [u8; 2],
    ) -> bool {
        rrc::resume_code(&self.key, source, target, identity) == ResumeMacI::from_bytes(code)
    }

    /// The key for another gNB. It comes from the key of the AMF for that, or from the present one
    /// if there is none (§6.9.2.3.2).
    pub(crate) fn key_for(&self, cell: TargetCell) -> (ngap::KGnb, ChainingCount) {
        let (key, chaining_count) = match &self.next {
            Some(next) => (next.hop.for_target(cell), next.chaining_count),
            None => (self.key.for_target(cell), self.chaining_count),
        };
        (ngap::KGnb::from_bytes(*key.as_bytes()), chaining_count)
    }
}

/// Makes the key for this gNB from what the AMF gave it (§6.9.2.3.3).
pub(crate) fn key_from(from: &SecurityContext, here: TargetCell) -> KGnb {
    NextHop::from_bytes(*from.next_hop.as_bytes()).for_target(here)
}

impl Cell {
    /// `None` if no cell can be like this.
    pub(crate) fn as_target(self) -> Option<TargetCell> {
        TargetCell::new(self.pci, self.arfcn).ok()
    }
}
