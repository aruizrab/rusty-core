//! The key `nsacf` of a network as written: how many may use each slice.

use std::num::NonZeroU32;

use schemars::JsonSchema;
use serde::Deserialize;

use super::by_slice::BySlice;
use super::{File, Problems, SliceText, present, without_default};
use crate::{Nsacf, SliceLimits, spanned::Spanned};

/// The function that counts who uses a slice, and lets nobody in once it is full.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Nsacf")]
pub(super) struct NsacfFile {
    /// The slices that can be full.
    #[schemars(with = "crate::file::SchemaMap<SliceText, SliceLimitsFile>", extend("minProperties" = 1))]
    slices: Spanned<BySlice<SliceLimitsFile>>,
}

/// How many may use a slice at the same time. At least one of both is needed.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "SliceLimits", extend("minProperties" = 1))]
struct SliceLimitsFile {
    /// Phones that are registered in it. Any number if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    phones: Option<NonZeroU32>,
    /// Data sessions. Any number if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = 1), transform = without_default)]
    sessions: Option<NonZeroU32>,
}

impl NsacfFile {
    pub(super) fn into_nsacf(self) -> Nsacf {
        let mut slices = Vec::new();
        for (slice, limits) in self.slices.value.0 {
            let SliceLimitsFile { phones, sessions } = limits.value;
            // Their order in the file means nothing.
            let place = slices.partition_point(|(other, _)| *other < slice.value);
            slices.insert(place, (slice.value, SliceLimits { phones, sessions }));
        }
        Nsacf { slices }
    }
}

impl File {
    pub(super) fn check_admission(&self, problems: &mut Problems) {
        let Some(nsacf) = &self.network.nsacf else {
            return;
        };
        self.check_by_slice(&nsacf.slices, ("slices", "limit"), problems);
        for (slice, limits) in &nsacf.slices.value.0 {
            if limits.value.phones.is_none() && limits.value.sessions.is_none() {
                let message = format!(
                    "the limit of slice {} needs `phones`, `sessions` or both",
                    slice.value
                );
                problems.add(limits.referenced, message);
            }
        }
    }
    /// Says which phones never get a slice, because phones are counted in their default one and they ask for none that
    /// they can get (TS 24.501 §5.5.1.2.4).
    pub(super) fn admission_hints(&self, hints: &mut Problems) {
        let Some(nsacf) = &self.network.nsacf else {
            return;
        };
        let first = self.network.slices.value.first().map(|slice| slice.value);
        let slices = self.slices_of_network();
        let phones = self.phones.values();
        let phones = phones
            .filter(|phone| {
                let mut wanted = phone.requested_slices.iter().flat_map(|it| &it.value);
                !wanted.any(|slice| slices.contains(&slice.value))
            })
            .map(|phone| (phone.supi.referenced, first));
        let groups = self.groups.values();
        let portions = groups.flat_map(|group| group.portions(&self.profiles));
        let portions = portions
            .filter(|portion| {
                let has = |slice| match portion.only_slice() {
                    Some(only) => only == slice,
                    None => slices.contains(&slice),
                };
                !portion.requested_slices().any(has)
            })
            .map(|portion| (portion.at, portion.only_slice().or(first)));
        for (at, slice) in phones.chain(portions) {
            let limits = nsacf.slices.value.0.iter();
            let mut counted = limits.filter(|(_, limits)| limits.value.phones.is_some());
            if let Some((slice, _)) = counted.find(|(counted, _)| Some(counted.value) == slice) {
                let slice = slice.value;
                let message = format!(
                    "the default slice {slice} has a limit for phones, so only those that ask for it get it: add \
                     `requested_slices: [\"{slice}\"]`, or the core rejects these"
                );
                hints.add(at, message);
            }
        }
    }
}
