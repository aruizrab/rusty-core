//! The rules of one session (TS 29.244 §5.2), and changes of them.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use rusty_core_codec::pfcp::{
    Addresses, ApplyAction, BarId, Cause, CreateBar, CreateFar, CreatePdr, CreateQer, CreatedPdr,
    DestinationInterface, Direction, FailedRuleId, Family, FarId, ForwardingParameters,
    LocalTunnel, ModificationFlags, OuterHeaderCreation, OuterHeaderRemoval, Pdi, PdrId,
    PhoneAddress, PhoneTraffic, QerId, RemoveBar, RemoveFar, RemovePdr, RemoveQer, RemoveUrr,
    SourceInterface, Tunnel, UpdateBar, UpdateFar, UpdatePdr, UpdateQer, UrrId,
};
use rusty_core_types::{SmallMap, Teid};
use serde::{Deserialize, Serialize};

use crate::filter::Filter;

/// The rules of a session, which decide what happens to its packets.
///
/// The tunnel in a detection rule is always [`LocalTunnel::Given`]: the one that the UPF
/// chose. A detection rule can have no forwarding rule any more, after the SMF removed
/// that one. Nothing says then what to do with its packets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    /// Packet detection rules.
    pub pdrs: SmallMap<PdrId, CreatePdr>,
    /// Forwarding action rules.
    pub fars: SmallMap<FarId, CreateFar>,
    /// Rules for quality of service.
    pub qers: SmallMap<QerId, CreateQer>,
    /// The buffering action rule. A session has at most one (TS 29.244 §5.2.4.1), and it is
    /// empty.
    pub bar: Option<BarId>,
}

impl Rules {
    /// The tunnels that packets of the session arrive in. Rules can share one.
    pub(crate) fn tunnels(&self) -> BTreeSet<Teid> {
        let tunnels = self.pdrs.values().filter_map(|pdr| pdr.detection.tunnel);
        let teids = tunnels.filter_map(|tunnel| match tunnel {
            LocalTunnel::Given(tunnel) => Some(tunnel.teid),
            LocalTunnel::Choose { .. } => None,
        });
        teids.collect()
    }

    /// Whether the detection rule says nothing but which tunnel it is about, and is the only one
    /// for that.
    fn can_relay(&self, pdr: &CreatePdr) -> bool {
        let Some(tunnel) = pdr.detection.tunnel else {
            return false;
        };
        let only_tunnel = Pdi {
            source: SourceInterface::Access,
            tunnel: Some(tunnel),
            network: None,
            phone: Vec::new(),
            filters: Vec::new(),
            application: None,
            flows: Vec::new(),
        };
        let mut others = self.pdrs.values().filter(|other| other.id != pdr.id);
        pdr.qers.is_empty()
            && pdr.detection == only_tunnel
            && others.all(|other| other.detection.tunnel != Some(tunnel))
    }

    fn has_uplink_tunnel(&self) -> bool {
        let mut detections = self.pdrs.values().map(|pdr| &pdr.detection);
        detections.any(|it| it.source == SourceInterface::Access && it.tunnel.is_some())
    }

    /// Whether packets in this tunnel are on their way to a phone. Then they come from another UPF.
    pub(crate) fn is_downlink(&self, tunnel: Teid) -> bool {
        let mut downlink = self.downlink_tunnels();
        downlink.any(|(teid, _)| teid == tunnel)
    }

    /// The tunnels in which another UPF sends packets for the phone, with the rules for them.
    fn downlink_tunnels(&self) -> impl Iterator<Item = (Teid, &CreatePdr)> {
        self.pdrs
            .values()
            .filter_map(|pdr| match (pdr.detection.source, pdr.detection.tunnel) {
                (SourceInterface::Core, Some(LocalTunnel::Given(here))) => Some((here.teid, pdr)),
                _ => None,
            })
    }

