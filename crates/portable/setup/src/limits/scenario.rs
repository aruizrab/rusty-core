//! The limits that a scenario has without its steps.

use std::{collections::BTreeMap, num::NonZeroU64};

use rusty_core_codec::session::BitRate;
use rusty_core_scenario::{self as scenario, FaultInterface, Limited, Scenario};

use super::{CellLimits, LinkKind, LinkLimits, NetworkLimits};
use crate::simulation::gnb_node;

/// What holds for a gNB.
pub(crate) fn limits_of<'a>(scenario: &'a Scenario, gnb: &'a scenario::Gnb) -> &'a Limited {
    gnb.limits.as_ref().unwrap_or(&scenario.limits.all)
}

pub(crate) fn network_limits(scenario: &Scenario) -> NetworkLimits {
    let gnbs = scenario.gnbs.values();
    let cells = gnbs.clone().filter_map(|gnb| {
        let cell = limits_of(scenario, gnb).cell;
        (cell != scenario::CellLimits::default()).then(|| (gnb_node(gnb.id), cell.into()))
    });
    let of_gnbs =
        gnbs.filter_map(|gnb| Some((gnb_node(gnb.id), links(&gnb.limits.as_ref()?.links))));
    NetworkLimits {
        cells: cells.collect(),
        links: links(&scenario.limits.all.links),
        of_gnbs: of_gnbs.collect(),
    }
}

fn links(links: &BTreeMap<FaultInterface, scenario::LinkLimits>) -> BTreeMap<LinkKind, LinkLimits> {
    let links = links.iter();
    links
        .filter_map(|(&interface, &limits)| Some((LinkKind::of(interface)?, limits.into())))
        .collect()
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

const fn rate(rate: BitRate) -> Option<NonZeroU64> {
    NonZeroU64::new(rate.get())
}
