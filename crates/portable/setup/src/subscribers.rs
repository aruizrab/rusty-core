use std::collections::{BTreeMap, BTreeSet};
use std::slice;
use std::time::Duration;

use rusty_core_chf::{Terms, WhenEmpty};
use rusty_core_codec::session::Ambr;
use rusty_core_pcf::{Allowance, Change, Limit, Then};
use rusty_core_scenario::{
    self as scenario, Contract, IncludedData, Phone, Rates, Scenario, ServedAreas, Subscription,
};
use rusty_core_types::{Plmn, ServiceArea, Supi, Tac, Tai};
use rusty_core_udm::{
    Authentication, InvalidSlices, Method, SequenceNumber, SubscribedSlices, Subscriber,
};

use crate::{
    keys::{SimKeys, wrong_k},
    user_plane::{SESSION_LIMIT, data_networks},
};

/// The most that all sessions of a phone may use together, after its subscription: 1 Gbit/s each way.
/// Our choice, more than what its session may use.
pub(crate) const PHONE_LIMIT: Ambr = {
    let (uplink, downlink) = Contract::USUAL_PHONE_RATE;
    Ambr { downlink, uplink }
};

/// The subscribers that the core of this scenario knows.
///
/// A phone may use its only slice, or else all slices of the network. The first one in
/// [`Network::slices`](rusty_core_scenario::Network::slices) is then its default.
/// In each, it may open IPv4 sessions with the only data network.
///
/// # Errors
///
/// If the network's slices do not fit in a subscription. That cannot happen to a
/// scenario that comes unchanged from [`Scenario::parse`].
pub fn subscribers(scenario: &Scenario) -> Result<BTreeMap<Supi, Subscriber>, InvalidSlices> {
    let mut known = BTreeMap::new();
    let usual = Contract::default();
    for phone in scenario.every_phone().into_values() {
        let Some(authentication) = authentication(scenario.seed, &phone) else {
            continue;
        };
        let only = phone.slice.as_ref().map(slice::from_ref);
        let slices = only.unwrap_or(&scenario.network.slices);
        let (default, other) = slices.split_at(slices.len().min(1));
        // What the subscription leaves out is up to the SMF.
        let contract = phone.contract.as_ref();
        let contract = contract.and_then(|name| scenario.contracts.get(name));
        let contract = contract.unwrap_or(&usual);
        let session_limit = Some(contract.session_rate).filter(|rate| *rate != Rates::default());
        let session_limit = session_limit.map(|rate| limit(rate, SESSION_LIMIT));
        let subscriber = Subscriber {
            authentication,
            slices: SubscribedSlices::new(default, other)?,
            ue_ambr: Some(limit(contract.phone_rate, PHONE_LIMIT)),
            data_networks: data_networks(slices, session_limit),
            service_area: contract
                .areas
                .as_ref()
                .map(|areas| Box::new(service_area(areas, scenario.network.plmn))),
        };
        known.insert(phone.supi, subscriber);
    }
    Ok(known)
}

/// How the core says where a phone is served.
fn service_area(areas: &ServedAreas, plmn: Plmn) -> ServiceArea {
    let of_network = |areas: &BTreeSet<Tac>| areas.iter().map(|&tac| Tai { plmn, tac }).collect();
    match areas {
        ServedAreas::NotServedIn(areas) => ServiceArea::NotIn(of_network(areas)),
        ServedAreas::ServedOnlyIn(areas) => ServiceArea::OnlyIn(of_network(areas)),
    }
}

/// The phones whose contracts include data, with that and with when its first new period begins.
fn with_data(scenario: &Scenario) -> impl Iterator<Item = (Supi, IncludedData, Option<Duration>)> {
    let contracts = scenario.contracts.values();
    let has_data = contracts.filter(|contract| contract.data.is_some()).count() > 0;
    let phones = has_data.then(|| scenario.members()).into_iter().flatten();
    phones.filter_map(|phone| {
        let name = phone.contract?;
        let data = scenario.contracts.get(&name)?.data?;
        let first_renewal = data.first_renewal_of(scenario.seed, phone.supi, &name);
        Some((phone.supi, data, first_renewal))
    })
}

