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
use rusty_core_node::{EventId, NodeId, Observer, Time};
use rusty_core_radio::RadioMap;
use rusty_core_scenario::{
    self as scenario, Action, Added, Gnb as GnbSection, MisbehaviorKind, Name, NamedStep,
    Phone as PhoneSection, PhoneStep, Radio, Scenario, Subscription, What,
};
use rusty_core_sim::{DuplicateNode, Report, Sim};
use rusty_core_smf as smf;
use rusty_core_types::{GnbId, InvalidIdentifier, PduSessionId, Plmn, Supi, Tai};
use rusty_core_udm::{HomeNetworkKey, InvalidSlices};
use rusty_core_ue::{self as ue, Command, ConcealmentKey, Phone, WrongNetwork};

use crate::{
    AnyNode, Between, Event, Faults, Message, SimKeys,
    core::{AMF, Core, SMF, UDM, UPF},
    home_network_key,
    measurements::Measurements,
    nas_ciphering, subscribers,
    timeline::{self, Change, TIMELINE, TIMELINE_NAME, Timeline},
    user_plane::{self, EPOCH, HOST, N4_ADDRESS_OF_SMF},
};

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
    /// The phones of which nobody can say how much of their traffic arrives, because they left the
    /// network, lost the data session or misbehaved while they had some, or before it started.
    pub uncounted_traffic: BTreeSet<NodeId>,
    /// The phones that the core should not serve, because their subscription is not valid.
    pub refused: BTreeSet<NodeId>,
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
        let mut simulation = Self::without_phones(scenario)?;
        simulation.refuse(&phones);
        let steps = scenario.every_step();
        let misbehaving = steps.iter();
        let misbehaving = misbehaving.filter(|step| matches!(step.action, Action::Misbehave(_)));
        let misbehaving: BTreeSet<_> = misbehaving.map(|step| step.phone.clone()).collect();
        for (name, id, mut node) in phone_nodes(scenario, &phones)? {
            if misbehaving.contains(name) {
                node.remember();
            }
            simulation.add(id, name.as_str(), AnyNode::Phone(Box::new(node)))?;
        }
        if !scenario.timeline.is_empty() {
            simulation.names.insert(TIMELINE, TIMELINE_NAME.to_owned());
        }
        let commands = simulation.plan(
            steps,
            |name| {
                let phone = phones.get(name)?;
                Some((phone.supi, phone.subscription))
            },
            &hosts(&scenario.network),
        )?;
        simulation.expect_outages(scenario, &phones);
        let (timeline, faults) = simulation.steps_of(scenario, 0, &simulation.sim)?;
        *simulation.sim.hook_mut() = Between {
            timeline: timeline.ready(commands, Time::ZERO),
            faults,
            measurements: Measurements::new(
                &scenario.network.slices,
                (simulation.names.keys().copied()).filter(|node| node.group() == UPF.group()),
                scenario.capture.measure_every,
                Some(scenario.stop.at),
            ),
        };
        Ok(simulation)
    }

    /// The core and the gNBs. No step does anything, and nothing is measured.
    fn without_phones(scenario: &Scenario) -> Result<Self, SetupError> {
        let network = &scenario.network;
        let mut simulation = Self {
            sim: Sim::with_hook(scenario.seed, Between::default()),
            names: BTreeMap::new(),
            addresses: BTreeMap::from([(SMF, N4_ADDRESS_OF_SMF)]),
            registered_at_end: BTreeSet::new(),
            sessions_at_end: BTreeSet::new(),
            answered_pings: BTreeMap::new(),
            unpredictable: BTreeSet::new(),
            uncounted_pings: BTreeSet::new(),
            uncounted_traffic: BTreeSet::new(),
            refused: BTreeSet::new(),
            steps: scenario.named_steps(),
        };

        let home_network_key = home_network_key(scenario);
        let gnbs = scenario.gnbs.iter().zip(0..).map(|((name, gnb), number)| {
            let place = (gnb_node(gnb.id), gnb.id, gnb_address(number));
            (name, place)
        });
        let servers = user_plane::servers(network);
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
                neighbors: neighbors(scenario, name).collect(),
            })?;
            let id = gnb_node(gnb.id);
            simulation.add(id, name.as_str(), AnyNode::Gnb(Box::new(node)))?;
            simulation.addresses.insert(id, gnb_address(number));
        }
        Ok(simulation)
    }

    /// Notes which of these new phones the core should not serve.
    fn refuse(&mut self, phones: &BTreeMap<Name, PhoneSection>) {
        let refused = phones.values();
        let refused = refused.filter(|phone| phone.subscription != Subscription::Valid);
        self.refused
            .extend(refused.map(|phone| phone_node(phone.supi)));
    }

    /// The steps, and what they tell, that have not happened yet: when, the number of the step,
    /// and whom it was to tell. Nobody is named for the beginning of a step.
    pub fn steps_to_come(&self) -> impl Iterator<Item = (Time, u32, Option<NodeId>)> {
        self.sim.hook().timeline.to_come()
    }

    /// What makes the steps of a scenario happen, whose first one has the number `first`. In
    /// `fresh`, every core function and gNB is as it starts.
    fn steps_of(
        &self,
        scenario: &Scenario,
        first: u32,
        fresh: &Sim<AnyNode, Between>,
    ) -> Result<(Timeline, Faults), SetupError> {
        // Phones are found in another way.
        let nodes: BTreeMap<&str, NodeId> = if scenario.timeline.is_empty() {
            BTreeMap::new()
        } else {
            let nodes = self.names.iter();
            nodes.map(|(id, name)| (name.as_str(), *id)).collect()
        };
        let find = |name: &Name| {
            let node = nodes.get(name.as_str());
            node.copied().ok_or(SetupError::UnknownName)
        };
        let faults = Faults::new(scenario, first, find)?;
        let now = self.sim.now();
        Ok((Timeline::new(scenario, first, fresh, find, now)?, faults))
    }

    /// Makes every phone remember what it sent last, so that it can replay that if somebody
    /// tells it to later.
    pub fn remember(&mut self) {
        let ids: Vec<_> = self.sim.nodes().map(|(id, _)| id).collect();
        for id in ids {
            if let Some(AnyNode::Phone(phone)) = self.sim.node_mut(id) {
                phone.remember();
            }
        }
    }

    /// Adds phones and steps while the run goes on. That is an event, which the answer names, and
    /// everything that follows from it goes back to it.
    ///
    /// The timeline says so. Whoever has a copy of [`Self::names`] needs the name of [`TIMELINE`]
    /// before, and the new names after it.
    ///
    /// # Errors
    ///
    /// If something new cannot be simulated. Then nothing has changed. This is impossible for
    /// most of what [`OpenScenario::add`](scenario::OpenScenario::add) accepts.
    pub fn change(
        &mut self,
        added: &Added,
        observer: &mut (impl Observer<AnyNode> + ?Sized),
    ) -> Result<EventId, SetupError> {
        let new = &added.new;
        let all = added.grown.scenario();
        let phones = new.every_phone();
        let mut nodes = Vec::new();
        for (name, id, mut node) in phone_nodes(new, &phones)? {
            if self.sim.node(id).is_some() {
                return Err(DuplicateNode(id).into());
            }
            node.remember();
            nodes.push((id, name.to_string(), AnyNode::Phone(Box::new(node))));
        }
        let subscribers = subscribers(new)?;
        // A function or a gNB that restarts is then as it would be at the start of a run, but the
        // UDM knows the new phones.
        let mut restarts = new.timeline.values();
        let restarts = restarts.any(|step| matches!(step.what, What::Restart(_)));
        let fresh = restarts.then(|| Self::without_phones(&all)).transpose()?;
        let fresh = fresh.as_ref().map_or(&self.sim, |fresh| &fresh.sim);
        let first = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
        let (timeline, faults) = self.steps_of(new, first, fresh)?;

        let steps = added.every_step().into_iter();
        let (before, steps): (Vec<_>, Vec<_>) = steps.partition(|step| step.step < first);
        let of_phone = |name: &Name| all.subscriber(name).map(|(supi, _)| phone_node(supi));
        let known = steps
            .iter()
            .filter(|step| !phones.contains_key(&step.phone));
        let known: BTreeSet<_> = known.filter_map(|step| of_phone(&step.phone)).collect();
        // A new step can end a registration after which a phone was to do something by itself.
        let stays = before.iter().filter(|step| step.by_itself);
        let stays = stays.filter_map(|step| {
            let at = Time::ZERO.after(step.at);
            Some((of_phone(&step.phone)?, step.step, at))
        });
        let stays: BTreeSet<_> = stays.collect();
        let commands = self.plan(steps, |name| all.subscriber(name), &hosts(&all.network))?;
        self.expect_outages(&all, &all.every_phone());
        self.refuse(&phones);
        // Nobody follows what state these are in.
        for phone in &known {
            self.expect_anything(*phone);
            self.uncounted_pings.insert(*phone);
            self.uncounted_traffic.insert(*phone);
        }

        let texts = |names: Vec<&Name>| names.into_iter().map(ToString::to_string).collect();
        let neighbors = self.new_neighbors(&all);
        self.names.insert(TIMELINE, TIMELINE_NAME.to_owned());
        let names = nodes.iter().map(|(id, name, _)| (*id, name.clone()));
        self.names.extend(names);
        self.steps.extend(new.named_steps());
        let change = Report {
            node: TIMELINE,
            cause: None,
            event: Event::Changed(Change {
                phones: texts(new.phones.keys().collect()),
                groups: texts(new.groups.keys().collect()),
                steps: texts(new.timeline.keys().collect()),
            }),
        };
        let event = self.sim.announce(change, observer);
        for (gnb, command) in neighbors {
            let command = Message::GnbCommand(command);
            (self.sim).send_because(Some(event), [TIMELINE, gnb], command, observer);
        }
        for (id, _, node) in nodes {
            self.sim.join(id, node, event)?;
        }
        if let Some(AnyNode::Udm(udm)) = self.sim.node_mut(UDM) {
            udm.add_subscribers(subscribers.clone());
        }
        let timeline = timeline.ready(commands, self.sim.now());
        let between = self.sim.hook_mut();
        between.faults.add(faults);
        between.timeline.cancel(&known, &stays);
        between.timeline.add(timeline, event);
        between.timeline.add_subscribers(&subscribers);
        Ok(event)
    }

    /// What gNBs have to learn, because phones that move can now go where nobody went before.
    fn new_neighbors(&self, all: &Scenario) -> Vec<(NodeId, gnb::Command)> {
        let gnbs = all.gnbs.iter().flat_map(|(name, gnb)| {
            neighbors(all, name).map(|(other, neighbor)| (gnb_node(gnb.id), other, neighbor))
        });
        let new = gnbs.filter(|(gnb, other, _)| match self.sim.node(*gnb) {
            Some(AnyNode::Gnb(gnb)) => !gnb.has_neighbor(*other),
            _ => false,
        });
        new.map(|(to, gnb, neighbor)| (to, gnb::Command::AddNeighbor { gnb, neighbor }))
            .collect()
    }

    /// Says what to tell whom when phones do these steps, and what should come out of it. `find`
    /// knows the phones.
    fn plan(
        &mut self,
        planned: Vec<PhoneStep>,
        find: impl Fn(&Name) -> Option<(Supi, Subscription)>,
        hosts: &Hosts,
    ) -> Result<Vec<timeline::Command>, SetupError> {
        let mut commands = Vec::with_capacity(planned.len());
        let mut last = LastSteps::default();
        let mut now = Duration::ZERO;
        for step in planned {
            if step.at != now {
                self.expect_answers(mem::take(&mut last.pings));
                now = step.at;
            }
            let (supi, subscription) = find(&step.phone).ok_or(SetupError::UnknownName)?;
            let node = phone_node(supi);
            let is_valid = subscription == Subscription::Valid;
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
                        supi,
                        cause: REMOVED,
                    }
                    .into()
                }
                Action::OpenSession(open) => {
                    self.expect_open((node, open.session), step.at, &mut last);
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
                        supi,
                        session: *session,
                        cause: RELEASED,
                    }
                    .into()
                }
                Action::Ping(ping) => {
                    let session = ping.session;
                    let key = (node, session);
                    // A session that the phone only just asked for is not open yet.
                    let is_new = last.openings.get(&key) == Some(&step.at);
                    if self.expect_answer(key) && !is_new {
                        *last.pings.entry(key).or_default() += 1;
                    }
                    let to = host(hosts, ping.server.as_ref())?;
                    Command::Ping { session, to }.into()
                }
                Action::StartTraffic(traffic) => {
                    self.expect_traffic((node, traffic.session), &mut last);
                    start_traffic(traffic, host(hosts, traffic.server.as_ref())?).into()
                }
                Action::Misbehave(misbehavior) => {
                    self.expect_anything(node);
                    misbehave(*misbehavior).into()
                }
            };
            self.expect_lost_answers(node, &mut last.pings);
            if let Some(session) = last.traffic.get(&node)
                && interrupts(&step.action, *session)
            {
                self.uncounted_traffic.insert(node);
            }
            commands.push(timeline::Command {
                at: Time::ZERO.after(step.at),
                step: step.step,
                node: target,
                message: command,
                by_itself: step.by_itself,
            });
        }
        self.expect_answers(last.pings);
        Ok(commands)
    }

    fn expect_open(&mut self, session: (NodeId, PduSessionId), at: Duration, last: &mut LastSteps) {
        // A phone does not open a session again that it has, also if it loses it at the same
        // time. If it only just started to register, it has none.
        let is_registering = last.registrations.get(&session.0) == Some(&at);
        if self.registered_at_end.contains(&session.0)
            && (is_registering || last.closings.get(&session) != Some(&at))
            && self.sessions_at_end.insert(session)
        {
            last.openings.insert(session, at);
        }
    }

    fn expect_traffic(&mut self, (phone, session): (NodeId, PduSessionId), last: &mut LastSteps) {
        last.traffic.insert(phone, session);
        if self.unpredictable.contains(&phone) {
            self.uncounted_traffic.insert(phone);
        }
    }

    /// A phone loses its data sessions when their slice goes away, and cannot register while none
    /// of its slices is there. Nobody can say here when that happens. If the slice in which the
    /// phone opens sessions never goes away, neither happens.
    fn expect_outages(&mut self, scenario: &Scenario, phones: &BTreeMap<Name, PhoneSection>) {
        let steps = scenario.timeline.values();
        let affected = steps.filter_map(|step| match &step.what {
            What::WithdrawSlice(withdrawal) => Some(withdrawal.slice),
            _ => None,
        });
        let affected: BTreeSet<_> = affected.collect();
        if affected.is_empty() {
            return;
        }
        for phone in phones.values() {
            let subscribed = phone.slice.as_ref().map(slice::from_ref);
            let subscribed = subscribed.unwrap_or(&scenario.network.slices);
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
    /// In which data session a phone has traffic.
    traffic: BTreeMap<NodeId, PduSessionId>,
    /// How many pings of this moment should be answered.
    pings: BTreeMap<(NodeId, PduSessionId), u64>,
}

/// Whether traffic in this data session can get lost because of what the phone does.
fn interrupts(action: &Action, session: PduSessionId) -> bool {
    match action {
        Action::Register
        | Action::Deregister
        | Action::SwitchOff
        | Action::NetworkDeregister
        | Action::Misbehave(_) => true,
        Action::CloseSession(closed) | Action::NetworkCloseSession(closed) => *closed == session,
        Action::OpenSession(_) | Action::Ping(_) | Action::StartTraffic(_) => false,
    }
}

fn open_session(open: &scenario::OpenSession) -> Command {
    Command::OpenSession {
        session: open.session,
        session_type: session_type(open.session_type),
        dnn: open.dnn.clone(),
    }
}

/// The hosts in the data network, by name.
type Hosts = BTreeMap<String, Ipv4Addr>;

fn hosts(network: &scenario::Network) -> Hosts {
    let servers = user_plane::servers(network).into_iter();
    servers.map(|it| (it.name, it.address)).collect()
}

/// The address of the host with this name, or of the one that is always there.
fn host(hosts: &Hosts, name: Option<&Name>) -> Result<Ipv4Addr, SetupError> {
    let host = name.map_or(Some(&HOST), |name| hosts.get(name.as_str()));
    host.copied().ok_or(SetupError::UnknownName)
}

fn start_traffic(traffic: &scenario::Traffic, to: Ipv4Addr) -> Command {
    Command::StartTraffic {
        session: traffic.session,
        to,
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
            MisbehaviorKind::TakeOver => ue::Misbehavior::TakeOver,
        },
        // The scenario has filled this in for each phone.
        count: match misbehavior.times {
            Some(times) => times,
            None => 1,
        },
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

/// All phones of a scenario, with their names and identifiers.
fn phone_nodes<'a>(
    scenario: &Scenario,
    phones: &'a BTreeMap<Name, PhoneSection>,
) -> Result<Vec<(&'a Name, NodeId, Phone)>, SetupError> {
    let home_network_key = home_network_key(scenario);
    let concealment_key = home_network_key.as_ref().map(concealment_key);
    let mut movements = Movements::new(scenario);
    let phones = phones.iter().map(|(name, phone)| {
        let movement = movements.of(phone);
        let node = create_phone(scenario, phone, concealment_key.clone(), movement)?;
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

/// The gNBs to which phones can go from this one.
fn neighbors<'a>(
    scenario: &'a Scenario,
    name: &'a Name,
) -> impl Iterator<Item = (NodeId, gnb::Neighbor)> + 'a {
    scenario.neighbors(name).filter_map(|(other, has_xn)| {
        let gnb = scenario.gnbs.get(other)?;
        let neighbor = gnb::Neighbor {
            plmn: scenario.network.plmn,
            id: gnb.id,
            cell: cell(scenario, other),
            tracking_area: gnb.tracking_area,
            has_xn,
        };
        Some((gnb_node(gnb.id), neighbor))
    })
}
