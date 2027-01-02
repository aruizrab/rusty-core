//! Values by slice, such as rates.

use std::fmt;
use std::marker::PhantomData;

use rusty_core_types::Snssai;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::{File, Problems};
use crate::spanned::Spanned;

/// What is written for each slice, as often as it is written.
#[derive(Clone)]
pub(super) struct BySlice<T>(pub(super) Vec<(Spanned<Snssai>, Spanned<T>)>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for BySlice<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for Entries<T> {
            type Value = BySlice<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("something for each slice, such as {\"1\": {…}}")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut all = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    all.push(entry);
                }
                Ok(BySlice(all))
            }
        }

        deserializer.deserialize_map(Entries(PhantomData))
    }
}

impl File {
    /// Reports slices that the network does not have or that have more than one value. `key` is the key that
    /// has them, and `value` is what each slice has there.
    pub(super) fn check_by_slice<T>(
        &self,
        written: &Spanned<BySlice<T>>,
        (key, value): (&str, &str),
        problems: &mut Problems,
    ) {
        let BySlice(all) = &written.value;
        if all.is_empty() {
            let message = format!("`{key}` needs at least one slice");
            problems.add(written.referenced, message);
        }
        for (slice, _) in all {
            let mut known = self.network.slices.value.iter();
            if !known.any(|it| it.value == slice.value) {
                let message = format!("the network has no slice {}", slice.value);
                problems.add(slice.referenced, message);
            }
        }
        let slices = all.iter().map(|(slice, _)| (slice.referenced, slice.value));
        problems.repeats(slices.collect(), |slice, place| {
            format!("the {value} of slice {slice} is already {place}")
        });
    }
}
