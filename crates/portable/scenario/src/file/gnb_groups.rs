//! The section `gnb_groups` as written.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use rusty_core_types::{Gather as _, GnbId, Tac};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_saphyr::Location;

use super::limits::GnbLimitsFile;
use super::radio::{FIRST_CHANNEL, FURTHEST, LAST_CHANNEL, PositionFile};
use super::{File, GnbFile, Problems, Time, Word, no_gnb, present, without_default, yes};
use crate::{GnbGroup, Name, RadioProtection, spanned::Spanned};

/// The most gNBs that all groups can have together. This is our choice: there are 1008 physical cell
/// identities (TS 38.331 §6.3.2), and phones measure every gNB that they can use.
const MAX_GNBS: u32 = 1000;

pub(super) type GnbGroups = BTreeMap<Name, GnbGroupFile>;

/// gNBs that are alike. They are called like the group, followed by a hyphen and their number from
/// 1. Wherever `gnbs` lists names, that of a group stands for all of its gNBs.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "GnbGroup")]
pub(super) struct GnbGroupFile {
    /// How many gNBs the group has. All groups together have at most 1000.
    #[schemars(with = "u32", range(min = 1, max = MAX_GNBS))]
    pub(super) count: Spanned<u32>,
    /// gNB ID of the first one, such as "000101/24". Each other one is one higher than the one
    /// before.
    #[schemars(
        with = "String",
        regex(pattern = r"^[0-9A-Fa-f]{6,8}/(2[2-9]|3[0-2])$")
    )]
    first_id: Spanned<GnbId>,
    /// Tracking area code of all their cells: six hexadecimal digits.
    #[schemars(with = "String", regex(pattern = r"^[0-9A-Fa-f]{6}$"))]
    tracking_area: Spanned<Tac>,
    /// As for a single gNB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    inactivity_timer: Option<Spanned<Time>>,
    /// As for a single gNB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Time", transform = without_default)]
    rest_after: Option<Spanned<Time>>,
    /// As for a single gNB, for each of them. The name of the group itself stands for all others in it.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Vec<Name>", extend("uniqueItems" = true), transform = without_default)]
    pub(super) xn: Option<Spanned<Vec<Spanned<Name>>>>,
    /// Where their antennas are. Needed with the section `radio`, and only possible then.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "GridFile", transform = without_default)]
    grid: Option<Spanned<GridFile>>,
    /// As for a single gNB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u8", range(min = 10, max = 150), transform = without_default)]
    height: Option<Spanned<u8>>,
    /// As for a single gNB.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u32", range(min = FIRST_CHANNEL, max = LAST_CHANNEL), transform = without_default)]
    channel: Option<Spanned<u32>>,
    /// As for a single gNB, for each of them.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "GnbLimitsFile", transform = without_default)]
    limits: Option<GnbLimitsFile>,
    /// As for a single gNB.
    #[serde(default)]
    #[schemars(with = "Vec<RadioProtection>", extend("uniqueItems" = true))]
    cannot_protect: Vec<Spanned<Word<RadioProtection>>>,
    /// As for a single gNB.
    #[serde(default = "yes")]
    on_at_start: bool,
}

/// Places in rows. The first row goes from the first gNB to the east, and each other one is north of
/// the one before.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "Grid")]
struct GridFile {
    /// Where the first gNB is.
    from: PositionFile,
    /// How far each one is from the next, to the east and to the north, in whole meters.
    #[schemars(range(min = 1, max = 2 * FURTHEST))]
    spacing: u32,
    /// How many are in each row.
    #[schemars(range(min = 1, max = MAX_GNBS))]
    columns: u32,
}

impl GridFile {
    /// Where the gNB with this number is, from 0. `None` if that is too far away.
    fn position(self, index: u32) -> Option<PositionFile> {
        let steps = [index.checked_rem(self.columns)?, index / self.columns];
        let [east, north] = steps.map(|steps| i32::try_from(steps.checked_mul(self.spacing)?).ok());
        self.from.plus(east?, north?)
    }
}

impl GnbGroupFile {
    fn id(&self, index: u32) -> Option<GnbId> {
        let first = self.first_id.value;
        GnbId::new(first.value().checked_add(index)?, first.bits()).ok()
    }

    pub(super) fn into_group(self) -> GnbGroup {
        GnbGroup {
            first_id: self.first_id.value,
            count: self.count.value,
        }
    }

    /// The gNB with this number, from 0, and this name. Nothing if it cannot exist.
    fn gnb(&self, index: u32, name: &Name) -> Option<GnbFile> {
        let position = match &self.grid {
            Some(grid) => Some(Spanned::new(grid.value.position(index)?, grid.referenced)),
            None => None,
        };
        let xn = self.xn.as_ref().map(|xn| {
            let others = xn.value.iter().filter(|other| other.value != *name);
            Spanned::new(others.cloned().collect(), xn.referenced)
        });
        Some(GnbFile {
            id: Spanned::new(self.id(index)?, self.first_id.referenced),
            tracking_area: self.tracking_area.clone(),
            inactivity_timer: self.inactivity_timer.clone(),
            rest_after: self.rest_after.clone(),
            xn,
            position,
            height: self.height.clone(),
            channel: self.channel.clone(),
            limits: self.limits.clone(),
            cannot_protect: self.cannot_protect.clone(),
            on_at_start: self.on_at_start,
        })
    }

