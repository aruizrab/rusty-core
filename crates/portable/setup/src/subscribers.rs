use std::collections::BTreeMap;

use rusty_core_scenario::{Phone, Scenario, Subscription};
use rusty_core_types::Supi;
use rusty_core_udm::{Authentication, InvalidSlices, SequenceNumber, SubscribedSlices, Subscriber};

use crate::{
    keys::{SimKeys, wrong_k},
    user_plane::data_networks,
};

/// The subscribers that the core of this scenario knows.
///
/// A phone may use all slices of the network. The first one in
/// [`Network::slices`](rusty_core_scenario::Network::slices) is its default.
/// In each, it may open IPv4 sessions with the only data network.
///
/// # Errors
///
/// If the network's slices do not fit in a subscription. That cannot happen to a
/// scenario that comes unchanged from [`Scenario::parse`].
pub fn subscribers(scenario: &Scenario) -> Result<BTreeMap<Supi, Subscriber>, InvalidSlices> {
    let slices = &scenario.network.slices;
    let (default, other) = slices.split_at(slices.len().min(1));
    let slices = SubscribedSlices::new(default, other)?;

    let known = scenario.phones.values().filter_map(|phone| {
        let authentication = authentication(scenario.seed, phone)?;
        let slices = slices.clone();
        let data_networks = data_networks(&scenario.network.slices);
        Some((
            phone.supi,
            Subscriber {
                authentication,
                slices,
                data_networks,
            },
        ))
    });
    Ok(known.collect())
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
        k,
        opc,
        sqn: SequenceNumber::default(),
    })
}
