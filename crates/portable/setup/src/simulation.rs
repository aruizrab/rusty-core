use std::collections::BTreeMap;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU8;
use std::sync::Arc;

use rusty_core_codec::{
    nas::{GmmCause, sm::SmCause},
    ngap::{EncodeError, InvalidElement, NodeName, TunnelAddress},
};
use rusty_core_gnb::{self as gnb, Gnb};
use rusty_core_node::{NodeId, Time};
use rusty_core_radio::RadioMap;
use rusty_core_scenario::{
    Gnb as GnbSection, Name, NamedStep, Phone as PhoneSection, Radio, Scenario, Subscription,
};
use rusty_core_sim::{DuplicateNode, Sim};
use rusty_core_types::{GnbId, InvalidIdentifier, Plmn, Supi, Tai};
use rusty_core_udm::{HomeNetworkKey, InvalidSlices};
use rusty_core_ue::{self as ue, ConcealmentKey, Phone, WrongNetwork};

use crate::{
    AnyNode, Between, Expected, Faults, SimKeys,
    core::{AMF, Core, SMF, UPF},
    home_network_key,
    measurements::Measurements,
    nas_ciphering, subscribers,
    timeline::{ByPhone, Directory, Row, TIMELINE, TIMELINE_NAME, Timeline},
    user_plane::{self, EPOCH, N4_ADDRESS_OF_SMF},
};

/// Why the network removes a phone. The phone then stays away until it is told to register
/// (TS 24.501 §5.5.2.3.2).
pub(crate) const REMOVED: GmmCause = GmmCause::ServicesNotAllowed;

/// Why the network releases a data session. The phone may open another one right away.
pub(crate) const RELEASED: SmCause = SmCause::RegularDeactivation;

/// gNB IDs of different sizes can have the same value, so each size, from 22 to
/// 32 bits, is a group of its own.
const FIRST_GNB_GROUP: u32 = 100;

/// Phones fill the groups from this one up to twice its number.
const FIRST_PHONE_GROUP: u32 = 1 << 22;

/// A run that is ready to start.
#[derive(Clone)]
pub struct Simulation {
    /// The nodes, none of which has started.
    pub sim: Sim<AnyNode, Between>,
    /// What to call each node in front of people.
    pub names: BTreeMap<NodeId, String>,
    /// The addresses of the nodes that have one on N3 or N4.
    pub addresses: BTreeMap<NodeId, Ipv4Addr>,
    /// How to call the steps, each at the place of its number. Faults have the numbers of steps.
    pub steps: Vec<NamedStep>,
}

