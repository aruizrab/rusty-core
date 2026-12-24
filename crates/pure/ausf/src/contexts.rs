use alloc::collections::BTreeMap;

use rusty_core_codec::sbi::nausf::AuthCtxId;
use rusty_core_crypto::key::{KSeaf, ResStar, exposed};
use rusty_core_node::TimerId;
use rusty_core_types::{ServingNetworkName, Supi};
use serde::{Deserialize, Serialize};

/// An authentication that waits for the answer of the phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Context {
    pub supi: Supi,
    pub serving_network: ServingNetworkName,
    /// Whether the AMF knows only the SUCI, so that it must learn the SUPI.
    pub reveal_supi: bool,
    /// The right answer.
    #[serde(with = "exposed")]
    pub xres_star: ResStar,
    /// What the AMF gets for it.
    #[serde(with = "exposed")]
    pub k_seaf: KSeaf,
    /// Ends the authentication if nobody confirms it.
    pub timer: TimerId,
}

/// All authentications under way, at most one for each phone and serving network
/// (TS 29.509 §5.2.2.2.2).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Contexts {
    by_id: BTreeMap<AuthCtxId, Context>,
    by_phone: BTreeMap<Supi, BTreeMap<ServingNetworkName, AuthCtxId>>,
}

impl Contexts {
    pub(crate) fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Adds an authentication under a new identifier, and returns the one that it
    /// replaces.
    pub(crate) fn insert(
        &mut self,
        id: AuthCtxId,
        context: Context,
    ) -> Option<(AuthCtxId, Context)> {
        let of_phone = self.by_phone.entry(context.supi).or_default();
        let old = of_phone.insert(context.serving_network, id);
        self.by_id.insert(id, context);
        old.and_then(|id| Some((id, self.by_id.remove(&id)?)))
    }

    pub(crate) fn remove(&mut self, id: AuthCtxId) -> Option<Context> {
        let context = self.by_id.remove(&id)?;
        if let Some(of_phone) = self.by_phone.get_mut(&context.supi) {
            of_phone.remove(&context.serving_network);
            if of_phone.is_empty() {
                self.by_phone.remove(&context.supi);
            }
        }
        Some(context)
    }
}
