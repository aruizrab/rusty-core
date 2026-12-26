//! Random numbers for a core that others can reach.

use getrandom::SysRng;
use rand_core::{Rng, UnwrapErr};
use rusty_core_node::NodeId;
use rusty_core_sim::Randomness;
use serde::{Deserialize, Serialize};

/// The operating system, so nobody can predict challenges, keys and temporary identities
/// (TS 33.102 §6.3.2, TS 33.501 §6.12.3).
///
/// Drawing ends the program if the system has no random numbers, because going on without them
/// would be worse.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct System {
    #[serde(skip)]
    source: UnwrapErr<SysRng>,
}

impl Randomness for System {
    type Stream = Self;

    fn stream(&self, _: NodeId) -> Self {
        self.clone()
    }

    fn draw(stream: &mut Self) -> &mut dyn Rng {
        &mut stream.source
    }
}
