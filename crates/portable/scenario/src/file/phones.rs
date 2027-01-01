//! The section `phones` as written.

use rusty_core_codec::stream::MAX_STREAMS;
use rusty_core_types::{Snssai, Supi, collections::BTreeMap};
use schemars::{JsonSchema, Schema};
use serde::Deserialize;
use serde_json::json;

use super::groups::{self, GroupFile};
use super::habits::{BehaviorFile, BehaviorsFile, HabitsFile, MAX_BEHAVIORS, MAX_PARTS, PartFile};
use super::profiles::{MixFile, ProfileFile, with_profile_keys};
use super::radio::{AreaFile, MobilityFile, Points, PositionFile};
use super::traffic::{StreamFile, TrafficFile};
use super::{
    MAX_REQUESTED_SLICES, Problems, SliceText, Time, Word, place, present, without_default,
};
use crate::{
    Authentication, Name, ProfileName, Subscription, faults::DATA_NETWORK, spanned::Spanned,
};

with_profile_keys! {
    /// A phone with a name of its own.
    #[derive(Clone, Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    #[schemars(rename = "PhoneFile", transform = one_contract)]
    pub(super) struct WrittenPhone {
        /// Permanent identity: "imsi-" and up to 15 digits that start with the
        /// PLMN of the network.
        #[schemars(with = "String", regex(pattern = r"^imsi-[0-9]{5,15}$"))]
        supi: Spanned<Supi>,
        /// Name of the gNB it connects to. Either this or `gnbs` is needed.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "Name", transform = without_default)]
        gnb: Option<Spanned<Name>>,
        /// Names of the gNBs that it can use, in place of `gnb`. It takes the one that it hears best. Several
        /// need `position`, `area` or `points`.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "Vec<Name>", length(min = 1), extend("uniqueItems" = true), transform = without_default)]
        gnbs: Option<Spanned<Vec<Spanned<Name>>>>,
        /// Where the phone stays, until a step sends it somewhere. If this, `area` and `points` are
        /// absent, it always hears its gNB. Needs the section `radio`.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "PositionFile", transform = without_default)]
        position: Option<Spanned<PositionFile>>,
        /// Where the phone stays at a random place or moves at random. Needs the section `radio`.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "AreaFile", transform = without_default)]
        area: Option<Spanned<AreaFile>>,
        /// The places that a phone with the model `path` passes. Needs the section `radio`.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "Vec<PositionFile>", length(min = 2), transform = without_default)]
        points: Option<Points>,
        /// Whether it can use two gNBs at once (TS 37.340 §4.1.3.3). It needs `position`, `area` or `points` and at
        /// least two gNBs. `radio.second_gnb` says when it does.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "bool", extend("default" = false))]
        two_gnbs: Option<Spanned<bool>>,
        /// The profile of the phone, from the section `profiles`, or a preset. Without this key, it can
        /// have the keys of a profile itself.
        #[serde(default, deserialize_with = "present")]
        #[schemars(with = "ProfileName", transform = without_default)]
        profile: Option<Spanned<ProfileName>>,
    }
}

/// The schema takes only a name for the contract, because one phone can't have a mix.
fn one_contract(schema: &mut Schema) {
    let contract = schema.pointer_mut("/properties/contract");
    if let Some(contract) = contract {
        *contract = json!({
            "$ref": "#/$defs/Name",
            "description": "The contract of the phone, from the section `contracts`, which says what the network lets it do. \
                            Does not go with `slice`. If absent, it has the usual rates.",
        });
    }
}

/// A phone that does nothing by itself and is nowhere.
#[derive(Clone)]
pub(super) struct PhoneFile {
    pub(super) supi: Spanned<Supi>,
    pub(super) gnb: Spanned<Name>,
    pub(super) subscription: Subscription,
    pub(super) requested_slices: Option<Spanned<Vec<Spanned<Snssai>>>>,
    pub(super) authentication: Authentication,
}

