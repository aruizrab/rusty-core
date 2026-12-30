//! The functions that packets of phones go through.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use rusty_core_types::Snssai;

use crate::Name;

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "Serde passes a reference"
)]
const fn is_one(weight: &u16) -> bool {
    *weight == 1
}

/// What decides which UPF a data session gets, among those that work, reach the gNB of the phone and
/// serve the slice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum UpfChoice {
    /// The nearest one, which is the one that reaches the fewest gNBs. Equally near ones share the
    /// data sessions by weight.
    #[default]
    Nearest,
    /// All share the data sessions by weight, however near they are.
    Weighted,
}

impl UpfChoice {
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "Serde passes a reference"
    )]
    pub(crate) const fn is_default(&self) -> bool {
        matches!(self, Self::Nearest)
    }
}

/// A user plane function (UPF), and what it reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Upf {
    /// The gNBs that it reaches over N3: keys of [`Scenario::gnbs`](crate::Scenario::gnbs).
    pub gnbs: BTreeSet<Name>,
    /// The servers that it reaches over N6: some of [`Network::servers`](crate::Network::servers), or
    /// `internet`.
    pub servers: BTreeSet<Name>,
    /// The slices whose data sessions it takes. If absent, all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slices: Option<BTreeSet<Snssai>>,
    /// Its share of the data sessions, compared with the UPFs that the core could choose instead. A
    /// UPF with 0 is a spare, which only gets some if no other can.
    #[serde(skip_serializing_if = "is_one")]
    pub weight: u16,
    /// The other UPFs to which it is connected over N9, which are connected to it too. The core
    /// does not use these connections yet.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub upfs: BTreeSet<Name>,
}
