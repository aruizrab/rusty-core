//! Which packets of which data sessions have flows of their own (PCC rules, TS 29.512 §4.2.6).

use alloc::{collections::BTreeMap, vec::Vec};
use core::mem;

use rusty_core_codec::sbi::npcf::FlowRule;
use rusty_core_types::{PduSessionId, SmallMap, Snssai, Supi};
use serde::{Deserialize, Serialize};

/// The rules of each session of a phone that has any.
pub type FlowsOfSessions = SmallMap<PduSessionId, Vec<FlowRule>>;

/// Gives data sessions flows of their own. Phones that get the same are of one kind, so that each needs
/// only a number, however many flows it has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowsOfPhones {
    /// What the phones of each kind have. These replace all kinds of before.
    pub kinds: BTreeMap<u32, FlowsOfKind>,
    /// The kind of these phones. Others stay what they are. A phone of no kind, or of one that is not
    /// there, has no such flows.
    pub phones: BTreeMap<Supi, u32>,
}

/// What phones of one kind have.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowsOfKind {
    /// In a slice that is not in the other list.
    pub usual: FlowsOfSessions,
    /// In these slices.
    pub in_slices: BTreeMap<Snssai, FlowsOfSessions>,
}

/// What counted before a change, where it can be different.
pub(crate) struct Before(FlowsOfPhones);

impl FlowsOfPhones {
    /// The rules for a session.
    pub(crate) fn of(&self, supi: Supi, session: PduSessionId, slice: Snssai) -> &[FlowRule] {
        rules_in(&self.kinds, self.phones.get(&supi), session, slice)
    }

    pub(crate) fn set(&mut self, new: Self) -> Before {
        let mut before = Self {
            kinds: mem::replace(&mut self.kinds, new.kinds),
            phones: BTreeMap::new(),
        };
        for (supi, kind) in new.phones {
            // A number that is never there means no kind.
            let old = self.phones.insert(supi, kind).unwrap_or(u32::MAX);
            before.phones.insert(supi, old);
        }
        Before(before)
    }
}

impl Before {
    /// Whether a session has other flows now.
    pub(crate) fn differs(
        &self,
        now: &FlowsOfPhones,
        supi: Supi,
        session: PduSessionId,
        slice: Snssai,
    ) -> bool {
        let kind = self.0.phones.get(&supi).or(now.phones.get(&supi));
        rules_in(&self.0.kinds, kind, session, slice) != now.of(supi, session, slice)
    }
}

fn rules_in<'a>(
    kinds: &'a BTreeMap<u32, FlowsOfKind>,
    kind: Option<&u32>,
    session: PduSessionId,
    slice: Snssai,
) -> &'a [FlowRule] {
    let Some(kind) = kind.and_then(|kind| kinds.get(kind)) else {
        return &[];
    };
    let sessions = kind.in_slices.get(&slice).unwrap_or(&kind.usual);
    sessions.get(&session).map_or(&[], Vec::as_slice)
}
