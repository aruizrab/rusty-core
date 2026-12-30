//! Which packets of which data sessions have flows of their own (PCC rules, TS 29.512 §4.2.6).

use alloc::{collections::BTreeMap, vec::Vec};

use rusty_core_codec::sbi::npcf::FlowRule;
use rusty_core_types::{PduSessionId, SmallMap, Supi};
use serde::{Deserialize, Serialize};

/// The numbers of rules, by session.
type RulesOfSessions = SmallMap<PduSessionId, Vec<u16>>;

/// Gives data sessions flows of their own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowsOfPhones {
    /// The rules, which many phones can share. One replaces an earlier one with the same number, also
    /// for phones that are not named here.
    pub rules: Vec<FlowRule>,
    /// The numbers of the rules that count for each session of these phones, and no others. A number
    /// without a rule means nothing. Phones that are not named here keep what they have.
    pub phones: BTreeMap<Supi, SmallMap<PduSessionId, Vec<u16>>>,
}

/// What counts now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Flows {
    rules: BTreeMap<u16, FlowRule>,
    /// Phones without any are not here.
    phones: BTreeMap<Supi, RulesOfSessions>,
}

/// What counted before a change, where it can be different.
pub(crate) struct Before {
    rules: BTreeMap<u16, FlowRule>,
    phones: BTreeMap<Supi, RulesOfSessions>,
}

impl Flows {
    /// The rules for a session.
    pub(crate) fn of(&self, supi: Supi, session: PduSessionId) -> Vec<FlowRule> {
        let phone = self.phones.get(&supi);
        rules_in(&self.rules, phone, session).cloned().collect()
    }

    pub(crate) fn set(&mut self, new: FlowsOfPhones) -> Before {
        let mut before = Before {
            rules: self.rules.clone(),
            phones: BTreeMap::new(),
        };
        self.rules
            .extend(new.rules.into_iter().map(|rule| (rule.id, rule)));
        for (supi, mut sessions) in new.phones {
            sessions.retain(|_, rules| !rules.is_empty());
            let old = if sessions.is_empty() {
                self.phones.remove(&supi)
            } else {
                self.phones.insert(supi, sessions)
            };
            before.phones.insert(supi, old.unwrap_or_default());
        }
        before
    }
}

impl Before {
    /// Whether a session has other flows now.
    pub(crate) fn differs(&self, now: &Flows, supi: Supi, session: PduSessionId) -> bool {
        let phone = now.phones.get(&supi);
        let old = self.phones.get(&supi).or(phone);
        !rules_in(&self.rules, old, session).eq(rules_in(&now.rules, phone, session))
    }
}

fn rules_in<'a>(
    rules: &'a BTreeMap<u16, FlowRule>,
    phone: Option<&'a RulesOfSessions>,
    session: PduSessionId,
) -> impl Iterator<Item = &'a FlowRule> {
    let numbers = phone.and_then(|sessions| sessions.get(&session));
    let numbers = numbers.into_iter().flatten();
    numbers.filter_map(|number| rules.get(number))
}
