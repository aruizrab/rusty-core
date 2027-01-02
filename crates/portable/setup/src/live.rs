use std::net::{IpAddr, Ipv4Addr};

use rusty_core_amf as amf;
use rusty_core_codec::pfcp::Timestamp;
use rusty_core_node::{NodeId, Time};
use rusty_core_scenario::{Access, Configuration, KeyFile};
use rusty_core_sim::{Randomness, Sim};
use rusty_core_smf::UpfChoice;
use rusty_core_types::{Gather as _, Supi, collections::BTreeMap};
use rusty_core_udm::{
    Authentication, HomeNetworkKey, InvalidSlices, SequenceNumber, SubscribedSlices, Subscriber,
};
use rusty_core_upf::Gnbs;

use rusty_core_pcf::FlowsOfPhones;

use crate::{
    AnyNode, Between, SetupError, UPF,
    ciphering::nas_algorithm,
    core::{Core, Defenses, INTERNET, SMF},
    measurements::Measurements,
    subscribers::{PHONE_LIMIT, method},
    user_plane::{Server, UpfPlace, data_networks, n4_address_of_smf},
};

/// The connections of gNBs outside to the AMF. A gNB that connects again is another node.
const N2_GROUP: u32 = 10;
/// The addresses of gNBs outside on N3. Nothing on N3 says which gNB it is, so they are nodes
/// of their own.
const N3_GROUP: u32 = 11;

/// A core that is ready to start, for gNBs outside.
///
/// The messages of N2 and N3 for them leave through [`Sim::take_outbound`]. Those from them
/// come in through [`Sim::send`], in the name of [`LiveCore::n2_peer`] to
/// [`AMF`](crate::AMF), and of [`LiveCore::n3_peer`] to [`UPF`]. If phones reach real networks,
/// the same goes for their packets on N6, and [`INTERNET`].
pub struct LiveCore<R: Randomness> {
    /// The functions, none of which has started.
    pub sim: Sim<AnyNode, Between, R>,
    /// What to call each function in front of people.
    pub names: BTreeMap<NodeId, String>,
    /// The addresses of the functions that have one on N3 or N4.
    pub addresses: BTreeMap<NodeId, Ipv4Addr>,
}

impl<R: Randomness> LiveCore<R> {
    /// Creates the functions. All start at time zero, which is this many seconds after the
    /// start of 1970.
    ///
    /// All keys, challenges and temporary identities come from `randomness`, so it has to be
    /// one that nobody can predict.
    ///
    /// # Errors
    ///
    /// None is possible for a configuration and keys that come unchanged from
    /// [`Configuration::parse`] and [`KeyFile::parse`].
    pub fn new(
        configuration: &Configuration,
        keys: &KeyFile,
        randomness: R,
        started_at: u64,
    ) -> Result<Self, SetupError> {
        let home_network_keys = keys.home_network.iter().map(|(&id, key)| {
            let key = HomeNetworkKey {
                profile: key.profile,
                private_key: key.private_key.clone(),
            };
            (id, key)
        });
        let allowed = configuration.gnbs.as_ref();
        let limits = &configuration.n2.limits;
        let gnbs = allowed.map_or(Gnbs::Anywhere { group: N3_GROUP }, |gnbs| {
            let addresses = gnbs.values().flatten().filter_map(|address| match address {
                IpAddr::V4(address) => Some((*address, Self::n3_peer(*address))),
                IpAddr::V6(_) => None,
            });
            Gnbs::Listed(addresses.gather())
        });
        let core = Core {
            plmn: configuration.plmn,
            slices: &configuration.slices,
            has_nssf: false,
            has_pcf: false,
            flows: FlowsOfPhones::default(),
            prohibited_devices: None,
            slice_limits: Vec::new(),
            ciphering: nas_algorithm(configuration.ciphering),
            periodic_update: configuration.periodic_update,
            session_inactivity_timer: None,
            rest: amf::Rest::No,
            subscribers: subscribers(keys)?,
            allowances: Vec::new(),
            home_network_keys: home_network_keys.gather(),
            allowed_gnbs: allowed.map(|gnbs| gnbs.keys().copied().gather()),
            limits: Some(amf::Limits {
                gnbs: limits.gnbs,
                new_phones: limits.new_phones,
                new_phones_at_gnb: limits.new_phones_at_gnb,
            }),
            // Nobody tells functions that they have too much to do.
            defenses: Defenses::default(),
            checks_senders: true,
            enforces_rates: false,
            upfs: vec![UpfPlace::only(gnbs, configuration.n3_address)],
            upf_choice: UpfChoice::default(),
            user_traffic: configuration.user_traffic,
            servers: vec![Server::internet()],
            smf_address: n4_address_of_smf(configuration.n3_address),
            epoch: Timestamp::from_unix(started_at),
        };
        let between = Between {
            measurements: Measurements::new(
                &configuration.slices,
                ([UPF].into_iter(), [].into_iter()),
                [].into_iter(),
                configuration.capture.measure_every,
                None,
            ),
            ..Between::default()
        };
        let mut sim = Sim::with_randomness(randomness, between);
        sim.open_group(N2_GROUP);
        sim.open_group(N3_GROUP);
        let is_real = configuration.n6.access != Access::Simulated;
        if is_real {
            sim.open_group(INTERNET.group());
        }
        let mut names = BTreeMap::new();
        for (id, name, node) in core.nodes()? {
            if id != INTERNET || !is_real {
                sim.insert(id, node, Time::ZERO)?;
            }
            names.insert(id, name);
        }
        Ok(Self {
            sim,
            names,
            addresses: [
                (SMF, n4_address_of_smf(configuration.n3_address)),
                (UPF, configuration.n3_address),
            ]
            .into(),
        })
    }

