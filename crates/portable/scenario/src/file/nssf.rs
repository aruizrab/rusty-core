//! The NSSF as written, and the times when a slice is not there.

use std::collections::BTreeSet;
use std::time::Duration;

use rusty_core_types::{Snssai, Tac};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Spanned;

use super::{File, Problems, SliceText, Time, present, without_default};
use crate::{Nssf, Outage};

/// The function that tells the core which slices a phone gets.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Nssf")]
pub(super) struct NssfFile {
    /// When slices are not there.
    #[serde(default)]
    outages: Vec<OutageFile>,
}

/// A time during which a slice is not there.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Outage")]
struct OutageFile {
    /// The slice, one of the network.
    #[schemars(with = "SliceText")]
    slice: Spanned<Snssai>,
    /// When it goes away, as time since the start of the run.
    #[schemars(with = "Time")]
    from: Spanned<Time>,
    /// When it comes back. Never if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    until: Option<Spanned<Time>>,
    /// The tracking areas where it goes away. Everywhere if absent.
    #[serde(default, deserialize_with = "present")]
    #[schemars(
        with = "Vec<TacText>",
        length(min = 1),
        extend("uniqueItems" = true),
        transform = without_default
    )]
    tracking_areas: Option<Spanned<Vec<Spanned<Tac>>>>,
}

/// Tracking area code: six hexadecimal digits.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only describes the text of a code in the schema")]
struct TacText(#[schemars(regex(pattern = r"^[0-9A-Fa-f]{6}$"))] String);

impl OutageFile {
    /// Whether both take the same slice away in the same place at the same time.
    fn collides_with(&self, other: &Self) -> bool {
        let end = |outage: &Self| {
            let until = outage.until.as_ref();
            until.map_or(Duration::MAX, |until| until.value.0)
        };
        let areas = |outage: &Self| {
            let areas = outage.tracking_areas.as_ref();
            areas.map(|areas| {
                areas
                    .value
                    .iter()
                    .map(|it| it.value)
                    .collect::<BTreeSet<_>>()
            })
        };
        let meets = match (areas(self), areas(other)) {
            (Some(own), Some(others)) => !own.is_disjoint(&others),
            _ => true,
        };
        self.slice.value == other.slice.value
            && meets
            && self.from.value.0 < end(other)
            && other.from.value.0 < end(self)
    }

    fn into_outage(self) -> Outage {
        let areas = self.tracking_areas.map(|areas| {
            let areas = areas.value.into_iter().map(|area| area.value);
            areas.collect()
        });
        Outage {
            slice: self.slice.value,
            from: self.from.value.0,
            until: self.until.map(|until| until.value.0),
            tracking_areas: areas,
        }
    }
}

impl NssfFile {
    pub(super) fn into_nssf(self) -> Nssf {
        let outages = self.outages.into_iter();
        let mut outages: Vec<_> = outages.map(OutageFile::into_outage).collect();
        // The order in the file means nothing.
        outages.sort();
        Nssf { outages }
    }
}

impl File {
    pub(super) fn check_nssf(&self, problems: &mut Problems) {
        let Some(nssf) = &self.network.nssf else {
            return;
        };
        for (number, outage) in nssf.outages.iter().enumerate() {
            let slice = outage.slice.value;
            self.check_slice(&outage.slice, problems);
            self.check_times(&outage.from, outage.until.as_ref(), "outage", problems);
            self.check_areas(outage, problems);
            let mut earlier = nssf.outages.iter().take(number);
            if let Some(other) = earlier.find(|other| other.collides_with(outage)) {
                let line = other.slice.referenced.line();
                let message = format!(
                    "slice {slice} is already away then, because of the outage on line {line}"
                );
                problems.add(outage.slice.referenced, message);
            }
        }
    }

    /// The slice has to be one of the network.
    pub(super) fn check_slice(&self, slice: &Spanned<Snssai>, problems: &mut Problems) {
        let mut slices = self.network.slices.value.iter();
        if !slices.any(|known| known.value == slice.value) {
            let message = format!("the network has no slice {}", slice.value);
            problems.add(slice.referenced, message);
        }
    }

    /// `what` starts and ends during the run, if it ends.
    pub(super) fn check_times(
        &self,
        from: &Spanned<Time>,
        until: Option<&Spanned<Time>>,
        what: &str,
        problems: &mut Problems,
    ) {
        let start = from.value.0;
        let stop = self.stop.at.0;
        if start >= stop {
            let message = format!("this {what} never happens, because the run stops first");
            problems.add(from.referenced, message);
        }
        if let Some(until) = until {
            if until.value.0 <= start {
                let message = "`until` has to be later than `from`".to_owned();
                problems.add(until.referenced, message);
            } else if until.value.0 >= stop {
                let message = "the run stops first, so leave out the key `until`".to_owned();
                problems.add(until.referenced, message);
            }
        }
    }

    fn check_areas(&self, outage: &OutageFile, problems: &mut Problems) {
        let Some(areas) = &outage.tracking_areas else {
            return;
        };
        if areas.value.is_empty() {
            let message = "for all areas, leave out the key `tracking_areas`".to_owned();
            problems.add(areas.referenced, message);
        }
        for area in &areas.value {
            let mut gnbs = self.gnbs.values();
            if !gnbs.any(|gnb| gnb.tracking_area.value == area.value) {
                let message = format!("no gNB is in tracking area {}", area.value);
                problems.add(area.referenced, message);
            }
        }
        let each = areas.value.iter();
        problems.repeats(
            each.map(|area| (area.referenced, area.value)).collect(),
            |area, place| format!("tracking area {area} is already {place}"),
        );
    }
}