    /// Where the packets go on that arrive in this tunnel from another UPF.
    pub(crate) fn onward(&self, tunnel: Teid) -> Option<Tunnel> {
        let mut downlink = self.downlink_tunnels();
        downlink.find_map(|(teid, pdr)| {
            let far = pdr.far.filter(|_| teid == tunnel)?;
            tunnel_in_use(self.fars.get(&far)?)
        })
    }

    /// The addresses of the UPFs that get packets from the phone.
    pub(crate) fn next_upfs(&self) -> impl Iterator<Item = Ipv4Addr> {
        let fars = self.fars.values();
        let to_core = fars.filter(|far| {
            let forwarding = far.forwarding.as_ref();
            forwarding.is_some_and(|it| it.destination == DestinationInterface::Core)
        });
        to_core.filter_map(|far| tunnel_in_use(far)?.addresses.v4())
    }

    /// The addresses of the gNBs or UPFs that get what comes from the data network here.
    pub(crate) fn receivers_from_network(&self) -> impl Iterator<Item = Ipv4Addr> {
        let pdrs = self.pdrs.values().map(|pdr| (&pdr.detection, pdr.far));
        let pdrs = pdrs.filter(|(detection, _)| {
            detection.source == SourceInterface::Core && detection.tunnel.is_none()
        });
        let fars = pdrs.filter_map(|(_, far)| self.fars.get(&far?));
        fars.filter_map(|far| tunnel_in_use(far)?.addresses.v4())
    }

    /// The tunnels in which one gNB sends packets for another, each with the one to that one.
    pub(crate) fn relays(&self) -> impl Iterator<Item = (Teid, Tunnel)> {
        self.pdrs.values().filter_map(|pdr| {
            let far = self.fars.get(&pdr.far?)?;
            let forwarding = far.forwarding.as_ref()?;
            if forwarding.destination != DestinationInterface::Access {
                return None;
            }
            match (pdr.detection.source, pdr.detection.tunnel) {
                (SourceInterface::Access, Some(LocalTunnel::Given(here))) => {
                    Some((here.teid, tunnel_in_use(far)?))
                }
                _ => None,
            }
        })
    }

    /// The addresses of the gNBs or UPFs that get packets for the phone.
    pub(crate) fn gnbs(&self) -> impl Iterator<Item = Ipv4Addr> {
        let pdrs = self.pdrs.values();
        let to_phone = pdrs.filter(|pdr| pdr.detection.source == SourceInterface::Core);
        let fars = to_phone.filter_map(|pdr| self.fars.get(&pdr.far?));
        fars.filter_map(|far| tunnel_in_use(far)?.addresses.v4())
    }

    /// The addresses of the phone that packets from the data network can have.
    pub(crate) fn phones(&self) -> BTreeSet<PhoneKey> {
        let detections = self.pdrs.values().map(|pdr| &pdr.detection);
        let downlink = detections.filter(|detection| {
            detection.source == SourceInterface::Core && detection.tunnel.is_none()
        });
        let phones = downlink.flat_map(|detection| &detection.phone);
        phones
            .filter(|phone| phone.direction == Direction::Destination)
            .filter_map(given_addresses)
            .flat_map(PhoneKey::all_of)
            .collect()
    }

    /// The addresses of all gNBs and UPFs that a tunnel of the session leads to, also while they get
    /// nothing.
    pub(crate) fn all_peers(&self) -> impl Iterator<Item = Ipv4Addr> {
        let forwarding = self.fars.values().filter_map(|far| far.forwarding.as_ref());
        let headers = forwarding.filter_map(|forwarding| forwarding.outer_header);
        headers.filter_map(|OuterHeaderCreation(tunnel)| tunnel.addresses.v4())
    }

