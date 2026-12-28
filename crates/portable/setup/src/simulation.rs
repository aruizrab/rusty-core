use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::mem;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU8;
use std::slice;
use std::sync::Arc;
use std::time::Duration;

use rusty_core_amf as amf;
use rusty_core_codec::{
    nas::{GmmCause, sm::SmCause},
    ngap::{EncodeError, InvalidElement, NodeName, TunnelAddress},
    session::SessionType,
};
use rusty_core_gnb::{self as gnb, Gnb};
use rusty_core_node::{NodeId, Time};
use rusty_core_nssf as nssf;
use rusty_core_pcf as pcf;
use rusty_core_radio::RadioMap;
use rusty_core_scenario::{
    self as scenario, Action, Gnb as GnbSection, MisbehaviorKind, Name, Network,
    Phone as PhoneSection, PolicyChange, Radio, Scenario, Subscription,
};
use rusty_core_sim::{DuplicateNode, Sim};
use rusty_core_smf as smf;
use rusty_core_types::{GnbId, Imei, Imeisv, InvalidIdentifier, PduSessionId, Plmn, Supi, Tai};
use rusty_core_udm::{HomeNetworkKey, InvalidSlices};
use rusty_core_ue::{self as ue, Command, ConcealmentKey, Phone, WrongNetwork};
use rusty_core_upf::Gnbs;

use crate::{
    AnyNode, Between, Faults, SimKeys,
    core::{
        AMF, AMF_NAME, AUSF_NAME, Core, EIR_NAME, NSSF, NSSF_NAME, PCF, PCF_NAME, SMF, SMF_NAME,
        UDM_NAME, UPF, UPF_NAME,
    },
    home_network_key,
    measurements::Measurements,
    nas_ciphering, subscribers,
    timeline::{Step, Timeline},
    user_plane::{self, EPOCH, HOST, UPF_ADDRESS, n4_address_of_smf},
};

/// What makes the steps of the scenario happen.
const TIMELINE: NodeId = NodeId::new(0, 0);
const TIMELINE_NAME: &str = "timeline";

/// Why the network removes a phone. The phone then stays away until it is told to register
/// (TS 24.501 §5.5.2.3.2).
const REMOVED: GmmCause = GmmCause::ServicesNotAllowed;

/// Why the network releases a data session. The phone may open another one right away.
const RELEASED: SmCause = SmCause::RegularDeactivation;

/// gNB IDs of different sizes can have the same value, so each size, from 22 to
/// 32 bits, is a group of its own.
const FIRST_GNB_GROUP: u32 = 100;

/// Phones fill the groups from this one up to twice its number.
const FIRST_PHONE_GROUP: u32 = 1 << 22;

/// The lowest number of a data session.
const FIRST_SESSION: PduSessionId = match PduSessionId::new(1) {
    Ok(session) => session,
    Err(_) => panic!("1 is a valid number"),
};

/// A run that is ready to start.
#[derive(Clone)]
pub struct Simulation {
    /// The nodes, none of which has started.
    pub sim: Sim<AnyNode, Between>,
    /// What to call each node in front of people.
    pub names: BTreeMap<NodeId, String>,
    /// The addresses of the nodes that have one on N3 or N4.
    pub addresses: BTreeMap<NodeId, Ipv4Addr>,
    /// The phones that should be registered when the run ends. No other phone
    /// should be.
    pub registered_at_end: BTreeSet<NodeId>,
    /// The data sessions that should be open when the run ends, with their phones. No
    /// other one should be.
    pub sessions_at_end: BTreeSet<(NodeId, PduSessionId)>,
    /// How many pings of each phone should be answered: those over a data session that is
    /// open then, and that the phone does not lose at the same moment. A phone without any is
    /// absent.
    pub answered_pings: BTreeMap<NodeId, u64>,
    /// The phones of which nobody can say in which state they are at the end, because they
    /// misbehaved after they last registered, or because all of their slices go away at times.
    pub unpredictable: BTreeSet<NodeId>,
    /// The phones of which nobody can say how many pings are answered, because they sent some
    /// in such a state, because of their slices, or at the very moment when they started to misbehave.
    pub uncounted_pings: BTreeSet<NodeId>,
    /// The names of the faults, each at the place of its number.
    pub faults: Vec<String>,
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
        check_names(scenario, &phones)?;
        let network = &scenario.network;
        let mut simulation = Self {
            sim: Sim::with_hook(scenario.seed, Between::default()),
            names: BTreeMap::new(),
            addresses: BTreeMap::from([(SMF, n4_address_of_smf(UPF_ADDRESS)), (UPF, UPF_ADDRESS)]),
            registered_at_end: BTreeSet::new(),
            sessions_at_end: BTreeSet::new(),
            answered_pings: BTreeMap::new(),
            unpredictable: BTreeSet::new(),
            uncounted_pings: BTreeSet::new(),
            faults: scenario.faults.keys().map(ToString::to_string).collect(),
        };