/// What a phone of the file is to the rest of it.
enum Kind {
    Plain(PhoneFile),
    /// Any other one is like a group with one phone, which keeps its name.
    Group(Box<GroupFile>),
}

impl WrittenPhone {
    fn into_kind(self, problems: &mut Problems) -> Option<Kind> {
        let has_one_gnb = self.gnb.is_some();
        let gnbs = match (self.gnb, self.gnbs) {
            (Some(gnb), None) => {
                let is_plain = self.position.is_none()
                    && self.area.is_none()
                    && self.points.is_none()
                    && self.two_gnbs.is_none()
                    && self.profile.is_none()
                    && self.slice.is_none()
                    && self.open_session_after.is_none()
                    && self.traffic.is_none()
                    && self.behaviors.is_none()
                    && self.habits.is_none()
                    && self.early_or_late.is_none()
                    && self.server.is_none()
                    && self.contract.is_none()
                    && self.mobility.is_none();
                if is_plain {
                    return Some(Kind::Plain(PhoneFile {
                        supi: self.supi,
                        gnb,
                        subscription: self.subscription.map_or_default(|it| it.value.0),
                        requested_slices: self.requested_slices,
                        authentication: self.authentication.map_or_default(|it| it.value.0),
                    }));
                }
                Spanned::new(vec![gnb.clone()], gnb.referenced)
            }
            (None, Some(gnbs)) => gnbs,
            (Some(_), Some(gnbs)) => {
                let message = "`gnb` and `gnbs` exclude each other".to_owned();
                problems.add(gnbs.referenced, message);
                return None;
            }
            (None, None) => {
                let message = "this phone needs the key `gnb` or `gnbs`".to_owned();
                problems.add(self.supi.referenced, message);
                return None;
            }
        };
        let places = [
            ("position", place(self.position.as_ref())),
            ("area", place(self.area.as_ref())),
            ("points", place(self.points.as_ref())),
        ];
        let mut places = places.into_iter().filter_map(|(key, at)| Some((key, at?)));
        if let (Some((one, _)), Some((other, at))) = (places.next(), places.next()) {
            problems.add(at, format!("`{one}` and `{other}` exclude each other"));
            return None;
        }
        let area = self
            .position
            .as_ref()
            .map(|position| Spanned::new(AreaFile::point(position.value), position.referenced));
        let own = ProfileFile {
            subscription: self.subscription,
            authentication: self.authentication,
            slice: self.slice,
            requested_slices: self.requested_slices,
            open_session_after: self.open_session_after,
            traffic: self.traffic,
            behaviors: self.behaviors,
            habits: self.habits,
            early_or_late: self.early_or_late,
            server: self.server,
            contract: self.contract,
            mobility: self.mobility,
            ..ProfileFile::default()
        };
        Some(Kind::Group(Box::new(GroupFile::listed(groups::Listed {
            supi: self.supi,
            gnbs,
            has_one_gnb,
            has_position: area.is_some(),
            area: area.or(self.area),
            points: self.points,
            two_gnbs: self.two_gnbs,
            profile: self.profile,
            own,
        }))))
    }
}

/// Sorts the phones of a file. Those that are like groups go to `groups`.
pub(super) fn sort(
    written: BTreeMap<Name, WrittenPhone>,
    groups: &mut BTreeMap<Name, GroupFile>,
    problems: &mut Problems,
) -> BTreeMap<Name, PhoneFile> {
    let mut plain = BTreeMap::new();
    for (name, phone) in written {
        match phone.into_kind(problems) {
            Some(Kind::Plain(phone)) => {
                plain.insert(name, phone);
            }
            Some(Kind::Group(phone)) => {
                if let Some(group) = groups.get(&name) {
                    let message = format!("this group and something else are both called {name}");
                    problems.add(group.count.referenced, message);
                } else {
                    groups.insert(name, *phone);
                }
            }
            None => {}
        }
    }
    plain
}