    /// Whether the detection rule and its forwarding rule fit together. A packet that came in a
    /// tunnel cannot be forwarded with that header. No packet goes back to the data network. From one
    /// gNB to another, only packets go that a phone left behind in a handover (TS 29.244 §8.2.2).
    /// They need a tunnel of their own, and nothing else decides about them, because other rules did
    /// when they came. Only packets for a phone have a reason to wait.
    fn fits(&self, pdr: &CreatePdr) -> bool {
        let far = pdr.far.and_then(|id| self.fars.get(&id));
        let forwards = far.filter(|far| far.action == ApplyAction::FORW);
        let forwarding = forwards.and_then(|far| far.forwarding.as_ref());
        let is_for_gnb = |it: &ForwardingParameters| it.destination == DestinationInterface::Access;
        match (pdr.detection.source, forwarding) {
            (SourceInterface::Access, None) => {
                !far.is_some_and(|far| far.action.contains(ApplyAction::BUFF))
            }
            (SourceInterface::Access, Some(forwarding)) => {
                pdr.outer_header_removal.is_some()
                    && (!is_for_gnb(forwarding)
                        || forwarding.transport_level_marking.is_none() && self.can_relay(pdr))
            }
            (_, forwarding) => forwarding.is_none_or(|it| {
                is_for_gnb(it)
                    && (pdr.detection.tunnel.is_none() || pdr.outer_header_removal.is_some())
            }),
        }
    }
}

/// The addresses of a phone. `None` if they are not chosen, which the UPF refuses.
const fn given_addresses(phone: &PhoneTraffic) -> Option<Addresses> {
    match phone.address {
        PhoneAddress::Given(addresses) => Some(addresses),
        PhoneAddress::Choose(_) => None,
    }
}

/// Whether this is an address of the phone, which has a whole IPv6 prefix of 64 bits.
pub(crate) fn has_address(phone: &PhoneTraffic, address: IpAddr) -> bool {
    given_addresses(phone).is_some_and(|given| match address {
        IpAddr::V4(address) => given.v4() == Some(address),
        IpAddr::V6(address) => {
            let prefix = |address: Ipv6Addr| address.to_bits() >> 64;
            given.v6().map(prefix) == Some(prefix(address))
        }
    })
}

/// What finds the sessions of an address: IPv4 itself, or the prefix of IPv6. The two could be equal,
/// but this only narrows the search, and the rules of a session decide.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct PhoneKey(u64);

impl From<IpAddr> for PhoneKey {
    fn from(address: IpAddr) -> Self {
        match address {
            IpAddr::V4(address) => Self(address.to_bits().into()),
            IpAddr::V6(address) => {
                let [a, b, c, d, ..] = address.segments();
                let all = [a, b, c, d].map(u64::from).into_iter();
                Self(all.fold(0, |prefix, part| prefix << 16 | part))
            }
        }
    }
}

impl PhoneKey {
    fn all_of(addresses: Addresses) -> impl Iterator<Item = Self> {
        let v4 = addresses.v4().map(IpAddr::from);
        let v6 = addresses.v6().map(IpAddr::from);
        v4.into_iter().chain(v6).map(Self::from)
    }
}

/// The detection rules in the order in which to try them, with their packet filters.
pub(crate) type Order = Vec<(PdrId, Vec<Filter>)>;

/// What a request leads to.
pub(crate) struct Changed {
    pub(crate) rules: Rules,
    pub(crate) order: Order,
    /// The tunnels that were chosen.
    pub(crate) created: Vec<CreatedPdr>,
    /// The tunnels to gNBs in which nothing more comes, for which the SMF wants end markers.
    pub(crate) ended: Vec<Tunnel>,
}

/// Why a request is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) cause: Cause,
    pub(crate) rule: Option<FailedRuleId>,
}

impl From<Cause> for Refusal {
    fn from(cause: Cause) -> Self {
        Self { cause, rule: None }
    }
}

/// This rule cannot be stored or applied.
pub(crate) const fn failed(rule: FailedRuleId) -> Refusal {
    Refusal {
        cause: Cause::RuleCreationModificationFailure,
        rule: Some(rule),
    }
}

pub(crate) const fn ensure(condition: bool, rule: FailedRuleId) -> Result<(), Refusal> {
    if condition { Ok(()) } else { Err(failed(rule)) }
}