        let home_network_key = home_network_key(scenario);
        let concealment_key = home_network_key.as_ref().map(concealment_key);
        let core = Core {
            plmn: network.plmn,
            slices: &network.slices,
            has_nssf: network.nssf.is_some(),
            has_pcf: network.pcf.is_some(),
            prohibited_devices: prohibited_devices(scenario)?,
            ciphering: nas_ciphering(scenario),
            periodic_update: network.periodic_update,
            subscribers: subscribers(scenario)?,
            home_network_keys: home_network_key.into_iter().collect(),
            allowed_gnbs: None,
            limits: None,
            gnbs: addresses_of_gnbs(scenario),
            checks_senders: false,
            upf_address: UPF_ADDRESS,
            epoch: EPOCH,
        };
        for (id, name, node) in core.nodes()? {
            simulation.add(id, name, node)?;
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
                upfs: BTreeMap::from([(UPF_ADDRESS, UPF)]),
                inactivity_timer: gnb.inactivity_timer,
                neighbors: neighbors.collect(),
            })?;
            let id = gnb_node(gnb.id);
            simulation.add(id, name.as_str(), AnyNode::Gnb(Box::new(node)))?;
            simulation.addresses.insert(id, gnb_address(number));
        }
        let steps = scenario.timeline.iter();
        let misbehaving = steps.filter(|step| matches!(step.action, Action::Misbehave(_)));
        let misbehaving: BTreeSet<_> = misbehaving.map(|step| &step.phone).collect();
        let mut movements = Movements::new(scenario);
        for (name, phone) in &phones {
            let movement = movements.of(phone);
            let mut node = create_phone(scenario, phone, concealment_key.clone(), movement)?;
            if misbehaving.contains(name) {
                node.remember();
            }
            let node = AnyNode::Phone(Box::new(node));
            simulation.add(phone_node(phone.supi), name.as_str(), node)?;
        }
        let prohibited = network.eir.as_ref();
        let (by_operator, planned) = (operator_steps(network), scenario.every_step());
        simulation.add_timeline(by_operator, planned, &phones, prohibited)?;
        simulation.expect_outages(network, &phones);
        let faults = Faults::new(
            &scenario.faults,
            scenario.seed,
            &simulation.sim,
            &simulation.names,
            AMF,
        )?;
        *simulation.sim.hook_mut() = Between {
            faults,
            measurements: Measurements::new(
                &network.slices,
                scenario.capture.measure_every,
                Some(scenario.stop.at),
            ),
        };
        Ok(simulation)
    }

    /// Adds what makes the steps happen, unless there are none.
    fn add_timeline(
        &mut self,
        by_operator: Vec<Step>,
        planned: Vec<scenario::Step>,
        phones: &BTreeMap<Name, PhoneSection>,
        prohibited: Option<&scenario::Eir>,
    ) -> Result<(), SetupError> {
        // At the same time, these come first.
        let mut steps = by_operator;
        let mut last = LastSteps::default();
        let mut now = Duration::ZERO;
        for step in planned {
            if step.at != now {
                self.expect_answers(mem::take(&mut last.pings));
                now = step.at;
            }
            let phone = phones.get(&step.phone);
            let phone = phone.ok_or(SetupError::UnknownName)?;
            let node = phone_node(phone.supi);
            let is_valid = may_register(phone, prohibited);
            // It has lost its sessions, and does not ask for new ones before it is registered.
            let is_registering = last.registrations.get(&node) == Some(&step.at);
            let mut target = node;
            let command = match &step.action {
                Action::Register => {
                    self.unpredictable.remove(&node);
                    // It starts without any session.
                    self.expect_gone(node);
                    last.registrations.insert(node, step.at);
                    if is_valid {
                        self.registered_at_end.insert(node);
                    }
                    Command::Register.into()
                }
                Action::Deregister => {
                    self.expect_gone(node);
                    Command::Deregister.into()
                }
                Action::SwitchOff => {
                    self.expect_gone(node);
                    Command::SwitchOff.into()
                }
                Action::NetworkDeregister => {
                    // The AMF hears of the removal before a registration that starts at the
                    // same time, which then goes on (TS 24.501 §5.5.2.3.5 d).
                    if !is_registering {
                        self.expect_gone(node);
                    }
                    target = AMF;
                    amf::Command::Deregister {
                        supi: phone.supi,
                        cause: REMOVED,
                    }
                    .into()
                }
                Action::OpenSession(open) => {
                    let session = (node, open.session);
                    // A phone does not open a session again that it has, also if it loses it at
                    // the same time. If it only just started to register, it has none.
                    if self.registered_at_end.contains(&node)
                        && (is_registering || last.closings.get(&session) != Some(&step.at))
                        && self.sessions_at_end.insert(session)
                    {
                        last.openings.insert(session, step.at);
                    }
                    open_session(open).into()
                }
                Action::CloseSession(session) => {
                    if is_registering {
                        // The phone has not asked for it yet, and does not any more.
                        self.sessions_at_end.remove(&(node, *session));
                    } else {
                        // A phone does not close a session that it only just asked for.
                        self.expect_closed((node, *session), step.at, &mut last);
                    }
                    Command::CloseSession(*session).into()
                }
                Action::NetworkCloseSession(session) => {
                    // The SMF hears of the release before a request that a phone sends at the
                    // same time.
                    self.expect_closed((node, *session), step.at, &mut last);
                    target = SMF;
                    smf::Command::ReleaseSession {
                        supi: phone.supi,
                        session: *session,
                        cause: RELEASED,
                    }
                    .into()
                }
                Action::Ping(session) => {
                    let key = (node, *session);
                    // A session that the phone only just asked for is not open yet.
                    let is_new = last.openings.get(&key) == Some(&step.at);
                    if self.expect_answer(key) && !is_new {
                        *last.pings.entry(key).or_default() += 1;
                    }
                    let (session, to) = (*session, HOST);
                    Command::Ping { session, to }.into()
                }
                Action::StartTraffic(traffic) => start_traffic(traffic).into(),
                Action::Misbehave(misbehavior) => {
                    self.expect_anything(node);
                    misbehave(*misbehavior).into()
                }
            };
            self.expect_lost_answers(node, &mut last.pings);
            steps.push(Step {
                at: step.at,
                node: target,
                command,
            });
        }
        self.expect_answers(last.pings);
        if steps.is_empty() {
            return Ok(());
        }
        let timeline = AnyNode::Timeline(Timeline::new(steps));
        self.add(TIMELINE, TIMELINE_NAME, timeline)?;
        Ok(())
    }

    /// A phone loses its data sessions when their slice goes away, and cannot register while none
    /// of its slices is there. Nobody can say here when that happens. If the slice in which the
    /// phone opens sessions never goes away, neither happens.
    fn expect_outages(&mut self, network: &Network, phones: &BTreeMap<Name, PhoneSection>) {
        let outages = network.nssf.iter().flat_map(|nssf| &nssf.outages);
        let affected: BTreeSet<_> = outages.map(|outage| outage.slice).collect();
        if affected.is_empty() {
            return;
        }
        for phone in phones.values() {
            let subscribed = phone.slice.as_ref().map(slice::from_ref);
            let subscribed = subscribed.unwrap_or(&network.slices);
            let default = subscribed.first();
            let requested = phone.requested_slices.iter();
            let requested = requested.filter(|slice| subscribed.contains(slice));
            // The default one if the phone gets it, or else the lowest one.
            let first = requested.min_by_key(|slice| (default != Some(slice), **slice));
            if first
                .or(default)
                .is_some_and(|slice| affected.contains(slice))
            {
                let node = phone_node(phone.supi);
                self.expect_anything(node);
                self.uncounted_pings.insert(node);
            }
        }
    }

    /// The phone or the network closes a data session, unless it is only just being opened.
    fn expect_closed(
        &mut self,
        session: (NodeId, PduSessionId),
        at: Duration,
        last: &mut LastSteps,
    ) {
        let is_new = last.openings.get(&session) == Some(&at);
        if !is_new && self.sessions_at_end.remove(&session) {
            last.closings.insert(session, at);
        }
    }

    /// The phone sends a ping. Returns whether it has the data session, so that an answer comes
    /// if nothing gets in the way.
    fn expect_answer(&mut self, (phone, session): (NodeId, PduSessionId)) -> bool {
        if self.unpredictable.contains(&phone) {
            self.uncounted_pings.insert(phone);
        }
        self.sessions_at_end.contains(&(phone, session))
    }

    /// Nothing got in the way of these pings at the moment when they were sent.
    fn expect_answers(&mut self, pings: BTreeMap<(NodeId, PduSessionId), u64>) {
        for ((phone, _), count) in pings {
            *self.answered_pings.entry(phone).or_default() += count;
        }
    }

    /// Forgets the pings of this moment whose data session the last step of the phone ended.
    /// The phone does everything that it is told at one moment before any answer arrives.
    fn expect_lost_answers(
        &mut self,
        phone: NodeId,
        pings: &mut BTreeMap<(NodeId, PduSessionId), u64>,
    ) {
        let own = pings.range((phone, FIRST_SESSION)..);
        let own = own.take_while(|((other, _), _)| *other == phone);
        let lost = own.filter(|(session, _)| !self.sessions_at_end.contains(session));
        let lost: Vec<_> = lost.map(|(session, _)| *session).collect();
        for session in lost {
            pings.remove(&session);
            // Only some misbehavior makes the phone lose the answer.
            if self.unpredictable.contains(&phone) {
                self.uncounted_pings.insert(phone);
            }
        }
    }

    /// The phone misbehaves, so nothing is certain until it registers again.
    fn expect_anything(&mut self, phone: NodeId) {
        self.expect_gone(phone);
        self.unpredictable.insert(phone);
    }

    /// The phone is not registered after a step, and has no session.
    fn expect_gone(&mut self, phone: NodeId) {
        self.registered_at_end.remove(&phone);
        self.expect_no_sessions(phone);
    }

    /// Forgets the data sessions of one phone. It does not look at those of the others,
    /// because there can be hundreds of thousands.
    fn expect_no_sessions(&mut self, phone: NodeId) {
        let sessions = self.sessions_at_end.range((phone, FIRST_SESSION)..);
        let own = sessions.take_while(|(other, _)| *other == phone);
        let own: Vec<_> = own.copied().collect();
        for session in own {
            self.sessions_at_end.remove(&session);
        }
    }

    fn add(&mut self, id: NodeId, name: &str, node: AnyNode) -> Result<(), DuplicateNode> {
        self.sim.insert(id, node, Time::ZERO)?;
        self.names.insert(id, name.to_owned());
        Ok(())
    }
}