    /// Reports what makes gNBs impossible, whatever else is in the file.
    fn check(&self, name: &Name, has_radio: bool, problems: &mut Problems) {
        // Every gNB gets a copy of this list, so it has to be short before that.
        problems.repeated_protection(&self.cannot_protect);
        let count = &self.count;
        let last = match count.value.checked_sub(1) {
            Some(last) if last < MAX_GNBS => last,
            Some(_) => {
                // This is reported for all groups together.
                return;
            }
            None => {
                let message = "a group needs at least one gNB".to_owned();
                problems.add(count.referenced, message);
                return;
            }
        };
        if name.of_member(last).as_str().len() > Name::MAX_LENGTH {
            let message = format!(
                "the names of these gNBs would have more than {} characters, so the group needs a \
                 shorter one",
                Name::MAX_LENGTH
            );
            problems.add(count.referenced, message);
        }
        if self.id(last).is_none() {
            let message = format!(
                "there are too few gNB IDs of {} bits after this one for all gNBs",
                self.first_id.value.bits()
            );
            problems.add(self.first_id.referenced, message);
        }
        match &self.grid {
            None if has_radio => {
                let message = "with the section `radio`, every group of gNBs needs the key `grid`";
                problems.add(self.first_id.referenced, message.to_owned());
            }
            Some(grid) if !has_radio => {
                let message = "`grid` needs the section `radio`".to_owned();
                problems.add(grid.referenced, message);
            }
            Some(grid) => grid.value.check(grid.referenced, last, problems),
            None => {}
        }
    }
}

impl GridFile {
    fn check(self, at: Location, last: u32, problems: &mut Problems) {
        for (key, value, most) in [
            ("spacing", self.spacing, 2 * FURTHEST.unsigned_abs()),
            ("columns", self.columns, MAX_GNBS),
        ] {
            if value == 0 {
                problems.add(at, format!("`{key}` has to be more than zero"));
                return;
            }
            if value > most {
                problems.add(at, format!("`{key}` can be at most {most}"));
                return;
            }
        }
        // The furthest are the last ones of the first and of the last row.
        let corners = [0, last.min(self.columns - 1), last];
        if corners.iter().any(|index| self.position(*index).is_none()) {
            let message =
                format!("some of these gNBs are more than {FURTHEST} meters from the origin");
            problems.add(at, message);
        }
    }
}

impl File {
    /// Puts all gNBs of groups next to the others, and into the lists that name their group. So
    /// nothing after this needs to know about groups, except for whom a step is.
    ///
    /// Returns what is wrong with them. It is an error only if they cannot be, because whatever names their
    /// gNBs would seem to be wrong too.
    pub(super) fn unfold_gnbs(&mut self) -> Result<Problems, Vec<super::Problem>> {
        if self.gnb_groups.is_empty() {
            return Ok(Problems::default());
        }
        let mut problems = Problems::default();
        for (name, group) in &self.gnb_groups {
            group.check(name, self.radio.is_some(), &mut problems);
        }
        let mut counts: Vec<_> = self.gnb_groups.values().map(|it| &it.count).collect();
        counts.sort_by_key(|count| (count.referenced.line(), count.referenced.column()));
        let mut total = 0_u32;
        for count in counts {
            let before = total;
            total = total.saturating_add(count.value);
            if before <= MAX_GNBS && total > MAX_GNBS {
                let message = format!("all groups together have at most {MAX_GNBS} gNBs");
                problems.add(count.referenced, message);
            }
        }
        problems.into_result()?;

        let mut problems = Problems::default();
        let groups = &self.gnb_groups;
        let mut lists: Vec<_> = groups.values().map(|group| group.xn.clone()).collect();
        for xn in lists.iter_mut().flatten() {
            self.keep_possible(&mut xn.value, &mut problems);
            unfold(&mut xn.value, groups, &mut problems);
        }
        for gnb in self.gnbs.values_mut() {
            if let Some(xn) = &mut gnb.xn {
                unfold(&mut xn.value, groups, &mut problems);
            }
        }
        for group in self.groups.values_mut().filter(|it| !it.has_one_gnb) {
            unfold(&mut group.gnbs.value, groups, &mut problems);
        }
        for upf in self
            .network
            .upfs
            .iter_mut()
            .flat_map(|it| it.value.values_mut())
        {
            if let Some(gnbs) = upf.value.gnbs_mut() {
                unfold(gnbs, groups, &mut problems);
            }
        }
        for (group, xn) in self.gnb_groups.values_mut().zip(lists) {
            group.xn = xn;
        }
        self.add_gnbs(&mut problems);
        Ok(problems)
    }

