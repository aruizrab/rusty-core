use std::collections::BTreeMap;
use std::slice;

use rusty_core_codec::{
    sbi::nudm::DefaultQos,
    session::{Ambr, Arp, BitRate, SliceRate, SliceRates},
};
use rusty_core_pcf::{Allowance, Change, Limit, Then};
use rusty_core_scenario::{self as scenario, Contract, Phone, Rates, Scenario, Subscription};
use rusty_core_types::Supi;
use rusty_core_udm::{
    Authentication, InvalidSlices, Method, SequenceNumber, SubscribedSlices, Subscriber,
};

use crate::{
    keys::{SimKeys, wrong_k},
    user_plane::{SESSION_LIMIT, USUAL_ARP, USUAL_QOS, data_networks},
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
        let (session_rate, phone_rate) =
            contract.map_or_default(|contract| (contract.session_rate, contract.phone_rate));
        let session_limit = Some(session_rate).filter(|rate| *rate != Rates::default());
        let session_limit = session_limit.map(|rate| limit(rate, SESSION_LIMIT));
        let subscriber = Subscriber {
            authentication,
            slices: SubscribedSlices::new(default, other)?,
            ue_ambr: Some(limit(phone_rate, PHONE_LIMIT)),
            slice_rates: contract.and_then(slice_rates),
            data_networks: data_networks(slices, (contract.and_then(qos), session_limit)),
        };
        known.insert(phone.supi, subscriber);
    }
    Ok(known)
}

/// How the contract treats the ordinary flow of a data session. `None` leaves it to the SMF.
fn qos(contract: &Contract) -> Option<DefaultQos> {
    let (five_qi, priority) = (contract.five_qi, contract.serving_priority);
    let admission = contract.admission_priority;
    let is_said = five_qi.is_some() || priority.is_some() || admission.is_some();
    is_said.then(|| DefaultQos {
        five_qi: five_qi.unwrap_or(USUAL_QOS.five_qi),
        priority,
        arp: Arp {
            priority: admission.unwrap_or(USUAL_ARP.priority),
            ..USUAL_ARP
        },
    })
}

/// The rates of the contract for all sessions in one slice. A direction that it leaves out has no limit.
fn slice_rates(contract: &Contract) -> Option<SliceRates> {
    let no_limit = Ambr {
        downlink: BitRate::MAX,
        uplink: BitRate::MAX,
    };
    SliceRates::new(contract.slice_rate.iter().map(|(slice, rate)| SliceRate {
        slice: *slice,
        most: limit(*rate, no_limit),
    }))
}

/// How much data the contracts of the phones include, for those with such a contract.
pub(crate) fn allowances(scenario: &Scenario) -> Vec<(Supi, Allowance)> {
    let contracts = scenario.contracts.values();
    if contracts.filter(|contract| contract.data.is_some()).count() == 0 {
        return Vec::new();
    }
    let phones = scenario.members().filter_map(|phone| {
        let name = phone.contract?;
        let data = scenario.contracts.get(&name)?.data?;
        let allowance = Allowance {
            included: data.included,
            used_before: data.used_before,
            renews_every: data.renews_every,
            first_renewal: data.first_renewal_of(scenario.seed, phone.supi, &name),
            then: match data.then {
                scenario::Then::Stop => Then::Stop,
                scenario::Then::SlowDown {
                    session_rate,
                    phone_rate,
                    five_qi,
                    serving_priority,
                } => Then::SlowDown {
                    session: Change {
                        uplink: session_rate.uplink,
                        downlink: session_rate.downlink,
                        five_qi,
                        priority: serving_priority,
                    },
                    phone: Limit {
                        uplink: phone_rate.uplink,
                        downlink: phone_rate.downlink,
                    },
                },
            },
        };
        Some((phone.supi, allowance))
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
    use rusty_core_codec::session::{BitRate, FiveQi, PriorityLevel};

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
      then: {slow_down: {session_rate: {uplink: 1kbps, downlink: 2kbps}, phone_rate: {uplink: 3kbps, downlink: 4kbps}, five_qi: 8, serving_priority: 100}}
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
                    five_qi: FiveQi::new(8),
                    priority: PriorityLevel::new(100),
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