/// When the last steps of a kind were, because some have another effect if they come at the same
/// time.
#[derive(Default)]
struct LastSteps {
    registrations: BTreeMap<NodeId, Duration>,
    openings: BTreeMap<(NodeId, PduSessionId), Duration>,
    closings: BTreeMap<(NodeId, PduSessionId), Duration>,
    /// How many pings of this moment should be answered.
    pings: BTreeMap<(NodeId, PduSessionId), u64>,
}

/// What the operator of the NSSF does.
fn outages(nssf: Option<&scenario::Nssf>) -> Vec<Step> {
    let outages = nssf.into_iter().flat_map(|nssf| &nssf.outages);
    let mut steps = Vec::new();
    for outage in outages {
        let (slice, areas) = (outage.slice, outage.tracking_areas.clone());
        if let Some(until) = outage.until {
            let areas = areas.clone();
            steps.push((until, nssf::Command::Restore { slice, areas }));
        }
        steps.push((outage.from, nssf::Command::Withdraw { slice, areas }));
    }
    // What comes back does so first, because the same slice can go away again at that time.
    steps.sort_by_key(|(at, command)| (*at, matches!(command, nssf::Command::Withdraw { .. })));
    let steps = steps.into_iter().map(|(at, command)| Step {
        at,
        node: NSSF,
        command: command.into(),
    });
    steps.collect()
}