    /// Reports and removes names in this list that are there before or that no gNB has. Every gNB of a group
    /// gets a copy of the list, so it has to be short before that.
    fn keep_possible(&self, list: &mut Vec<Spanned<Name>>, problems: &mut Problems) {
        let names = list.iter().map(|it| (it.referenced, &it.value));
        problems.repeats(names.collect(), |name, place| {
            format!("{name} is already {place}")
        });
        let mut seen = BTreeSet::new();
        list.retain(|name| {
            let is_new = seen.insert(name.value.clone());
            let is_known = self.gnbs.contains_key(&name.value)
                || self.gnb_groups.contains_key(&name.value)
                || self.gnb_group_of(&name.value).is_some();
            if is_new && !is_known {
                problems.add(name.referenced, self.no_gnb(&name.value));
            }
            is_new && is_known
        });
    }

    fn add_gnbs(&mut self, problems: &mut Problems) {
        let ids = self.gnbs.values();
        let mut ids: BTreeMap<_, _> = ids.map(|gnb| (gnb.id.value, gnb.id.referenced)).gather();
        for (name, group) in &self.gnb_groups {
            let gnbs = (0..group.count.value).filter_map(|index| {
                let name = name.of_member(index);
                let gnb = group.gnb(index, &name)?;
                Some((name, gnb))
            });
            let at = group.first_id.referenced;
            let mut why_not = None;
            for (name, gnb) in gnbs {
                let id = gnb.id.value;
                if let Some(other) = ids.insert(id, at) {
                    let place = problems.place(other);
                    why_not.get_or_insert(format!("gNB ID {id} of {name} is already used {place}"));
                }
                match self.gnbs.entry(name) {
                    Entry::Vacant(free) => {
                        free.insert(gnb);
                    }
                    Entry::Occupied(taken) => {
                        let place = problems.place(taken.get().id.referenced);
                        why_not.get_or_insert(format!(
                            "this group has a gNB called {}, like the one {place}",
                            taken.key()
                        ));
                    }
                }
            }
            if let Some(message) = why_not {
                problems.add(at, message);
            }
        }
    }

    /// Puts the gNBs of groups into the lists of these groups of phones, which are new.
    pub(super) fn unfold_lists<'a>(
        &self,
        groups: impl IntoIterator<Item = &'a mut super::GroupFile>,
        problems: &mut Problems,
    ) {
        for group in groups.into_iter().filter(|it| !it.has_one_gnb) {
            unfold(&mut group.gnbs.value, &self.gnb_groups, problems);
        }
    }

    /// The name of the group that has a gNB with this name.
    pub(super) fn gnb_group_of(&self, gnb: &Name) -> Option<Name> {
        let (name, number) = gnb.as_phone_of_group()?;
        let group = self.gnb_groups.get(&name)?;
        (number > 0 && number <= group.count.value).then_some(name)
    }

    /// These gNBs, with all of each group.
    pub(super) fn with_gnbs_of_groups<'a>(&'a self, names: &[&'a Name]) -> Vec<&'a Name> {
        let groups = |name: &Name| self.gnb_groups.get(name);
        if names.iter().all(|name| groups(name).is_none()) {
            return names.to_vec();
        }
        let is_wanted = |name: &Name| {
            let group = self.gnb_group_of(name);
            names
                .iter()
                .any(|it| *it == name || Some(*it) == group.as_ref())
        };
        self.gnbs.keys().filter(|name| is_wanted(name)).collect()
    }

    /// Why there is no single gNB with this name.
    pub(super) fn no_gnb(&self, name: &Name) -> String {
        if self.gnb_groups.contains_key(name) {
            return format!("{name} is a group of gNBs, so write one of them, such as {name}-1");
        }
        no_gnb(name)
    }
}

/// How many gNBs these names stand for.
pub(super) fn count<'a>(
    names: impl IntoIterator<Item = &'a Name>,
    groups: &BTreeMap<Name, u32>,
) -> usize {
    let count = |name| groups.get(name).map_or(1, |count| *count as usize);
    (names.into_iter().map(count)).fold(0, usize::saturating_add)
}

/// Replaces the names of groups by those of their gNBs.
fn unfold(list: &mut Vec<Spanned<Name>>, groups: &GnbGroups, problems: &mut Problems) {
    if list.iter().all(|name| !groups.contains_key(&name.value)) {
        return;
    }
    let mut taken = BTreeMap::new();
    for name in std::mem::take(list) {
        let at = name.referenced;
        let members = match groups.get(&name.value) {
            Some(group) => (0..group.count.value)
                .map(|index| name.value.of_member(index))
                .collect(),
            None => vec![name.value.clone()],
        };
        let mut again = None;
        for member in members {
            match taken.entry(member.clone()) {
                Entry::Vacant(free) => {
                    free.insert(at);
                    list.push(Spanned::new(member, at));
                }
                Entry::Occupied(taken) => {
                    again.get_or_insert((member, *taken.get()));
                }
            }
        }
        if let Some((member, first)) = again {
            let place = problems.place(first);
            problems.add(at, format!("{member} is already {place}"));
        }
    }
}