impl Simulation {
    /// Creates every node of the scenario. All start at time zero, the core functions
    /// first.
    ///
    /// # Errors
    ///
    /// If the scenario needs something that cannot be simulated yet. Every other
    /// error is impossible for a scenario that comes unchanged from
    /// [`Scenario::parse`].
    pub fn new(scenario: &Scenario) -> Result<Self, SetupError> {
        let phones = scenario.every_phone();
        let network = &scenario.network;
        let mut simulation = Self {
            sim: Sim::with_hook(scenario.seed, Between::default()),
            names: BTreeMap::new(),
            addresses: BTreeMap::from([(SMF, N4_ADDRESS_OF_SMF)]),
            steps: scenario.named_steps(),
        };

        let home_network_key = home_network_key(scenario);
        let concealment_key = home_network_key.as_ref().map(concealment_key);
        let gnbs = scenario.gnbs.iter().zip(0..).map(|((name, gnb), number)| {
            let place = (gnb_node(gnb.id), gnb.id, gnb_address(number));
            (name, place)
        });
        let servers = user_plane::servers(network);
        let hosts = servers.iter().map(|it| (it.name.clone(), it.address));
        let hosts = hosts.collect();
        let upfs = user_plane::upfs(network, &servers, &gnbs.collect());
        let addresses = upfs.iter().map(|upf| (upf.node, upf.address));
        simulation.addresses.extend(addresses);
        let mut reached = user_plane::reached_by_gnbs(&upfs);
        let core = Core {
            plmn: network.plmn,
            slices: &network.slices,
            has_nssf: network.nssf.is_some(),
            has_pcf: network.pcf.is_some(),
            ciphering: nas_ciphering(scenario),
            periodic_update: network.periodic_update,
            subscribers: subscribers(scenario)?,
            home_network_keys: home_network_key.into_iter().collect(),
            allowed_gnbs: None,
            limits: None,
            checks_senders: false,
            upfs,
            servers,
            smf_address: N4_ADDRESS_OF_SMF,
            epoch: EPOCH,
        };
        for (id, name, node) in core.nodes()? {
            simulation.add(id, &name, node)?;
        }

        for ((name, gnb), number) in scenario.gnbs.iter().zip(0..) {
            let neighbors = scenario.neighbors(name).filter_map(|(other, has_xn)| {
                let gnb = scenario.gnbs.get(other)?;
                let neighbor = gnb::Neighbor {
                    plmn: network.plmn,
                    id: gnb.id,
                    cell: cell(scenario, other),
                    tracking_area: gnb.tracking_area,
                    has_xn,
                };
                Some((gnb_node(gnb.id), neighbor))
            });
            let node = Gnb::new(gnb::Config {
                amf: AMF,
                amf_address: TunnelAddress::V6(signaling_address(AMF)),
                cell: cell(scenario, name),
                name: NodeName::try_from(name.as_str())?,
                id: gnb.id,
                plmn: network.plmn,
                tracking_area: gnb.tracking_area,
                slices: network.slices.clone(),
                n3_address: gnb_address(number),
                upfs: reached.remove(&gnb_node(gnb.id)).unwrap_or_default(),
                inactivity_timer: gnb.inactivity_timer,
                neighbors: neighbors.collect(),
            })?;
            let id = gnb_node(gnb.id);
            simulation.add(id, name.as_str(), AnyNode::Gnb(Box::new(node)))?;
            simulation.addresses.insert(id, gnb_address(number));
        }
        let directory = directory(scenario, &simulation.names, hosts);
        let timeline = Timeline::new(scenario, &directory, &simulation.sim)?;
        let misbehaving = timeline.may_misbehave();
        let mut movements = Movements::new(scenario);
        for (name, phone) in &phones {
            let movement = movements.of(phone);
            let mut node = create_phone(scenario, phone, concealment_key.clone(), movement)?;
            if misbehaving.contains(&phone_node(phone.supi)) {
                node.remember();
            }
            let node = AnyNode::Phone(Box::new(node));
            simulation.add(phone_node(phone.supi), name.as_str(), node)?;
        }
        if !scenario.timeline.is_empty() {
            simulation.names.insert(TIMELINE, TIMELINE_NAME.to_owned());
        }
        let refused = refused(scenario, &directory)?;
        *simulation.sim.hook_mut() = Between {
            expected: Expected::new(scenario, refused),
            timeline,
            faults: Faults::new(scenario, |name| directory.node(name))?,
            measurements: Measurements::new(
                &network.slices,
                (simulation.names.keys().copied()).filter(|node| node.group() == UPF.group()),
                scenario.capture.measure_every,
                Some(scenario.stop.at),
            ),
        };
        Ok(simulation)
    }

    /// What should come out of what the phones were told so far.
    #[must_use]
    pub fn expected(&self) -> &Expected {
        &self.sim.hook().expected
    }

    fn add(&mut self, id: NodeId, name: &str, node: AnyNode) -> Result<(), DuplicateNode> {
        self.sim.insert(id, node, Time::ZERO)?;
        self.names.insert(id, name.to_owned());
        Ok(())
    }
}

/// Where everybody is whom a step can name. Phones of a group follow each other. `names` has
/// all other nodes.
fn directory(
    scenario: &Scenario,
    names: &BTreeMap<NodeId, String>,
    hosts: BTreeMap<String, Ipv4Addr>,
) -> Directory {
    let phones = scenario.phones.iter();
    let phones = phones.map(|(name, phone)| (name, Row::one(phone_node(phone.supi))));
    let groups = scenario.groups.iter().map(|(name, group)| {
        let first = phone_node(group.first_supi);
        let count = group.count;
        (name, Row { first, count })
    });
    let phones: Vec<_> = phones.chain(groups).collect();
    let others = names.iter();
    let others = others.filter_map(|(id, name)| Some((name.parse().ok()?, Row::one(*id))));
    let mut names: BTreeMap<Name, Row> = others.collect();
    names.extend(phones.iter().map(|(name, row)| ((*name).clone(), *row)));
    Directory {
        names,
        phones: phones.into_iter().map(|(_, row)| row).collect(),
        hosts,
    }
}

/// The phones that the core does not know, or not with their key.
fn refused(scenario: &Scenario, directory: &Directory) -> Result<ByPhone<()>, SetupError> {
    let phones = scenario.phones.iter();
    let phones = phones.map(|(name, phone)| (name, phone.subscription));
    let groups = scenario.groups.iter();
    let groups = groups.map(|(name, group)| (name, group.subscription));
    let mut refused = ByPhone::default();
    for (name, subscription) in phones.chain(groups) {
        if subscription != Subscription::Valid {
            refused.insert(directory.find(name)?, ());
        }
    }
    Ok(refused)
}