/// What the operator of the PCF does.
fn policy_changes(pcf: Option<&scenario::Pcf>) -> Vec<Step> {
    let changes = pcf.map_or_default(|pcf| &pcf.changes[..]);
    let mut steps = Vec::new();
    let mut step = |at, command: pcf::Command| {
        steps.push(Step {
            at,
            node: PCF,
            command: command.into(),
        });
    };
    for change in changes {
        let slice = change.slice;
        let what = pcf::Change {
            uplink: change.uplink,
            downlink: change.downlink,
            five_qi: change.five_qi,
        };
        let command = pcf::Command::Change {
            slice,
            change: what,
        };
        step(change.from, command);
        // If the next change starts at once, it replaces this one.
        let is_next = |next: &PolicyChange| next.slice == slice && Some(next.from) == change.until;
        if let Some(until) = change.until
            && !changes.iter().any(is_next)
        {
            step(until, pcf::Command::Revert { slice });
        }
    }
    steps
}

/// What the operators of core functions do, in order.
fn operator_steps(network: &Network) -> Vec<Step> {
    let mut steps = outages(network.nssf.as_ref());
    steps.extend(policy_changes(network.pcf.as_ref()));
    steps.sort_by_key(|step| step.at);
    steps
}

fn open_session(open: &scenario::OpenSession) -> Command {
    Command::OpenSession {
        session: open.session,
        session_type: session_type(open.session_type),
        dnn: open.dnn.clone(),
    }
}

