use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::{NonZeroU8, NonZeroU32};
use std::sync::Arc;
use std::time::Duration;

use rusty_core_codec::{
    nas::{
        GmmCause,
        sm::{PduAddress, SmCause},
    },
    ngap::{EncodeError, InvalidElement, NodeName, TunnelAddress},
};
use rusty_core_gnb::{self as gnb, Gnb};
use rusty_core_node::{EventId, NodeId, Observer, Time};
use rusty_core_nsacf as nsacf;
use rusty_core_pcf::{self as pcf, FlowsOfPhones};
use rusty_core_radio::{Area, Level, RadioMap};
use rusty_core_scenario::{
    ASK_GNBS, Action, Added, BACK_OFF, FunctionLimits, Gnb as GnbSection, Group, GroupHabits,
    GroupTraffic, Name, NamedStep, Phone as PhoneSection, Radio, Scenario, Source, Subscription,
    What, chance, traffic_key,
};
use rusty_core_sim::{DuplicateNode, Report, Sim};
use rusty_core_types::{
    Gather as _, GnbId, Imei, Imeisv, InvalidIdentifier, PduSessionId, Plmn, Snssai, Supi, Tai,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_udm::{HomeNetworkKey, InvalidSlices};
use rusty_core_ue::{self as ue, ConcealmentKey, Phone, WrongNetwork};

use crate::{
    AnyNode, Between, Event, Expected, Faults, Message, SimKeys,
    core::{AMF, AMF_NAME, Core, Defenses, PCF, SMF, SMF_NAME, UDM, UPF},
    flows::{self, PhoneKinds},
    home_network_key,
    limits::{CellLimits, Limits, NetworkLimits, changes::Changes, limits_of, network_limits},
    measurements::Measurements,
    nas_ciphering, subscribers,
    subscribers::allowances,
    timeline::{
        Addition, ByPhone, Change, Directory, Row, TIMELINE, TIMELINE_NAME, Timeline,
        way_to_misbehave,
    },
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

/// The nodes of a simulation, and what goes on between them.
pub type Network = Sim<AnyNode, Between>;

/// A run that is ready to start.
#[derive(Clone)]
pub struct Simulation {
    /// The nodes, none of which has started.
    pub sim: Network,
    /// What to call each node in front of people.
    pub names: BTreeMap<NodeId, String>,
    /// The phones that were added while the run went on, in the order in which they came.
    pub added: Vec<NodeId>,
    /// The addresses of the nodes that have one on N3 or N4.
    pub addresses: BTreeMap<NodeId, Ipv4Addr>,
    /// How to call the steps, each at the place of its number. Faults have the numbers of steps.
    pub steps: Vec<NamedStep>,
}

impl Simulation {
    /// Whether a phone and the core agree that it is registered. One that hears nothing takes itself
    /// for registered for longer than the core, and so does one of which the core lost its state,
    /// until it sends something.
    #[must_use]
    pub fn is_registered(&self, phone: &Phone) -> bool {
        let amf = self.sim.node(AMF);
        phone.is_registered()
            && matches!(amf, Some(AnyNode::Amf(amf)) if amf.is_registered(phone.supi()))
    }

    /// The data sessions that the core has. A phone that sleeps does not hear that the network released one
    /// until it connects again.
    #[must_use]
    pub fn sessions_in_core(&self) -> BTreeSet<(Supi, PduSessionId)> {
        match self.sim.node(AMF) {
            Some(AnyNode::Amf(amf)) => amf.data_sessions().collect(),
            _ => BTreeSet::new(),
        }
    }

    /// Creates every node of the scenario. All start at time zero, the core functions
    /// first.
    ///
    /// # Errors
    ///
    /// If the scenario needs something that cannot be simulated yet. Every other
    /// error is impossible for a scenario that comes unchanged from
    /// [`Scenario::parse`].
    pub fn new(scenario: &Scenario) -> Result<Self, SetupError> {
        let network = &scenario.network;
        let mut simulation = Self::without_phones(scenario)?;
        let directory = directory(scenario, &simulation.names);
        let steps = scenario.timeline.keys();
        let numbers: BTreeMap<_, _> = steps.zip(0..).gather();
        let number = |name: &Name| numbers.get(name).copied();
        let steps = Addition::new(scenario, &directory, number, &simulation.sim)?;
        let timeline = Timeline::new(scenario, &simulation.sim, steps);
        let misbehaving = timeline.may_misbehave();
        for (name, id, mut node) in phone_nodes(scenario, &scenario.every_phone(), &directory)? {
            if misbehaving.contains(&id) {
                node.remember();
            }
            simulation.add(id, name.as_str(), AnyNode::Phone(Box::new(node)))?;
        }
        if !scenario.timeline.is_empty() {
            simulation.names.insert(TIMELINE, TIMELINE_NAME.to_owned());
        }
        let refused = refused(scenario, &directory)?;
        let usual = network_limits(scenario, |name| directory.node(name))?;
        let mut limits = Limits::new(&usual, scenario.limits.full_after, scenario.seed);
        limits.add(Changes::new(scenario, 0, |name| directory.node(name))?);
        *simulation.sim.hook_mut() = Between {
            expected: Expected::new(scenario, refused, traffic(scenario, &directory)?),
            timeline,
            faults: Faults::new(scenario, 0, |name| directory.node(name))?,
            measurements: Measurements::new(
                &network.slices,
                (
                    (simulation.names.keys().copied()).filter(|node| node.group() == UPF.group()),
                    scenario.gnbs.values().map(|gnb| gnb_node(gnb.id)),
                ),
                scenario.capture.measure_every,
                Some(scenario.stop.at),
            ),
            limits,
        };
        Ok(simulation)
    }

    /// The core and the gNBs. No step does anything, and nothing is measured.
    fn without_phones(scenario: &Scenario) -> Result<Self, SetupError> {
        let network = &scenario.network;
        let mut simulation = Self {
            sim: Sim::with_hook(scenario.seed, Between::default()),
            names: BTreeMap::new(),
            added: Vec::new(),
            addresses: [(SMF, N4_ADDRESS_OF_SMF)].into_iter().gather(),
            steps: scenario.named_steps(),
        };

        let home_network_key = home_network_key(scenario);
        let gnbs = scenario.gnbs.iter().zip(0..).map(|((name, gnb), number)| {
            let place = (gnb_node(gnb.id), gnb.id, gnb_address(number));
            (name, place)
        });
        let servers = user_plane::servers(network);
        let upfs = user_plane::upfs(network, &servers, &gnbs.gather());
        let addresses = upfs.iter().map(|upf| (upf.node, upf.address));
        simulation.addresses.extend(addresses);
        let mut reached = user_plane::reached_by_gnbs(&upfs);
        let core = Core {
            plmn: network.plmn,
            slices: &network.slices,
            has_nssf: network.nssf.is_some(),
            has_pcf: network.pcf.is_some(),
            flows: flows::at_start(scenario),
            prohibited_devices: prohibited_devices(scenario)?,
            slice_limits: slice_limits(network),
            ciphering: nas_ciphering(scenario),
            periodic_update: network.periodic_update,
            session_inactivity_timer: network.session_inactivity_timer,
            rest: rest(scenario),
            subscribers: subscribers(scenario)?,
            allowances: allowances(scenario),
            home_network_keys: home_network_key.into_iter().gather(),
            allowed_gnbs: None,
            limits: None,
            defenses: defenses(scenario),
            checks_senders: false,
            enforces_rates: scenario.enforces_rates(),
            upfs,
            upf_choice: user_plane::upf_choice(network),
            user_traffic: network.security.user_traffic,
            servers,
            smf_address: N4_ADDRESS_OF_SMF,
            epoch: EPOCH,
        };
        for (id, name, node) in core.nodes()? {
            simulation.add(id, &name, node)?;
        }

        let cells = cells(scenario);
        let all_neighbors = scenario.neighbors();
        for ((name, gnb), number) in scenario.gnbs.iter().zip(0..) {
            let node = Gnb::new(gnb::Config {
                amf: AMF,
                amf_address: TunnelAddress::V6(signaling_address(AMF)),
                cell: cells[name],
                name: NodeName::try_from(name.as_str())?,
                id: gnb.id,
                plmn: network.plmn,
                tracking_area: gnb.tracking_area,
                slices: network.slices.clone(),
                n3_address: gnb_address(number),
                upfs: reached.remove(&gnb_node(gnb.id)).unwrap_or_default(),
                inactivity_timer: gnb.inactivity_timer,
                rest_after: gnb.rest_after,
                most_phones: limits_of(scenario, gnb).cell.phones,
                capacity: CellLimits::from(limits_of(scenario, gnb).cell).capacity(),
                protects: user_plane::protects(gnb),
                enforces_rates: scenario.enforces_rates(),
                neighbors: neighbors(&all_neighbors, scenario, &cells, name).collect(),
            })?;
            let id = gnb_node(gnb.id);
            let node = AnyNode::Gnb(Box::new(node));
            if gnb.off_at_start {
                simulation.sim.insert_off(id, node)?;
                simulation.names.insert(id, name.to_string());
            } else {
                simulation.add(id, name.as_str(), node)?;
            }
            simulation.addresses.insert(id, gnb_address(number));
        }
        Ok(simulation)
    }

    /// Limits what cells and links carry, and how many phones cells take, before the run starts and instead of what the
    /// scenario says, also in its steps. A cell or link is full when it drops something, or when something waits there for
    /// longer than `full_after`.
    pub fn limit(&mut self, limits: &NetworkLimits, full_after: Duration) {
        let hook = self.sim.hook_mut();
        hook.limits = Limits::new(limits, full_after, hook.limits.seed());
        for (&id, limits) in &limits.cells {
            if let Some(AnyNode::Gnb(gnb)) = self.sim.node_mut(id) {
                gnb.set_most_phones(limits.phones);
                gnb.set_capacity(limits.capacity());
            }
        }
    }

    /// What has not happened yet of the steps that are not optional: when, the number of the step,
    /// and whom it was to tell. Nobody is named for a step, a round or a stage that has not begun,
    /// and there is no moment for a step that still waits for something. [`Self::wrong_steps`] says
    /// what the end of the run cuts short. Once the run is over, this is empty.
    #[must_use]
    pub fn steps_to_come(&self) -> Vec<(Option<Time>, u32, Option<NodeId>)> {
        self.sim.hook().timeline.to_come()
    }

    /// How much weaker than usual this gNB sends in hundredths of a dB, what that goes to, and how much longer it takes to
    /// get there. Nothing if it sends as usual.
    #[must_use]
    pub fn weakness(&self, gnb: NodeId) -> Option<(u16, u16, Duration)> {
        let timeline = &self.sim.hook().timeline;
        timeline.weakness(self.sim.now(), gnb)
    }

    /// The numbers of the steps that do nothing any more, because they have ended or will never begin.
    #[must_use]
    pub fn steps_over(&self) -> BTreeSet<u32> {
        let Between {
            timeline, faults, ..
        } = self.sim.hook();
        let going_on: BTreeSet<_> = timeline.can_begin().chain(faults.that_strike()).gather();
        let steps = self.steps.iter().zip(0..).map(|(_, step)| step);
        steps.filter(|step| !going_on.contains(step)).gather()
    }

    /// Whether the network has limits, or a step gets in the way of nodes that do what they should, also
    /// one that was added. Then nobody can say what comes out of the run.
    #[must_use]
    pub fn has_interference(&self) -> bool {
        self.expected().has_limits || self.steps.iter().any(|step| step.interferes)
    }

    /// Whether nobody minds if the step with this number does not happen or strikes nothing.
    #[must_use]
    pub fn is_optional(&self, step: u32) -> bool {
        self.sim.hook().timeline.is_optional(step)
    }

    /// Remembers what a change can ask for later: what every phone sent last, so that it can
    /// replay that, who has begun each step, and what links and cells need if a step changes their limits.
    pub fn remember(&mut self) {
        self.sim.hook_mut().limits.remember();
        let ids: Vec<_> = self.sim.nodes().map(|(id, _)| id).collect();
        for id in ids {
            if let Some(AnyNode::Phone(phone)) = self.sim.node_mut(id) {
                phone.remember();
            }
        }
        self.sim.hook_mut().timeline.remember();
    }

    /// Adds phones and steps while the run goes on. That is an event, which the answer names, and
    /// everything that follows from it goes back to it.
    ///
    /// The timeline says so. Whoever has a copy of [`Self::names`] needs the name of [`TIMELINE`]
    /// before, and the new names after it. Call [`Self::remember`] before the run starts.
    ///
    /// # Errors
    ///
    /// If something new cannot be simulated. Then nothing has changed. This is impossible for
    /// most of what [`OpenScenario::add`](rusty_core_scenario::OpenScenario::add) accepts.
    pub fn change(
        &mut self,
        added: &Added,
        observer: &mut (impl Observer<AnyNode> + ?Sized),
    ) -> Result<EventId, SetupError> {
        let new = &added.new;
        let all = added.grown.scenario();
        let directory = directory(&all, &self.names);
        let mut nodes = Vec::new();
        for (name, id, mut node) in phone_nodes(new, &new.every_phone(), &directory)? {
            if self.sim.node(id).is_some() {
                return Err(DuplicateNode(id).into());
            }
            node.remember();
            if all.enforces_rates() {
                node.enforce_rates();
            }
            nodes.push((id, name.to_string(), AnyNode::Phone(Box::new(node))));
        }
        let subscribers = subscribers(new)?;
        // A function or a gNB that restarts is then as it would be at the start of a run, but the
        // UDM knows the new phones.
        let mut restarts = new.timeline.values();
        let restarts = restarts.any(|step| {
            matches!(
                step.what,
                What::Restart(_) | What::Fail(_) | What::SwitchOn(_) | What::SwitchOff(_)
            )
        });
        let fresh = restarts.then(|| Self::without_phones(&all)).transpose()?;
        let fresh = fresh.as_ref().map_or(&self.sim, |fresh| &fresh.sim);
        let steps = Addition::new(new, &directory, |name| added.number_of(name), fresh)?;
        let first = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
        let faults = Faults::new(new, first, |name| directory.node(name))?;
        let changes = Changes::new(new, first, |name| directory.node(name))?;
        let refused = refused(new, &directory)?;
        let traffic = traffic(new, &directory)?;

        let texts = |names: Vec<&Name>| names.into_iter().map(ToString::to_string).collect();
        let (listed, groups): (Vec<_>, Vec<_>) =
            (new.groups.iter()).partition(|(_, group)| group.is_listed);
        let listed = listed.into_iter().map(|(name, _)| name);
        let mut phones: Vec<_> = new.phones.keys().chain(listed).collect();
        phones.sort();
        let neighbors = self.new_neighbors(&all);
        self.names.insert(TIMELINE, TIMELINE_NAME.to_owned());
        let names = nodes.iter().map(|(id, name, _)| (*id, name.clone()));
        self.names.extend(names);
        self.added.extend(nodes.iter().map(|(id, ..)| *id));
        self.steps.extend(new.named_steps());
        let change = Report {
            node: TIMELINE,
            cause: None,
            event: Event::Changed(Change {
                phones: texts(phones),
                groups: texts(groups.into_iter().map(|(name, _)| name).collect()),
                steps: texts(new.timeline.keys().collect()),
            }),
        };
        let event = self.sim.announce(change, observer);
        if !neighbors.is_empty() {
            let now = self.sim.now();
            self.sim.hook_mut().expected.settling.connect(now);
        }
        for (id, gnb, neighbor) in neighbors {
            // The message is lost if this one is off, now or before it arrives.
            if let Some(AnyNode::Gnb(node)) = self.sim.node_mut(id) {
                node.learn_neighbor(gnb, neighbor);
            }
            let command = Message::GnbCommand(gnb::Command::AddNeighbor { gnb, neighbor });
            (self.sim).send_because(Some(event), [TIMELINE, id], command, observer);
        }
        for (id, _, node) in nodes {
            self.sim.join(id, node, event)?;
        }
        if let Some(AnyNode::Udm(udm)) = self.sim.node_mut(UDM) {
            udm.add_subscribers(subscribers.clone());
        }
        for (supi, allowance) in allowances(new) {
            let command = pcf::Command::AddAllowance { supi, allowance }.into();
            (self.sim).send_because(Some(event), [TIMELINE, PCF], command, observer);
        }
        if new.enforces_rates() {
            self.enforce_rates();
        }
        let (kinds, phones) = PhoneKinds::new(&all);
        let kinds = self.sim.hook_mut().timeline.know_phones(kinds);
        if let Some(AnyNode::Pcf(pcf)) = self.sim.node_mut(PCF) {
            // Nobody has other flows before one of the new steps begins, and new phones have no session yet.
            pcf.know_flows(FlowsOfPhones { kinds, phones });
        }
        let now = self.sim.now();
        let between = self.sim.hook_mut();
        between.faults.add(faults);
        between.limits.add(changes);
        let never = between.timeline.add(steps, now, Some(event));
        between.timeline.never_begin(never, &mut between.expected);
        between.timeline.add_subscribers(&subscribers);
        let had_delays = !between.expected.settling.within().is_zero();
        between.expected.change(&all, refused, traffic, now);
        if !had_delays && !between.expected.settling.within().is_zero() {
            self.know_addresses();
        }
        Ok(event)
    }

    /// The first delays come now, so from now on, who a packet is for has to be known. Until then, that would only
    /// take memory.
    fn know_addresses(&mut self) {
        let phones = self.sim.nodes().filter_map(|(id, node)| match node {
            AnyNode::Phone(phone) => Some((id, phone)),
            _ => None,
        });
        let addresses = phones.flat_map(|(id, phone)| {
            let sessions = phone.data_sessions();
            sessions.filter_map(move |(_, session)| match session.address? {
                PduAddress::V4(address) | PduAddress::V4v6(address, _) => Some((address, id)),
                PduAddress::V6(_) => None,
            })
        });
        let addresses: Vec<_> = addresses.collect();
        self.sim.hook_mut().expected.settling.know(addresses);
    }

    /// From now on, everybody keeps to the rates that the core says.
    fn enforce_rates(&mut self) {
        let ids: Vec<_> = self.sim.nodes().map(|(id, _)| id).collect();
        for id in ids {
            match self.sim.node_mut(id) {
                Some(AnyNode::Phone(phone)) => phone.enforce_rates(),
                Some(AnyNode::Gnb(gnb)) => gnb.enforce_rates(),
                Some(AnyNode::Upf(upf)) => upf.enforce_rates(),
                _ => {}
            }
        }
    }

    /// What gNBs have to learn, because phones that move can now go where nobody went before.
    fn new_neighbors(&self, all: &Scenario) -> Vec<(NodeId, NodeId, gnb::Neighbor)> {
        let cells = cells(all);
        let all_neighbors = all.neighbors();
        let gnbs = all.gnbs.iter().flat_map(|(name, gnb)| {
            neighbors(&all_neighbors, all, &cells, name)
                .map(|(other, neighbor)| (gnb_node(gnb.id), other, neighbor))
        });
        let new = gnbs.filter(|(gnb, other, _)| match self.sim.node(*gnb) {
            Some(AnyNode::Gnb(gnb)) => !gnb.has_neighbor(*other),
            _ => false,
        });
        new.collect()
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
fn directory(scenario: &Scenario, names: &BTreeMap<NodeId, String>) -> Directory {
    let servers = user_plane::servers(&scenario.network).into_iter();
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
    let mut names: BTreeMap<Name, Row> = others.gather();
    names.extend(phones.iter().map(|(name, row)| ((*name).clone(), *row)));
    names.extend(scenario.gnb_groups.iter().map(|(name, group)| {
        let first = gnb_node(group.first_id);
        let count = group.count;
        (name.clone(), Row { first, count })
    }));
    Directory {
        names,
        phones: phones.into_iter().map(|(_, row)| row).collect(),
        hosts: servers.map(|it| (it.name, it.address)).gather(),
    }
}

/// The phones that the core does not know, or not with their key.
fn refused(scenario: &Scenario, directory: &Directory) -> Result<ByPhone<()>, SetupError> {
    let is_refused = |subscription| subscription != Subscription::Valid;
    // Nor does the core let in who is in a device that its register does not allow.
    let eir = scenario.network.eir.as_ref();
    let is_prohibited = |name| eir.is_some_and(|eir| eir.prohibited.contains(name));
    let mut refused = ByPhone::default();
    for (name, phone) in &scenario.phones {
        if is_refused(phone.subscription) || is_prohibited(name) {
            refused.insert(directory.find(name)?, ());
        }
    }
    for (name, group) in &scenario.groups {
        let row = directory.find(name)?;
        let portions = group.portions.iter();
        let portions = portions.map(|portion| is_refused(portion.profile.subscription));
        let portions: Vec<_> = portions.collect();
        if is_prohibited(name) || portions.iter().all(|is_refused| *is_refused) {
            refused.insert(row, ());
        } else if portions.contains(&true) {
            // They can be anywhere in the group.
            let mix = group.mix(scenario.seed);
            let phones = (0..row.count).filter(|index| {
                portions
                    .get(mix.portion(*index))
                    .copied()
                    .unwrap_or_default()
            });
            for index in phones {
                refused.insert(Row::one(row.node(index)), ());
            }
        }
    }
    Ok(refused)
}

/// The data sessions that the traffic of phones uses.
fn traffic(
    scenario: &Scenario,
    directory: &Directory,
) -> Result<ByPhone<BTreeSet<PduSessionId>>, SetupError> {
    let mut found = ByPhone::default();
    for (name, group) in &scenario.groups {
        let sessions = group.portions.iter().map(|portion| {
            let streams = portion.profile.all_traffic();
            let streams = streams.flat_map(|(_, traffic)| traffic.streams.values());
            let sessions: BTreeSet<_> = streams.map(|it| it.session).gather();
            (!sessions.is_empty()).then_some(sessions)
        });
        let mix = group.mix(scenario.seed);
        found.insert_mixed(directory.find(name)?, mix, sessions.collect());
    }
    Ok(found)
}

/// The address of a node where captures show signaling: its identifier in the range that is
/// reserved for documentation (RFC 3849), so that it belongs to nobody.
#[must_use]
pub fn signaling_address(node: NodeId) -> Ipv6Addr {
    const PREFIX: u128 = 0x2001_0db8 << 96;
    Ipv6Addr::from_bits(PREFIX | u128::from(node.as_u64()))
}

/// The physical cell identity of each gNB, in their order.
fn physical_identities(gnbs: &BTreeMap<Name, GnbSection>) -> impl Iterator<Item = u16> {
    /// How many there are (TS 38.331 §6.3.2).
    const IDENTITIES: u16 = 1008;
    (0..IDENTITIES).cycle().take(gnbs.len())
}

/// What the keys of phones depend on, for each gNB. A network has many pairs of them, so nobody should look for
/// one cell among all.
fn cells(scenario: &Scenario) -> BTreeMap<&Name, gnb::Cell> {
    let gnbs = scenario
        .gnbs
        .iter()
        .zip(physical_identities(&scenario.gnbs));
    gnbs.map(|((name, gnb), pci)| {
        let radio = scenario.radio.as_ref().zip(gnb.site);
        // Without a radio model, no phone moves.
        let arfcn = radio.map_or(0, |(radio, site)| radio.channel_of(site));
        (name, gnb::Cell { pci, arfcn })
    })
    .gather()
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
    let public_key = public_key.prepared();
    ConcealmentKey::new(*id, public_key).expect("the number is not reserved")
}

/// The devices that the register of the scenario knows as not allowed, if it has one.
fn prohibited_devices(scenario: &Scenario) -> Result<Option<BTreeSet<Imei>>, InvalidIdentifier> {
    if scenario.network.eir.is_none() {
        return Ok(None);
    }
    let devices = scenario.with_prohibited_devices();
    let devices = devices.map(|supi| device(supi).map(Imeisv::imei));
    devices.collect::<Result<_, _>>().map(Some)
}

/// How many phones and data sessions the slices of a network take, where that has a limit.
fn slice_limits(network: &rusty_core_scenario::Network) -> Vec<(Snssai, nsacf::Limits)> {
    let slices = network.nsacf.iter().flat_map(|nsacf| &nsacf.slices);
    let limits = slices.map(|(slice, limits)| {
        let limits = nsacf::Limits {
            phones: limits.phones.map(NonZeroU32::get),
            sessions: limits.sessions.map(NonZeroU32::get),
        };
        (*slice, limits)
    });
    limits.collect()
}

/// The device that a simulated phone is in, which follows from its subscription. Its serial
/// number is a 1 and what the IMSI has after its first five digits, so that phones of one
/// network never share a device, also when their MSINs differ only in zeros at the front.
fn device(supi: Supi) -> Result<Imeisv, InvalidIdentifier> {
    let imsi = supi.without_prefix();
    let serial = format!("1{}", imsi.get(5..).unwrap_or_default());
    Imeisv::new(format!("00{serial:0>12}").parse()?, 0)
}

/// All phones of a scenario, with their names and identifiers.
fn phone_nodes<'a>(
    scenario: &Scenario,
    phones: &'a BTreeMap<Name, PhoneSection>,
    directory: &Directory,
) -> Result<Vec<(&'a Name, NodeId, Phone)>, SetupError> {
    let home_network_key = home_network_key(scenario);
    let concealment_key = home_network_key.as_ref().map(concealment_key);
    let mut movements = Movements::new(scenario);
    let apps = Apps::new(scenario, directory)?;
    let phones = phones.iter().map(|(name, phone)| {
        let does = (movements.of(phone), apps.of(phone.supi));
        let node = create_phone(scenario, phone, concealment_key.clone(), does)?;
        Ok((name, phone_node(phone.supi), node))
    });
    phones.collect()
}

/// The phone always has the right key. If the scenario wants a wrong one, the core
/// has it.
fn create_phone(
    scenario: &Scenario,
    phone: &PhoneSection,
    concealment_key: Option<ConcealmentKey>,
    (movement, does): (Option<ue::Movement>, Option<Does>),
) -> Result<Phone, SetupError> {
    let gnb = scenario
        .gnbs
        .get(&phone.gnb)
        .ok_or(SetupError::UnknownName)?;
    let SimKeys { k, opc } = SimKeys::derive(scenario.seed, phone.supi);
    let (traffic, habits) = does.map_or((None, None), |does| (Some(does.traffic), does.habits));
    Ok(Phone::new(ue::Config {
        gnb: gnb_node(gnb.id),
        supi: phone.supi,
        network: scenario.network.plmn,
        device: device(phone.supi)?,
        k,
        opc,
        concealment_key,
        slices: phone.requested_slices.clone(),
        // Without anything that is ever full, phones say what they always said.
        knows_full_slices: scenario.network.nsacf.is_some(),
        movement,
        enforces_rates: scenario.enforces_rates(),
        traffic,
        habits,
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
    let portions = groups.flat_map(Group::counts);
    let portions = portions.filter(|(_, count)| *count > 0);
    let moving = portions
        .filter_map(|(portion, count)| Some((portion.profile.mobility.as_ref()?.area(), count)));
    let all = moving
        .reduce(|(area, count), (other, more)| (area.union(other), count.saturating_add(more)));
    // Steps can send phones further.
    let steps = scenario
        .timeline
        .values()
        .filter_map(|step| match &step.what {
            What::Phones {
                action: Action::Move(mobility),
                ..
            } => Some(mobility.area()),
            _ => None,
        });
    if let Some((area, count)) = all {
        let area = steps.fold(area, Area::union);
        let count = usize::try_from(count).unwrap_or(usize::MAX);
        map.prepare(area, count.saturating_mul(FOR_EACH_PHONE).min(AT_MOST));
    }
    Some(map)
}

/// What a phone does by itself in its data sessions.
struct Does {
    /// Without streams if it has habits.
    traffic: ue::Traffic,
    habits: Option<ue::Habits>,
}

/// Makes the phones of a group with the same profile share their streams if they all have the same.
struct Apps<'a> {
    seed: u64,
    /// The time of day at the start of the run.
    starts_at: Duration,
    until: Time,
    portions: ByPhone<PortionApps<'a>>,
}

/// What the phones of a group with the same profile send.
struct PortionApps<'a> {
    host: Ipv4Addr,
    real_percent: u8,
    does: PortionDoes<'a>,
}

enum PortionDoes<'a> {
    /// These streams all the time.
    Same(&'a GroupTraffic, Option<Arc<[ue::App]>>),
    /// One behavior after the other.
    Turns(&'a GroupHabits, Option<Arc<ue::Plan>>),
}

impl<'a> Apps<'a> {
    fn new(scenario: &'a Scenario, directory: &Directory) -> Result<Self, SetupError> {
        let mut portions = ByPhone::default();
        for (name, group) in &scenario.groups {
            // If they are the same for all, any phone will do.
            let (seed, any) = (scenario.seed, group.first_supi);
            let of_group = group.portions.iter().map(|portion| {
                let does = match (&portion.profile.traffic, &portion.profile.habits) {
                    (Some(traffic), _) => {
                        let shared = traffic.is_the_same_for_all();
                        let shared = shared.then(|| apps(traffic, Source::Own, seed, any));
                        PortionDoes::Same(traffic, shared)
                    }
                    (None, Some(habits)) => {
                        let shared = habits.is_the_same_for_all();
                        PortionDoes::Turns(habits, shared.then(|| plan(habits, seed, any)))
                    }
                    (None, None) => return Ok(None),
                };
                // All behaviors have the same server.
                let traffic = portion.profile.all_traffic().next();
                let server = traffic.and_then(|(_, traffic)| traffic.server.as_ref());
                Ok(Some(PortionApps {
                    host: directory.host(server)?,
                    real_percent: traffic.map_or(100, |(_, traffic)| traffic.real_percent),
                    does,
                }))
            });
            let of_group = of_group.collect::<Result<_, SetupError>>()?;
            portions.insert_mixed(directory.find(name)?, group.mix(scenario.seed), of_group);
        }
        Ok(Self {
            seed: scenario.seed,
            starts_at: scenario.starts_at.unwrap_or_default(),
            until: Time::ZERO.after(scenario.traffic_end()),
            portions,
        })
    }

    fn of(&self, phone: Supi) -> Option<Does> {
        let PortionApps {
            host,
            real_percent,
            does,
        } = self.portions.get(phone_node(phone))?;
        let seed = self.seed;
        let (apps, habits) = match does {
            PortionDoes::Same(traffic, shared) => {
                let shared = shared.as_ref().map(Arc::clone);
                let own = || apps(traffic, Source::Own, seed, phone);
                (shared.unwrap_or_else(own), None)
            }
            PortionDoes::Turns(habits, shared) => {
                let shared = shared.as_ref().map(Arc::clone);
                let habits = ue::Habits {
                    plan: shared.unwrap_or_else(|| plan(habits, seed, phone)),
                    key: chance::bits("habits", seed, &phone),
                    starts_at: habits.time_of_phone(self.starts_at, seed, phone),
                };
                (Arc::default(), Some(habits))
            }
        };
        let traffic = ue::Traffic {
            host: *host,
            apps,
            key: traffic_key(seed, phone),
            real: chance::sends_real_packets(*real_percent, seed, &phone),
            until: self.until,
        };
        Some(Does { traffic, habits })
    }
}

/// The streams of this phone from this place in the file.
pub(crate) fn apps(
    traffic: &GroupTraffic,
    source: Source<'_>,
    seed: u64,
    phone: Supi,
) -> Arc<[ue::App]> {
    let streams = traffic.of_phone(source, seed, phone);
    streams
        .map(|(name, session, stream)| ue::App {
            name: name.as_str().into(),
            key: source.stream_key(name),
            session,
            stream,
        })
        .collect()
}

/// What this phone does one after the other.
fn plan(habits: &GroupHabits, seed: u64, phone: Supi) -> Arc<ue::Plan> {
    let behaviors = habits.behaviors.iter().map(|(name, behavior)| {
        let traffic = behavior.traffic.as_ref();
        let source = Source::Behavior(name.as_str());
        ue::Behavior {
            name: name.as_str().into(),
            // Nobody asks for it if it is absent.
            lasts: habits.lasts(name, seed, phone).unwrap_or(u64::MAX),
            apps: traffic.map_or_else(Arc::default, |it| apps(it, source, seed, phone)),
            misbehaves: (behavior.misbehave).map(|it| (way_to_misbehave(it.how), it.every)),
        }
    });
    let place = |name: &Name| {
        let place = habits.behaviors.keys().position(|other| other == name);
        u8::try_from(place?).ok()
    };
    let parts = habits.parts.iter().map(|part| ue::Part {
        name: part.name.as_ref().map(|name| name.as_str().into()),
        from: part.from,
        spend: (part.spend.iter())
            .filter_map(|(name, share)| Some((place(name)?, *share)))
            .collect(),
    });
    Arc::new(ue::Plan {
        behaviors: behaviors.collect(),
        parts: parts.collect(),
    })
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
            let broadcast = self.gnbs.values().map(|gnb| gnb::cell_identity(gnb.id));
            Arc::new(ue::Cells {
                map: map.clone(),
                gnbs: gnbs.collect(),
                lowest: Level::from_hundredths(i32::from(radio.lowest_level) * 100),
                senders: self.gnbs.values().map(|gnb| gnb_node(gnb.id)).collect(),
                areas: areas.collect(),
                identities: physical_identities(self.gnbs).collect(),
                cell_identities: broadcast.collect(),
            })
        });
        Some(ue::Movement {
            route: movement.route.clone(),
            cells: Arc::clone(cells),
            measure_every: radio.measure_every,
            handover: radio.handover,
            can_use_two: movement.can_use_two,
            second: radio.second_gnb.filter(|_| movement.can_use_two),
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
        if !is_phone(node) {
            return node.fmt(f);
        }
        // The reverse of `phone_node`.
        let length = usize::try_from(node.group() >> 18 & 0x0F).unwrap_or_default();
        let value = u64::from(node.group() & 0x3_FFFF) << 32 | u64::from(node.index());
        write!(f, "imsi-{value:0length$}")
    }
}

const fn is_phone(node: NodeId) -> bool {
    node.group() & FIRST_PHONE_GROUP != 0
}

/// The permanent identity of a node that is a phone.
#[must_use]
pub fn phone_supi(node: NodeId) -> Option<Supi> {
    is_phone(node).then(|| supi(node))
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

/// What the core lets gNBs do with quiet phones.
fn rest(scenario: &Scenario) -> rusty_core_amf::Rest {
    if scenario.network.report_rests {
        rusty_core_amf::Rest::Reported
    } else if scenario.gnbs.values().any(|gnb| gnb.rest_after.is_some()) {
        rusty_core_amf::Rest::Yes
    } else {
        rusty_core_amf::Rest::No
    }
}

/// The gNBs to which phones can go from this one.
fn neighbors<'a>(
    all: &rusty_core_scenario::Neighbors<'a>,
    scenario: &'a Scenario,
    cells: &'a BTreeMap<&Name, gnb::Cell>,
    name: &'a Name,
) -> impl Iterator<Item = (NodeId, gnb::Neighbor)> {
    all.of(name).filter_map(|(other, has_xn)| {
        let gnb = scenario.gnbs.get(other)?;
        let neighbor = gnb::Neighbor {
            plmn: scenario.network.plmn,
            id: gnb.id,
            cell: *cells.get(other)?,
            tracking_area: gnb.tracking_area,
            has_xn,
        };
        Some((gnb_node(gnb.id), neighbor))
    })
}

/// What functions do while they are full.
fn defenses(scenario: &Scenario) -> Defenses {
    let functions = &scenario.limits.functions;
    let of = |name: &str, key: fn(&FunctionLimits) -> Option<Duration>, usual| {
        let mut named = functions.iter().filter(|(other, _)| other.as_str() == name);
        let written = named.next().and_then(|(_, limits)| key(limits));
        Some(written.unwrap_or(usual)).filter(|time| !time.is_zero())
    };
    let tell_others = functions
        .iter()
        .filter_map(|(name, limits)| Some((name.as_str().to_owned(), limits.tell_others?)));
    Defenses {
        amf_back_off: of(AMF_NAME, |amf| amf.back_off, BACK_OFF),
        ask_gnbs: of(AMF_NAME, |amf| amf.ask_gnbs, ASK_GNBS),
        smf_back_off: of(SMF_NAME, |smf| smf.back_off, BACK_OFF),
        tell_others: tell_others.collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");

    /// The traffic of each phone of a group, by its number.
    fn traffic_of(yaml: &str, group: &str) -> BTreeMap<u32, ue::Traffic> {
        let scenario = Scenario::parse(yaml).unwrap();
        let directory = directory(&scenario, &BTreeMap::new());
        let apps = Apps::new(&scenario, &directory).unwrap();
        let group = &scenario.groups[group];
        let phones = (0..group.count).map(|index| {
            let phone = group.first_supi.plus(index).unwrap();
            (index + 1, apps.of(phone).unwrap().traffic)
        });
        phones.collect()
    }

    /// The numbers of those that send real packets.
    fn real(yaml: &str) -> BTreeSet<u32> {
        let all = traffic_of(yaml, "people").into_iter();
        let real = all.filter(|(_, traffic)| traffic.real);
        real.map(|(number, _)| number).collect()
    }

    /// With 4,000 phones, a tenth is 400, give or take 19 (one standard deviation).
    #[test]
    fn the_share_of_real_packets_is_kept() {
        let many = |share: &str| {
            let yaml = TRAFFIC.replace("count: 20", "count: 4000");
            // The other groups need identities that are still free.
            let yaml = yaml.replace("000001001", "000009001");
            let yaml = yaml.replace("000002001", "000009101");
            real(&yaml.replace("\"10%\"", share))
        };
        let tenth = many("\"10%\"");
        assert!((320..=480).contains(&tenth.len()), "{}", tenth.len());
        assert_eq!(many("\"0%\"").len(), 0);
        assert_eq!(many("\"100%\"").len(), 4000);
        // Whoever sends real packets also does with a larger share.
        assert!(tenth.is_subset(&many("\"50%\"")));

        let absent = TRAFFIC.replace("    real_packets: \"10%\"\n", "");
        assert_eq!(real(&absent).len(), 20);
    }

    /// Which phones do so is part of the result of a seed, so change it only on purpose.
    /// Computed with Python.
    #[test]
    fn the_choice_of_phones_stays_the_same_between_versions() {
        assert_eq!(real(TRAFFIC), [13, 17].into());
    }

    #[test]
    fn phones_share_streams_unless_they_draw_their_own() {
        let people = traffic_of(TRAFFIC, "people");
        assert!(
            people
                .values()
                .all(|it| Arc::ptr_eq(&it.apps, &people[&1].apps))
        );
        assert_ne!(people[&1].key, people[&2].key);

        let yaml = TRAFFIC.replace("every: 5s", "every: {from: 5s, to: 9s}");
        let meters = traffic_of(&yaml, "meters");
        assert_ne!(meters[&1].apps, meters[&2].apps);
        // Nobody else changes that.
        let more = yaml
            .replace("count: 30", "count: 31")
            .replace("cameras", "aliens");
        assert_eq!(traffic_of(&more, "meters")[&2], meters[&2]);
        assert_eq!(traffic_of(&more, "people"), people);
    }

    #[test]
    fn imsis_that_differ_in_zeros_have_their_own_devices() {
        let of = |imsi: &str| device(imsi.parse().unwrap()).unwrap().to_string();
        assert_eq!(of("imsi-001010000000001"), "imeisv-0001000000000100");
        assert_eq!(of("imsi-00101000000001"), "imeisv-0000100000000100");
    }
}
