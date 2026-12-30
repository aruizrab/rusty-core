//! How the radio protects the packets of data sessions.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::file::word;

/// Whether the radio has to do something for the packets of a data session (TS 23.501 §5.10.3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Protection {
    /// A gNB that cannot do it refuses the session.
    #[default]
    Required,
    /// A gNB that cannot do it says so, and serves the session without it.
    Preferred,
    /// No gNB does it.
    NotNeeded,
}

/// How gNBs have to protect the packets of data sessions on the radio (TS 33.501 §6.6.1). The
/// simulated radio only signals it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct UserTraffic {
    /// Whether nobody can change the packets.
    #[serde(default, deserialize_with = "word")]
    pub integrity: Protection,
    /// Whether nobody can read them.
    #[serde(default, deserialize_with = "word")]
    pub ciphering: Protection,
}

impl UserTraffic {
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "Serde passes a reference"
    )]
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Something that a gNB can do for the packets of data sessions.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RadioProtection {
    /// Nobody can change them.
    Integrity,
    /// Nobody can read them.
    Ciphering,
}