fn start_traffic(traffic: &scenario::Traffic) -> Command {
    Command::StartTraffic {
        session: traffic.session,
        to: HOST,
        traffic: ue::Traffic {
            every: traffic.every,
            timing: match traffic.timing {
                scenario::Timing::Random => ue::Timing::Random,
                scenario::Timing::Steady => ue::Timing::Steady,
            },
            uplink: traffic.uplink,
            downlink: traffic.downlink,
            real: traffic.real,
        },
        until: Time::ZERO.after(traffic.until),
    }
}

const fn misbehave(misbehavior: scenario::Misbehavior) -> Command {
    Command::Misbehave {
        how: match misbehavior.how {
            MisbehaviorKind::Replay => ue::Misbehavior::Replay,
            MisbehaviorKind::Flood => ue::Misbehavior::Flood,
            MisbehaviorKind::Malformed => ue::Misbehavior::Malformed,
            MisbehaviorKind::WrongKeys => ue::Misbehavior::WrongKeys,
        },
        count: misbehavior.count,
        every: misbehavior.every,
    }
}

const fn session_type(session_type: scenario::SessionType) -> SessionType {
    match session_type {
        scenario::SessionType::Ipv4 => SessionType::Ipv4,
        scenario::SessionType::Ipv6 => SessionType::Ipv6,
        scenario::SessionType::Ipv4v6 => SessionType::Ipv4v6,
        scenario::SessionType::Ethernet => SessionType::Ethernet,
        scenario::SessionType::Unstructured => SessionType::Unstructured,
    }
}

/// The address of a node where captures show signaling: its identifier in the range that is
/// reserved for documentation (RFC 3849), so that it belongs to nobody.
#[must_use]
pub fn signaling_address(node: NodeId) -> Ipv6Addr {
    const PREFIX: u128 = 0x2001_0db8 << 96;
    Ipv6Addr::from_bits(PREFIX | u128::from(node.as_u64()))
}