/// Rules that a request changes. They only count once [`Change::finish`] returns them,
/// so a request that fails halfway changes nothing.
pub(crate) struct Change<F> {
    rules: Rules,
    address: Ipv4Addr,
    /// Makes a number for a tunnel that no other session has.
    choose: F,
    /// The tunnels that the session had before the request.
    before: BTreeSet<Teid>,
    /// Tunnels that several new rules share, by the number in the request.
    shared: BTreeMap<u8, Tunnel>,
    /// Tunnels that this request got.
    chosen: BTreeSet<Teid>,
    created: Vec<CreatedPdr>,
    /// The tunnels that rules left which are to have an end marker.
    left: Vec<Tunnel>,
}

impl<F: FnMut() -> Teid> Change<F> {
    pub(crate) fn new(rules: Rules, address: Ipv4Addr, choose: F) -> Self {
        Self {
            before: rules.tunnels(),
            rules,
            address,
            choose,
            shared: BTreeMap::new(),
            chosen: BTreeSet::new(),
            created: Vec::new(),
            left: Vec::new(),
        }
    }

    /// Removes rules. Those that refer to them forget them (TS 29.244 §6.3.3.3).
    pub(crate) fn remove(
        &mut self,
        pdrs: &[RemovePdr],
        fars: &[RemoveFar],
        qers: &[RemoveQer],
        urrs: &[RemoveUrr],
    ) -> Result<(), Refusal> {
        for RemovePdr { id } in pdrs {
            let old = self.rules.pdrs.remove(id);
            ensure(old.is_some(), FailedRuleId::Pdr(*id))?;
        }
        for RemoveFar { id } in fars {
            let old = self.rules.fars.remove(id);
            ensure(old.is_some(), FailedRuleId::Far(*id))?;
            for pdr in self.rules.pdrs.values_mut() {
                pdr.far = pdr.far.filter(|far| far != id);
            }
        }
        for RemoveQer { id } in qers {
            let old = self.rules.qers.remove(id);
            ensure(old.is_some(), FailedRuleId::Qer(*id))?;
            for pdr in self.rules.pdrs.values_mut() {
                pdr.qers.retain(|qer| qer != id);
            }
        }
        for RemoveUrr { id } in urrs {
            for pdr in self.rules.pdrs.values_mut() {
                pdr.urrs.retain(|urr| urr != id);
            }
        }
        Ok(())
    }

    /// Adds the buffering action rule. How many packets to buffer needs the feature UDBC
    /// (TS 29.244 §5.2.4.1), which the UPF does not have.
    pub(crate) fn create_bar(&mut self, bar: Option<&CreateBar>) -> Result<(), Refusal> {
        let Some(&CreateBar { id, packets }) = bar else {
            return Ok(());
        };
        let is_possible = packets.is_none() && self.rules.bar.is_none();
        ensure(is_possible, FailedRuleId::Bar(id))?;
        self.rules.bar = Some(id);
        Ok(())
    }

    /// Changes nothing, because the rule stays empty.
    pub(crate) fn update_bar(&self, bar: Option<&UpdateBar>) -> Result<(), Refusal> {
        let Some(&UpdateBar { id, packets }) = bar else {
            return Ok(());
        };
        let is_possible = packets.is_none() && self.rules.bar == Some(id);
        ensure(is_possible, FailedRuleId::Bar(id))
    }

    /// The forwarding rules forget it (TS 29.244 §6.3.3.3).
    pub(crate) fn remove_bar(&mut self, bar: Option<&RemoveBar>) -> Result<(), Refusal> {
        let Some(&RemoveBar { id }) = bar else {
            return Ok(());
        };
        ensure(self.rules.bar == Some(id), FailedRuleId::Bar(id))?;
        self.rules.bar = None;
        for far in self.rules.fars.values_mut() {
            far.bar = None;
        }
        Ok(())
    }

