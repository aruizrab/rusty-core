//! The functions that packets of phones go through.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::Name;

/// A user plane function (UPF), and what it reaches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Upf {
    /// The gNBs that it reaches over N3: keys of [`Scenario::gnbs`](crate::Scenario::gnbs).
    pub gnbs: BTreeSet<Name>,
    /// The servers that it reaches over N6: some of [`Network::servers`](crate::Network::servers), or
    /// `internet`.
    pub servers: BTreeSet<Name>,
    /// The other UPFs to which it is connected over N9, which are connected to it too. The core
    /// does not use these connections yet.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub upfs: BTreeSet<Name>,
}