/// What the keys of phones depend on. Cells are numbered in the order of the gNBs.
fn cell(scenario: &Scenario, gnb: &Name) -> gnb::Cell {
    /// How many identities there are (TS 38.331 §6.3.2).
    const IDENTITIES: usize = 1008;
    let number = scenario.gnbs.keys().position(|other| other == gnb);
    let pci = number.unwrap_or_default() % IDENTITIES;
    gnb::Cell {
        pci: u16::try_from(pci).unwrap_or_default(),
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

/// Whether the network lets the phone in: its key is right, and its device is allowed.
fn may_register(phone: &PhoneSection, prohibited: Option<&scenario::Eir>) -> bool {
    phone.subscription == Subscription::Valid
        && !prohibited.is_some_and(|eir| eir.prohibited.contains(&phone.supi))
}

/// The devices that the register of the scenario knows as not allowed, if it has one.
fn prohibited_devices(scenario: &Scenario) -> Result<Option<BTreeSet<Imei>>, InvalidIdentifier> {
    let Some(eir) = &scenario.network.eir else {
        return Ok(None);
    };
    let devices = eir
        .prohibited
        .iter()
        .map(|supi| device(*supi).map(Imeisv::imei));
    devices.collect::<Result<_, _>>().map(Some)
}

/// The device that a simulated phone is in, which follows from its subscription. Its serial
/// number is a 1 and what the IMSI has after its first five digits, so that phones of one
/// network never share a device, also when their MSINs differ only in zeros at the front.
fn device(supi: Supi) -> Result<Imeisv, InvalidIdentifier> {
    let imsi = supi.without_prefix();
    let serial = format!("1{}", imsi.get(5..).unwrap_or_default());
    Imeisv::new(format!("00{serial:0>12}").parse()?, 0)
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
        device: device(phone.supi)?,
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
fn phone_node(supi: Supi) -> NodeId {
    let digits = supi.without_prefix();
    let (length, value) = digits.bytes().fold((0, 0), |(length, value), digit| {
        (length + 1, value * 10 + u64::from(digit & 0x0F))
    });
    let [_, _, _, _, low @ ..] = value.to_be_bytes();
    let [high @ .., _, _, _, _] = value.to_be_bytes();
    let group = FIRST_PHONE_GROUP | length << 18 | u32::from_be_bytes(high);
    NodeId::new(group, u32::from_be_bytes(low))
}

/// People tell nodes apart by name in the output and in a capture, so no two may
/// share one.
fn check_names(
    scenario: &Scenario,
    phones: &BTreeMap<Name, PhoneSection>,
) -> Result<(), SetupError> {
    let core = [
        TIMELINE_NAME,
        AMF_NAME,
        AUSF_NAME,
        UDM_NAME,
        SMF_NAME,
        UPF_NAME,
        user_plane::INTERNET,
    ];
    let mut names = scenario.gnbs.keys().chain(phones.keys());
    let taken = names.find(|name| {
        let both = scenario.gnbs.contains_key(*name) && phones.contains_key(*name);
        let is_nssf = scenario.network.nssf.is_some() && name.as_str() == NSSF_NAME;
        let is_pcf = scenario.network.pcf.is_some() && name.as_str() == PCF_NAME;
        let is_eir = scenario.network.eir.is_some() && name.as_str() == EIR_NAME;
        both || is_nssf || is_pcf || is_eir || core.contains(&name.as_str())
    });
    taken.map_or(Ok(()), |name| Err(SetupError::NameInUse(name.clone())))
}

/// Why a scenario cannot run.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SetupError {
    /// Something refers to a gNB or a phone that does not exist.
    UnknownName,
    /// A gNB or a phone has the name of another node.
    NameInUse(Name),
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
            Self::NameInUse(name) => write!(
                f,
                "two nodes would be called `{}`, so give the gNB or phone another name",
                name.as_str()
            ),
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

/// Where the UPF finds each gNB.
fn addresses_of_gnbs(scenario: &Scenario) -> Gnbs {
    let gnbs = scenario.gnbs.values().zip(0..);
    let gnbs = gnbs.map(|(gnb, number)| (gnb_address(number), gnb_node(gnb.id)));
    Gnbs::Listed(gnbs.collect())
}

#[cfg(test)]
mod tests {
    use super::device;

    #[test]
    fn imsis_that_differ_in_zeros_have_their_own_devices() {
        let of = |imsi: &str| device(imsi.parse().unwrap()).unwrap().to_string();
        assert_eq!(of("imsi-001010000000001"), "imeisv-0001000000000100");
        assert_eq!(of("imsi-00101000000001"), "imeisv-0000100000000100");
    }
}