    /// Adds rules, whose numbers must be new.
    pub(crate) fn create(
        &mut self,
        pdrs: Vec<CreatePdr>,
        fars: Vec<CreateFar>,
        qers: Vec<CreateQer>,
    ) -> Result<(), Refusal> {
        for far in fars {
            let rule = FailedRuleId::Far(far.id);
            ensure(can_apply(&far), rule)?;
            let old = self.rules.fars.insert(far.id, far);
            ensure(old.is_none(), rule)?;
        }
        for qer in qers {
            let rule = FailedRuleId::Qer(qer.id);
            let old = self.rules.qers.insert(qer.id, qer);
            ensure(old.is_none(), rule)?;
        }
        for mut pdr in pdrs {
            let id = pdr.id;
            let rule = FailedRuleId::Pdr(id);
            ensure(pdr.predefined_rules.is_empty(), rule)?;
            ensure(can_remove_header(pdr.outer_header_removal), rule)?;
            self.detect(id, &mut pdr.detection)?;
            let old = self.rules.pdrs.insert(id, pdr);
            ensure(old.is_none(), rule)?;
        }
        Ok(())
    }

    /// Changes rules. What an update does not mention stays (TS 29.244 §5.6.3).
    pub(crate) fn update(
        &mut self,
        pdrs: Vec<UpdatePdr>,
        fars: Vec<UpdateFar>,
        qers: Vec<UpdateQer>,
    ) -> Result<(), Refusal> {
        for update in fars {
            let rule = FailedRuleId::Far(update.id);
            let far = self.rules.fars.get_mut(&update.id);
            let far = far.ok_or(failed(rule))?;
            let wants_end = update.forwarding.as_ref();
            let wants_end = wants_end.is_some_and(|it| it.flags.contains(ModificationFlags::SNDEM));
            let before = tunnel_in_use(far).filter(|_| wants_end);
            update_far(far, update).ok_or(failed(rule))?;
            self.left.extend(before);
            ensure(can_apply(far), rule)?;
        }
        for update in qers {
            let rule = FailedRuleId::Qer(update.id);
            let qer = self.rules.qers.get_mut(&update.id);
            update_qer(qer.ok_or(failed(rule))?, &update);
        }
        for update in pdrs {
            self.update_pdr(update)?;
        }
        Ok(())
    }

    fn update_pdr(&mut self, update: UpdatePdr) -> Result<(), Refusal> {
        let UpdatePdr {
            id,
            outer_header_removal,
            precedence,
            detection,
            far,
            urrs,
            qers,
            activate,
            deactivate,
        } = update;
        let rule = FailedRuleId::Pdr(id);
        ensure(activate.is_empty() && deactivate.is_empty(), rule)?;
        ensure(can_remove_header(outer_header_removal), rule)?;
        ensure(self.rules.pdrs.contains_key(&id), rule)?;
        let detection = match detection {
            Some(mut detection) => {
                // On N4 the answer cannot say which tunnel an update got (TS 29.244 §7.5.5.5).
                let choose = matches!(detection.tunnel, Some(LocalTunnel::Choose { .. }));
                ensure(!choose, rule)?;
                self.detect(id, &mut detection)?;
                Some(detection)
            }
            None => None,
        };
        let pdr = self.rules.pdrs.get_mut(&id).ok_or(failed(rule))?;
        pdr.outer_header_removal = outer_header_removal.or(pdr.outer_header_removal);
        pdr.far = far.or(pdr.far);
        if let Some(precedence) = precedence {
            pdr.precedence = precedence;
        }
        if let Some(detection) = detection {
            pdr.detection = detection;
        }
        if !urrs.is_empty() {
            pdr.urrs = urrs;
        }
        if !qers.is_empty() {
            pdr.qers = qers;
        }
        Ok(())
    }

