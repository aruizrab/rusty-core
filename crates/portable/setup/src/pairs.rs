//! Saves a map as a list of pairs, because JSON has no keys with several parts.

use rusty_core_types::{Gather as _, collections::BTreeMap};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub(crate) fn serialize<K: Serialize, V: Serialize, S: Serializer>(
    map: &BTreeMap<K, V>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(map)
}

pub(crate) fn deserialize<'de, K, V, D>(deserializer: D) -> Result<BTreeMap<K, V>, D::Error>
where
    K: Deserialize<'de> + Ord + Clone,
    V: Deserialize<'de>,
    D: Deserializer<'de>,
{
    let pairs = Vec::deserialize(deserializer)?;
    Ok(pairs.into_iter().gather())
}
