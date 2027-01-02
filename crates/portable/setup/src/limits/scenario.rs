//! The limits that a scenario has without its steps.

use std::num::{NonZeroU32, NonZeroU64};

use rusty_core_codec::session::BitRate;
use rusty_core_limits::Busy;
use rusty_core_node::NodeId;
use rusty_core_scenario::{self as scenario, FaultInterface, Limited, Name, Scenario};
use rusty_core_types::{Gather as _, collections::BTreeMap};

use super::{CellLimits, FunctionLimits, LinkKind, LinkLimits, NetworkLimits, UserPlaneLimits};
use crate::{SetupError, simulation::gnb_node, user_plane::upf_node};

/// What holds for a gNB.
pub(crate) fn limits_of<'a>(scenario: &'a Scenario, gnb: &'a scenario::Gnb) -> &'a Limited {
    gnb.limits.as_ref().unwrap_or(&scenario.limits.all)
}

/// # Errors
///
/// If a name belongs to no node.
pub(crate) fn network_limits(
    scenario: &Scenario,
    find: impl Fn(&Name) -> Result<NodeId, SetupError>,
) -> Result<NetworkLimits, SetupError> {
    let gnbs = scenario.gnbs.values();
    let cells = gnbs.clone().filter_map(|gnb| {
        let cell = limits_of(scenario, gnb).cell;
        (cell != scenario::CellLimits::default()).then(|| (gnb_node(gnb.id), cell.into()))
    });
    let of_gnbs =
        gnbs.filter_map(|gnb| Some((gnb_node(gnb.id), links(&gnb.limits.as_ref()?.links))));
    let upfs = scenario.network.upfs.values().zip(0..);
    let upfs = upfs.filter_map(|(upf, number)| Some((upf_node(number), upf.limits.as_ref()?)));
    let of_pairs = upfs.clone().flat_map(|(upf, own)| {
        let gnbs = own.n3_to.iter();
        gnbs.filter_map(move |(gnb, &limits)| {
            let gnb = scenario.gnbs.get(gnb)?;
            Some(((gnb_node(gnb.id), upf), limits.into()))
        })
    });
    let functions = scenario.limits.functions.iter();
    let functions =
        functions.map(|(name, limits)| Ok::<_, SetupError>((find(name)?, limits.into())));
    Ok(NetworkLimits {
        cells: cells.gather(),
        links: links(&scenario.limits.all.links),
        of_gnbs: of_gnbs.gather(),
        of_pairs: of_pairs.gather(),
        of_upfs: upfs.map(|(upf, own)| (upf, links(&own.links))).gather(),
        functions: functions.collect::<Result<_, _>>()?,
        busy: NonZeroU32::new(scenario.limits.scale.parts()).map_or(Busy::ONCE, Busy::new),
    })
}

fn links(links: &BTreeMap<FaultInterface, scenario::LinkLimits>) -> BTreeMap<LinkKind, LinkLimits> {
    let links = links.iter();
    links
        .filter_map(|(&interface, &limits)| Some((LinkKind::of(interface)?, limits.into())))
        .gather()
}

impl From<scenario::CellLimits> for CellLimits {
    fn from(limits: scenario::CellLimits) -> Self {
        Self {
            downlink: limits.downlink.and_then(rate),
            uplink: limits.uplink.and_then(rate),
            delay: limits.delay.unwrap_or_default(),
            queue: limits.queue,
            phones: limits.phones,
        }
    }
}

impl From<scenario::LinkLimits> for LinkLimits {
    fn from(limits: scenario::LinkLimits) -> Self {
        Self {
            rate: limits.rate.and_then(rate),
            delay: limits.delay.unwrap_or_default(),
            queue: limits.queue,
        }
    }
}

impl From<&scenario::FunctionLimits> for FunctionLimits {
    fn from(limits: &scenario::FunctionLimits) -> Self {
        let packets = limits.user_plane;
        Self {
            at_once: limits.at_once.map_or(NonZeroU32::MAX, |count| {
                NonZeroU32::new(count).unwrap_or(NonZeroU32::MIN)
            }),
            time: limits.time.unwrap_or_default(),
            times: limits.times.iter().cloned().gather(),
            queue: limits.queue,
            user_plane: UserPlaneLimits {
                packets: packets.packets.and_then(NonZeroU64::new),
                rate: packets.rate.and_then(rate),
                queue: packets.queue,
            },
        }
    }
}

const fn rate(rate: BitRate) -> Option<NonZeroU64> {
    NonZeroU64::new(rate.get())
}