    /// Checks which packets a rule is about, and chooses its tunnel if it needs one.
    fn detect(&mut self, id: PdrId, detection: &mut Pdi) -> Result<(), Refusal> {
        let rule = FailedRuleId::Pdr(id);
        let source = detection.source;
        let is_known = match source {
            SourceInterface::Access | SourceInterface::Core => true,
            // The SMF sends user packets only in a tunnel.
            SourceInterface::CpFunction => detection.tunnel.is_some(),
            _ => false,
        };
        ensure(is_known, rule)?;
        ensure(detection.application.is_none(), rule)?;
        // The SMF chooses the addresses of phones.
        let mut phones = detection.phone.iter();
        ensure(phones.all(|phone| given_addresses(phone).is_some()), rule)?;

        match detection.tunnel {
            None => {}
            Some(LocalTunnel::Given(tunnel)) => {
                // The SMF may name a tunnel again that the UPF chose for this session,
                // but not choose one (TS 29.244 §5.5.1).
                let own = tunnel.addresses == Addresses::V4(self.address)
                    && self.before.contains(&tunnel.teid);
                if !own {
                    return Err(Refusal {
                        cause: Cause::InvalidFTeidAllocationOption,
                        rule: Some(rule),
                    });
                }
            }
            Some(LocalTunnel::Choose { family, same_as }) => {
                ensure(family == Family::V4, rule)?;
                let shared = same_as.and_then(|number| self.shared.get(&number));
                let tunnel = shared.copied().unwrap_or_else(|| self.new_tunnel());
                if let Some(number) = same_as {
                    self.shared.insert(number, tunnel);
                }
                detection.tunnel = Some(LocalTunnel::Given(tunnel));
                self.created.push(CreatedPdr {
                    id,
                    tunnel: Some(tunnel),
                    phone: Vec::new(),
                });
            }
        }
        Ok(())
    }

    fn new_tunnel(&mut self) -> Tunnel {
        let teid = loop {
            let teid = (self.choose)();
            if self.chosen.insert(teid) {
                break teid;
            }
        };
        Tunnel {
            teid,
            addresses: Addresses::V4(self.address),
        }
    }

    /// The changed rules. Fails if one refers to another that does not exist or does not
    /// fit, has a packet filter that the UPF cannot apply, or can never match.
    /// `urrs` are the usage reporting rules that there are.
    pub(crate) fn finish(self, urrs: &BTreeSet<UrrId>) -> Result<Changed, Refusal> {
        // The UPF finds the session by the tunnel or by the address of the phone, so one of
        // the rules has to name that. A packet from the data network is in no flow yet.
        let has_uplink_tunnel = self.rules.has_uplink_tunnel();
        let has_phone = !self.rules.phones().is_empty();
        let can_match = |detection: &Pdi| match (detection.source, detection.tunnel) {
            (SourceInterface::Access, _) => has_uplink_tunnel,
            (_, Some(_)) => true,
            (_, None) => has_phone && detection.flows.is_empty(),
        };
        for far in self.rules.fars.values() {
            let exists = far.bar.is_none() || far.bar == self.rules.bar;
            ensure(exists, FailedRuleId::Far(far.id))?;
        }
        let mut order = Vec::new();
        for pdr in self.rules.pdrs.values() {
            let rule = FailedRuleId::Pdr(pdr.id);
            let mut fars = pdr.far.iter();
            let mut qers = pdr.qers.iter();
            let exist = fars.all(|far| self.rules.fars.contains_key(far))
                && qers.all(|qer| self.rules.qers.contains_key(qer))
                && pdr.urrs.iter().all(|urr| urrs.contains(urr));
            ensure(exist && self.rules.fits(pdr), rule)?;
            ensure(can_match(&pdr.detection), rule)?;
            let filters = pdr.detection.filters.iter().map(Filter::new);
            let filters: Option<Vec<_>> = filters.collect();
            order.push((pdr.precedence, pdr.id, filters.ok_or(failed(rule))?));
        }
        // Lower numbers come first (TS 29.244 §8.2.11).
        order.sort_by_key(|&(precedence, id, _)| (precedence, id));
        let order = order.into_iter().map(|(_, id, filters)| (id, filters));
        // Rules can share a tunnel, and then it only ends with the last of them.
        let mut ended: Vec<Tunnel> = Vec::new();
        for tunnel in self.left {
            let mut fars = self.rules.fars.values();
            let is_used = fars.any(|far| tunnel_in_use(far) == Some(tunnel));
            if !is_used && !ended.contains(&tunnel) {
                ended.push(tunnel);
            }
        }
        Ok(Changed {
            ended,
            order: order.collect(),
            rules: self.rules,
            created: self.created,
        })
    }
}

