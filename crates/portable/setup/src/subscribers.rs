use std::collections::BTreeMap;
use std::slice;

use rusty_core_codec::session::{Ambr, BitRate};
use rusty_core_scenario::{self as scenario, Phone, Scenario, Subscription};
use rusty_core_types::Supi;
use rusty_core_udm::{
    Authentication, InvalidSlices, Method, SequenceNumber, SubscribedSlices, Subscriber,
};

use crate::{
    keys::{SimKeys, wrong_k},
    user_plane::data_networks,
};

/// The most that all sessions of a phone may use together, after its subscription: 1 Gbit/s each way.
/// Our choice, more than what its session may use.
pub(crate) const PHONE_LIMIT: Ambr = {
    let rate = BitRate::new(1_000_000_000).expect("a valid rate");
    Ambr {
        downlink: rate,
        uplink: rate,
    }
};

/// The subscribers that the core of this scenario knows.
///
/// A phone may use its only slice, or else all slices of the network. The first one in
/// [`Network::slices`](rusty_core_scenario::Network::slices) is then its default.
/// In each, it may open IPv4 sessions with the only data network. Only a PCF changes how much they
/// may use together, so without one there is no such limit.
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
        let subscriber = Subscriber {
            authentication,
            slices: SubscribedSlices::new(default, other)?,
            ue_ambr: scenario.network.pcf.as_ref().map(|_| PHONE_LIMIT),
            data_networks: data_networks(slices),
        };
        known.insert(phone.supi, subscriber);
    }
    Ok(known)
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