/// The address of a node where captures show signaling: its identifier in the range that is
/// reserved for documentation (RFC 3849), so that it belongs to nobody.
#[must_use]
pub fn signaling_address(node: NodeId) -> Ipv6Addr {
    const PREFIX: u128 = 0x2001_0db8 << 96;
    Ipv6Addr::from_bits(PREFIX | u128::from(node.as_u64()))
}

/// The physical cell identity of each gNB, in their order.
fn cell_identities(gnbs: &BTreeMap<Name, GnbSection>) -> impl Iterator<Item = u16> {
    /// How many there are (TS 38.331 §6.3.2).
    const IDENTITIES: u16 = 1008;
    (0..IDENTITIES).cycle().take(gnbs.len())
}

/// What the keys of phones depend on.
fn cell(scenario: &Scenario, gnb: &Name) -> gnb::Cell {
    let mut cells = scenario.gnbs.keys().zip(cell_identities(&scenario.gnbs));
    let cell = cells.find(|(other, _)| *other == gnb);
    gnb::Cell {
        pci: cell.map_or(0, |(_, identity)| identity),
        // Without a radio model, no phone moves.
        arfcn: scenario.radio.as_ref().map_or(0, |radio| radio.channel),
    }
}

/// The address on N3 of the gNB with this position. It is private, and nothing else in a
/// run has an address from 10.128.0.0 on.
fn gnb_address(number: u32) -> Ipv4Addr {
    let first = Ipv4Addr::new(10, 128, 0, 1);
    Ipv4Addr::from_bits(first.to_bits().wrapping_add(number))
}

pub(crate) fn gnb_node(id: GnbId) -> NodeId {
    NodeId::new(FIRST_GNB_GROUP + u32::from(id.bits()), id.value())
}

/// The part of the key of the home network that is in every SIM.
fn concealment_key((id, key): &(NonZeroU8, HomeNetworkKey)) -> ConcealmentKey {
    let public_key = key.private_key.public_key(key.profile);
    let public_key = public_key.expect("the key was made for its profile");
    ConcealmentKey::new(*id, public_key).expect("the number is not reserved")
}

/// The phone always has the right key. If the scenario wants a wrong one, the core
/// has it.
fn create_phone(
    scenario: &Scenario,
    phone: &PhoneSection,
    concealment_key: Option<ConcealmentKey>,
    movement: Option<ue::Movement>,
) -> Result<Phone, SetupError> {
    let gnb = scenario
        .gnbs
        .get(&phone.gnb)
        .ok_or(SetupError::UnknownName)?;
    let SimKeys { k, opc } = SimKeys::derive(scenario.seed, phone.supi);
    Ok(Phone::new(ue::Config {
        gnb: gnb_node(gnb.id),
        supi: phone.supi,
        network: scenario.network.plmn,
        k,
        opc,
        concealment_key,
        slices: phone.requested_slices.clone(),
        movement,
    })?)
}

/// The cells, prepared for where phones go.
fn radio_map(scenario: &Scenario) -> Option<RadioMap> {
    /// How many values the map may keep for each phone that moves. A phone needs hundreds with
    /// each measurement if there are many cells, so this pays off after a few of them.
    const FOR_EACH_PHONE: usize = 1000;
    /// That is 64 MiB.
    const AT_MOST: usize = 1 << 23;

    let mut map = scenario.radio_map()?;
    let groups = scenario.groups.values();
    let moving = groups.filter_map(|group| Some((group.mobility.as_ref()?.area(), group.count)));
    let all = moving
        .reduce(|(area, count), (other, more)| (area.union(other), count.saturating_add(more)));
    if let Some((area, count)) = all {
        let count = usize::try_from(count).unwrap_or(usize::MAX);
        map.prepare(area, count.saturating_mul(FOR_EACH_PHONE).min(AT_MOST));
    }
    Some(map)
}

/// Makes the phones of a group share what they need to know about the cells.
struct Movements<'a> {
    gnbs: &'a BTreeMap<Name, GnbSection>,
    network: Plmn,
    /// The cells in the order of the gNBs, and what phones do with them.
    radio: Option<(RadioMap, &'a Radio)>,
    /// For each list of gNBs that phones may use.
    cells: BTreeMap<Arc<[Name]>, Arc<ue::Cells>>,
}