/// The UPF can take away the header of a tunnel over IPv4, the only one it has.
const fn can_remove_header(header: Option<OuterHeaderRemoval>) -> bool {
    matches!(
        header,
        None | Some(OuterHeaderRemoval::GtpUdpIpv4 | OuterHeaderRemoval::GtpUdpIp)
    )
}

/// The UPF can drop packets, keep them, or forward them in a tunnel over IPv4, to phones, to another
/// UPF or to the SMF, and to data networks without one. The marking goes into the header of the tunnel
/// (TS 23.501 §5.8.2.7), so it needs one.
fn can_apply(far: &CreateFar) -> bool {
    let forwarding = far.forwarding.as_ref();
    let is_known = |forwarding: &ForwardingParameters| {
        let destination = forwarding.destination;
        let known = [
            DestinationInterface::Access,
            DestinationInterface::Core,
            DestinationInterface::CpFunction,
        ];
        let mut tunnel = forwarding.outer_header.iter();
        known.contains(&destination) && tunnel.all(|header| header.0.addresses.v4().is_some())
    };
    let is_complete = |forwarding: &ForwardingParameters| {
        let to_core = forwarding.destination == DestinationInterface::Core;
        forwarding.outer_header.is_some() || to_core && forwarding.transport_level_marking.is_none()
    };
    let action = match far.action {
        ApplyAction::DROP | ApplyAction::BUFF => true,
        ApplyAction::FORW => forwarding.is_some_and(is_complete),
        other => other == ApplyAction::BUFF | ApplyAction::NOCP,
    };
    action && forwarding.is_none_or(is_known)
}

/// The tunnel to a gNB or UPF into which a rule sends packets at the moment.
fn tunnel_in_use(far: &CreateFar) -> Option<Tunnel> {
    let forwarding = far.forwarding.as_ref();
    let forwarding = forwarding.filter(|_| far.action == ApplyAction::FORW);
    Some(forwarding?.outer_header?.0)
}

/// `None` if the update leaves out something that the rule does not have either.
fn update_far(far: &mut CreateFar, update: UpdateFar) -> Option<()> {
    let UpdateFar {
        id: _,
        action,
        forwarding,
        bar,
    } = update;
    far.action = action.unwrap_or(far.action);
    far.bar = bar.or(far.bar);
    let Some(new) = forwarding else {
        return Some(());
    };
    let old = far.forwarding.take();
    let destination = old.as_ref().map(|old| old.destination);
    let (network, outer_header, marking) = old.map_or((None, None, None), |old| {
        (old.network, old.outer_header, old.transport_level_marking)
    });
    far.forwarding = Some(ForwardingParameters {
        destination: new.destination.or(destination)?,
        network: new.network.or(network),
        outer_header: new.outer_header.or(outer_header),
        transport_level_marking: new.transport_level_marking.or(marking),
    });
    Some(())
}

fn update_qer(qer: &mut CreateQer, update: &UpdateQer) {
    let UpdateQer {
        id: _,
        correlation,
        gate,
        maximum,
        guaranteed,
        qfi,
        reflective,
        paging_policy,
        averaging_window,
    } = *update;
    qer.correlation = correlation.or(qer.correlation);
    qer.gate = gate.unwrap_or(qer.gate);
    qer.maximum = maximum.or(qer.maximum);
    qer.guaranteed = guaranteed.or(qer.guaranteed);
    qer.qfi = qfi.or(qer.qfi);
    qer.reflective = reflective.or(qer.reflective);
    qer.paging_policy = paging_policy.or(qer.paging_policy);
    qer.averaging_window = averaging_window.or(qer.averaging_window);
}