    /// The node for a connection of a gNB to the AMF. Each connection needs another number.
    #[must_use]
    pub const fn n2_peer(connection: u32) -> NodeId {
        NodeId::new(N2_GROUP, connection)
    }

    /// The node for whoever sends and receives packets on N3 at this address.
    #[must_use]
    pub const fn n3_peer(address: Ipv4Addr) -> NodeId {
        NodeId::new(N3_GROUP, address.to_bits())
    }

    /// The reverse of [`Self::n2_peer`].
    #[must_use]
    pub fn n2_connection(node: NodeId) -> Option<u32> {
        (node.group() == N2_GROUP).then_some(node.index())
    }
}

/// The address on N3 that a node outside stands for: the reverse of [`LiveCore::n3_peer`].
#[must_use]
pub fn outside_address(node: NodeId) -> Option<Ipv4Addr> {
    (node.group() == N3_GROUP).then(|| Ipv4Addr::from_bits(node.index()))
}

/// What to call a node outside in front of people.
#[must_use]
pub fn outside_name(node: NodeId) -> Option<String> {
    match node.group() {
        N2_GROUP => Some(format!("connection-{}", node.index())),
        N3_GROUP => outside_address(node).map(|address| address.to_string()),
        _ => None,
    }
}

/// The subscribers of the key file. The first of their slices is the default.
fn subscribers(keys: &KeyFile) -> Result<BTreeMap<Supi, Subscriber>, InvalidSlices> {
    let subscribers = keys.subscribers.iter().map(|(&supi, subscriber)| {
        let slices = &subscriber.slices;
        let (default, other) = slices.split_at(slices.len().min(1));
        let subscriber = Subscriber {
            authentication: Authentication {
                method: method(subscriber.authentication),
                k: subscriber.k.clone(),
                opc: subscriber.opc.clone(),
                // A SIM that is further on says so, and the UDM follows it (TS 33.501
                // §6.1.3.3.2).
                sqn: SequenceNumber::default(),
            },
            slices: SubscribedSlices::new(default, other)?,
            // An outside gNB should get one (TS 38.413 §8.2.1.2).
            ue_ambr: Some(PHONE_LIMIT),
            slice_rates: None,
            data_networks: data_networks(slices, (None, None)),
        };
        Ok((supi, subscriber))
    });
    subscribers.collect()
}