/// How much data the contracts of the phones include, for those that do not pay for more.
pub(crate) fn allowances(scenario: &Scenario) -> Vec<(Supi, Allowance)> {
    let phones = with_data(scenario).filter_map(|(supi, data, first_renewal)| {
        let allowance = Allowance {
            included: data.included,
            used_before: data.used_before,
            renews_every: data.renews_every,
            first_renewal,
            then: match data.then {
                scenario::Then::Stop => Then::Stop,
                scenario::Then::SlowDown {
                    session_rate,
                    phone_rate,
                } => Then::SlowDown {
                    session: Change {
                        uplink: session_rate.uplink,
                        downlink: session_rate.downlink,
                        five_qi: None,
                    },
                    phone: Limit {
                        uplink: phone_rate.uplink,
                        downlink: phone_rate.downlink,
                    },
                },
                scenario::Then::Pay { .. } => return None,
            },
        };
        Some((supi, allowance))
    });
    phones.collect()
}

/// What the phones that pay for data have to pay.
pub(crate) fn paying(scenario: &Scenario) -> BTreeMap<Supi, Terms> {
    let phones = with_data(scenario).filter_map(|(supi, data, first_renewal)| {
        let scenario::Then::Pay {
            price,
            per,
            balance,
            when_empty,
        } = data.then
        else {
            return None;
        };
        let terms = Terms {
            included: data.included,
            used_before: data.used_before,
            renews_every: data.renews_every,
            first_renewal,
            price,
            per,
            balance,
            when_empty: match when_empty {
                scenario::WhenEmpty::Stop => WhenEmpty::Stop,
                scenario::WhenEmpty::LetPass => WhenEmpty::LetPass,
            },
        };
        Some((supi, terms))
    });
    phones.collect()
}

/// What the contract says, and what is usual for the rest.
fn limit(rates: Rates, usual: Ambr) -> Ambr {
    Ambr {
        downlink: rates.downlink.unwrap_or(usual.downlink),
        uplink: rates.uplink.unwrap_or(usual.uplink),
    }
}

/// What the core has to authenticate the phone, or `None` if it does not know it.
fn authentication(seed: u64, phone: &Phone) -> Option<Authentication> {
    let SimKeys { k, opc } = SimKeys::derive(seed, phone.supi);
    let k = match phone.subscription {
        Subscription::Valid => k,
        Subscription::WrongKey => wrong_k(seed, phone.supi),
        Subscription::Unknown => return None,
    };
    Some(Authentication {
        method: method(phone.authentication),
        k,
        opc,
        sqn: SequenceNumber::default(),
    })
}

/// What the UDM calls this way to authenticate a phone.
pub(crate) const fn method(authentication: scenario::Authentication) -> Method {
    match authentication {
        scenario::Authentication::FiveGAka => Method::FiveGAka,
        scenario::Authentication::EapAkaPrime => Method::EapAkaPrime,
    }
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::session::BitRate;

    use super::*;

    #[test]
    fn a_contract_says_which_rates_come_after_the_data() {
        let yaml = "format: 2
seed: 1
network: {plmn: 999-70, slices: [\"1\"], pcf: {}}
gnbs: {a: {id: 000001/24, tracking_area: \"000001\"}}
contracts:
  c:
    data:
      included: 9kB
      used_before: 1kB
      then: {slow_down: {session_rate: {uplink: 1kbps, downlink: 2kbps}, phone_rate: {uplink: 3kbps, downlink: 4kbps}}}
  other: {}
phones: {}
groups:
  g: {first_supi: imsi-999700000000001, count: 1, gnbs: [a], contract: c}
  h: {first_supi: imsi-999700000000002, count: 1, gnbs: [a], contract: other}
capture: {interfaces: []}
stop: {at: 1s}
timeline: {}
";
        let scenario = Scenario::parse(yaml).unwrap();
        let expected = Allowance {
            included: 9_000,
            used_before: 1_000,
            renews_every: None,
            first_renewal: None,
            then: Then::SlowDown {
                session: Change {
                    uplink: BitRate::new(1_000),
                    downlink: BitRate::new(2_000),
                    five_qi: None,
                },
                phone: Limit {
                    uplink: BitRate::new(3_000),
                    downlink: BitRate::new(4_000),
                },
            },
        };
        let supi = "imsi-999700000000001".parse().unwrap();
        assert_eq!(allowances(&scenario), [(supi, expected)]);
    }
}
