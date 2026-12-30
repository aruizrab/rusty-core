//! The table of phones: what each one is, and what the seed decided for it.
//!
//! `docs/datasets.md` describes the columns. Each format has the same rows.

use std::io;

use rusty_core_scenario::{FirstRenewal, Member, Scenario};

/// Version of the columns and of what they mean. What is in `values` follows the scenario format
/// and is not covered.
pub(super) const SCHEMA: u32 = 1;

/// The names of the columns.
pub(super) const COLUMNS: [&str; 6] = ["phone", "supi", "group", "profile", "preset", "values"];

/// What a phone has in each of the [`COLUMNS`]. The last one is JSON.
pub(super) type PhoneRow = [Option<String>; COLUMNS.len()];

pub(super) fn rows(scenario: &Scenario) -> impl Iterator<Item = io::Result<PhoneRow>> {
    scenario.members().map(|phone| row(scenario, phone))
}

fn row(scenario: &Scenario, phone: Member<'_>) -> io::Result<PhoneRow> {
    let mut values = phone.values;
    if let Some(contract) = &phone.contract {
        values.insert("contract", contract.to_string().into());
        let data = scenario.contracts.get(contract).and_then(|it| it.data);
        if let Some(data) = data.filter(|data| data.first_renewal == Some(FirstRenewal::Random))
            && let Some(time) = data.first_renewal_of(scenario.seed, phone.supi, contract)
        {
            let nanos = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
            values.insert("first_renewal", nanos.into());
        }
    }
    let values = Some(values).filter(|values| !values.is_empty());
    let values = values.map(|values| serde_json::to_string(&values));
    Ok([
        Some(phone.name.to_string()),
        Some(phone.supi.to_string()),
        phone.group.map(ToString::to_string),
        phone.profile.map(ToString::to_string),
        // There are no presets yet.
        None,
        values.transpose()?,
    ])
}