impl<'a> Movements<'a> {
    fn new(scenario: &'a Scenario) -> Self {
        Self {
            gnbs: &scenario.gnbs,
            network: scenario.network.plmn,
            radio: radio_map(scenario).zip(scenario.radio.as_ref()),
            cells: BTreeMap::new(),
        }
    }

    fn of(&mut self, phone: &PhoneSection) -> Option<ue::Movement> {
        let movement = phone.movement.as_ref()?;
        let (map, radio) = self.radio.as_ref()?;
        let usable = &movement.gnbs;
        let cells = self.cells.entry(Arc::clone(usable)).or_insert_with(|| {
            let gnbs = self.gnbs.iter();
            let gnbs = gnbs.map(|(name, gnb)| usable.contains(name).then(|| gnb_node(gnb.id)));
            let areas = self.gnbs.values().map(|gnb| Tai {
                plmn: self.network,
                tac: gnb.tracking_area,
            });
            Arc::new(ue::Cells {
                map: map.clone(),
                gnbs: gnbs.collect(),
                areas: areas.collect(),
                identities: cell_identities(self.gnbs).collect(),
            })
        });
        Some(ue::Movement {
            route: movement.route.clone(),
            cells: Arc::clone(cells),
            measure_every: radio.measure_every,
            handover: radio.handover,
        })
    }
}

/// A node for each SUPI. An IMSI has up to 15 digits, which take 50 bits, and
/// zeros in front of it count. So the group holds the number of digits and the
/// highest 18 bits.
pub(crate) fn phone_node(supi: Supi) -> NodeId {
    let digits = supi.without_prefix();
    let (length, value) = digits.bytes().fold((0, 0), |(length, value), digit| {
        (length + 1, value * 10 + u64::from(digit & 0x0F))
    });
    let [_, _, _, _, low @ ..] = value.to_be_bytes();
    let [high @ .., _, _, _, _] = value.to_be_bytes();
    let group = FIRST_PHONE_GROUP | length << 18 | u32::from_be_bytes(high);
    NodeId::new(group, u32::from_be_bytes(low))
}

/// The identity that random numbers about a node depend on: that of a phone is its SUPI.
pub(crate) struct Identity(pub(crate) NodeId);

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let node = self.0;
        if node.group() & FIRST_PHONE_GROUP == 0 {
            return node.fmt(f);
        }
        // The reverse of `phone_node`.
        let length = usize::try_from(node.group() >> 18 & 0x0F).unwrap_or_default();
        let value = u64::from(node.group() & 0x3_FFFF) << 32 | u64::from(node.index());
        write!(f, "imsi-{value:0length$}")
    }
}

/// The SUPI of a phone: the reverse of [`phone_node`].
pub(crate) fn supi(phone: NodeId) -> Supi {
    let supi = Identity(phone).to_string().parse();
    supi.expect("every phone has the number of its SUPI")
}

/// Why a scenario cannot run.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SetupError {
    /// Something refers to a gNB or a phone that does not exist.
    UnknownName,
    /// A phone belongs to another network.
    Phone(WrongNetwork),
    /// A node cannot introduce itself with the configuration that it gets.
    Encode(EncodeError),
    /// A name cannot be sent over N2.
    Name(InvalidElement),
    /// An identifier is out of range.
    Identifier(InvalidIdentifier),
    /// The slices of the network do not fit in a subscription.
    Slices(InvalidSlices),
    /// Two nodes have the same identity.
    Duplicate(DuplicateNode),
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownName => f.write_str("there is no gNB or phone with this name"),
            Self::Phone(error) => error.fmt(f),
            Self::Encode(error) => error.fmt(f),
            Self::Name(error) => error.fmt(f),
            Self::Identifier(error) => error.fmt(f),
            Self::Slices(error) => error.fmt(f),
            Self::Duplicate(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SetupError {}

impl From<WrongNetwork> for SetupError {
    fn from(error: WrongNetwork) -> Self {
        Self::Phone(error)
    }
}

impl From<EncodeError> for SetupError {
    fn from(error: EncodeError) -> Self {
        Self::Encode(error)
    }
}

impl From<InvalidElement> for SetupError {
    fn from(error: InvalidElement) -> Self {
        Self::Name(error)
    }
}

impl From<InvalidIdentifier> for SetupError {
    fn from(error: InvalidIdentifier) -> Self {
        Self::Identifier(error)
    }
}

impl From<InvalidSlices> for SetupError {
    fn from(error: InvalidSlices) -> Self {
        Self::Slices(error)
    }
}

impl From<DuplicateNode> for SetupError {
    fn from(error: DuplicateNode) -> Self {
        Self::Duplicate(error)
    }
}
