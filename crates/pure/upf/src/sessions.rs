//! Sessions, which SMFs create, change and delete (TS 29.244 §6.3).

use alloc::{boxed::Box, vec::Vec};
use core::net::Ipv4Addr;

use rusty_core_codec::{
    pfcp::{
        Addresses, Cause, CreatedPdr, DeletionResponseFlags, FSeid, FailedRuleId, Ignored,
        ModificationFlags, PdnType, Seid, SessionDeletionResponse, SessionEstablishmentRequest,
        SessionEstablishmentResponse, SessionModificationRequest, SessionModificationResponse,
        Tunnel, delivery::ReplyTo,
    },
    traffic::Amount,
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::Teid;
use serde::{Deserialize, Serialize};

use crate::{
    Event, Rules, Upf,
    buffering::Buffer,
    rates::Rates,
    rules::{Change, Changed, Order, Refusal},
    usage::{Measured, Usage},
};

/// A session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    smf: NodeId,
    remote: FSeid,
    rules: Rules,
    /// Made from the rules.
    order: Order,
    traffic: Traffic,
    /// Only once packets had to wait, because most sessions never need it.
    pub(crate) buffer: Option<Box<Buffer>>,
    /// Only if the SMF wants something measured.
    pub(crate) usage: Option<Box<Usage>>,
    /// Only if the UPF enforces rates.
    pub(crate) rates: Option<Box<Rates>>,
    /// The gNBs that can send in the tunnels to other gNBs: those where the phone was when each
    /// tunnel was made.
    left_by_phone: Vec<(Teid, Ipv4Addr)>,
}

/// User traffic of a session so far, with everything that messages stand for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Traffic {
    /// Forwarded, from the phone.
    pub uplink: Amount,
    /// Forwarded, from the data network. What goes on to another gNB is not counted again.
    pub downlink: Amount,
    /// Dropped, from either side.
    pub dropped: Amount,
    /// The part of `dropped` that did not fit while the packets for the phone had to wait.
    pub no_room: Amount,
    /// The part of `dropped` that waited until the SMF gave it up, or that a rule drops because the SMF
    /// cannot reach the phone.
    #[serde(default)]
    pub not_wanted: Amount,
}

impl Session {
    /// The SMF that controls it.
    #[must_use]
    pub fn smf(&self) -> NodeId {
        self.smf
    }

    /// The name that the SMF gave it, for messages to the SMF.
    #[must_use]
    pub fn remote(&self) -> Seid {
        self.remote.seid
    }

    /// What to do with its packets.
    #[must_use]
    pub fn rules(&self) -> &Rules {
        &self.rules
    }

    /// How much was forwarded and dropped.
    #[must_use]
    pub fn traffic(&self) -> Traffic {
        self.traffic
    }

    /// The detection rules in the order in which to try them, with their packet filters.
    pub(crate) fn order(&self) -> &Order {
        &self.order
    }

    /// The gNBs where the phone was when this tunnel to another one was made.
    pub(crate) fn left_by_phone(&self, tunnel: Teid) -> impl Iterator<Item = Ipv4Addr> {
        let gnbs = self.left_by_phone.iter();
        gnbs.filter(move |(it, _)| *it == tunnel)
            .map(|(_, gnb)| *gnb)
    }

    /// Notes which gNBs may use the tunnels that these rules have and the ones before did not.
    fn note_relays(&mut self, new: &Rules) {
        let relays: Vec<Teid> = new.relays().map(|(tunnel, _)| tunnel).collect();
        self.left_by_phone.retain(|(it, _)| relays.contains(it));
        for tunnel in relays {
            if self.rules.relays().all(|(before, _)| before != tunnel) {
                let gnbs = self.rules.gnbs().map(|gnb| (tunnel, gnb));
                self.left_by_phone.extend(gnbs);
            }
        }
    }

    pub(crate) fn count(&mut self, add: impl FnOnce(&mut Traffic)) {
        add(&mut self.traffic);
    }
}

/// The groups of a request that create, change or remove a rule, by their number
/// (TS 29.244 §8.1.2).
const RULES: [u16; 15] = [1, 3, 6, 7, 9, 10, 13, 14, 15, 16, 17, 18, 85, 86, 87];

/// Whether the UPF read every rule, and every part of it. If not, it cannot apply the
/// rules as the SMF meant them. Elements next to the rules are ignored.
///
/// This departs from TS 29.244 §7.6.1 on purpose, which wants unknown elements ignored
/// everywhere: a rule could then apply to packets that the SMF excluded.
pub(crate) fn understood(ignored: &[Ignored]) -> bool {
    ignored
        .iter()
        .all(|ignored| ignored.within.is_none() && !RULES.contains(&ignored.element))
}

impl Upf {
    /// The session with this name, if this SMF controls it.
    pub(crate) fn session_of(&self, smf: NodeId, id: Seid) -> Option<&Session> {
        self.sessions
            .get(&id)
            .map(|session| &**session)
            .filter(|session| session.smf == smf && self.is_associated(smf))
    }

    pub(crate) fn establishment_requested(
        &mut self,
        smf: NodeId,
        request: SessionEstablishmentRequest,
        whole: bool,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let node = self.config.name.clone();
        let remote = request.cp_seid;
        let cause = self.cause_for(smf, &request.node, ctx);
        let result = if cause.is_accepted() {
            let result = self.establish(smf, request, whole, ctx);
            result.inspect_err(|refusal| refusal.report(ctx))
        } else {
            Err(cause.into())
        };
        let response = match result {
            Ok((id, created_pdrs)) => {
                ctx.emit(|| Event::SessionEstablished(id));
                let addresses = Addresses::V4(self.config.n4_address);
                SessionEstablishmentResponse {
                    node,
                    cause: Cause::RequestAccepted,
                    offending_element: None,
                    up_seid: Some(FSeid {
                        seid: id,
                        addresses,
                    }),
                    created_pdrs,
                    failed_rule: None,
                    overload: None,
                }
            }
            Err(Refusal { cause, rule }) => SessionEstablishmentResponse {
                node,
                cause,
                offending_element: None,
                up_seid: None,
                created_pdrs: Vec::new(),
                failed_rule: rule,
                overload: None,
            },
        };
        let created = response.up_seid.map(|name| name.seid);
        self.answer(reply, Some(remote.seid), response, ctx);
        if let Some(id) = created {
            self.usage_changed(id, Measured::default(), ctx);
        }
    }

    fn establish(
        &mut self,
        smf: NodeId,
        request: SessionEstablishmentRequest,
        whole: bool,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(Seid, Vec<CreatedPdr>), Refusal> {
        let is_ipv4 = matches!(request.pdn_type, None | Some(PdnType::Ipv4));
        if !whole || !is_ipv4 {
            return Err(Cause::ServiceNotSupported.into());
        }
        let (usage, urrs) = Self::new_usage(&request.urrs, request.inactivity_timer, ctx.now())?;
        let mut change = self.change(Rules::default(), ctx);
        change.create_bar(request.bar.as_ref())?;
        change.create(request.pdrs, request.fars, request.qers)?;
        let changed = change.finish(&urrs)?;

        let id = Seid(self.next_session);
        self.next_session += 1;
        let session = Session {
            smf,
            remote: request.cp_seid,
            rules: changed.rules,
            order: changed.order,
            traffic: Traffic::default(),
            buffer: None,
            usage: usage.boxed(),
            rates: None,
            left_by_phone: Vec::new(),
        };
        self.store(id, session);
        self.use_paths(id, ctx);
        Ok((id, changed.created))
    }

    pub(crate) fn modification_requested(
        &mut self,
        smf: NodeId,
        id: Seid,
        request: SessionModificationRequest,
        whole: bool,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let created = request.create_fars.iter().map(|far| far.id);
        let updated = request.update_fars.iter().map(|far| far.id);
        let removed = request.remove_fars.iter().map(|far| far.id);
        let fars: Vec<_> = created.chain(updated).chain(removed).collect();
        let gives_up = request.flags.contains(ModificationFlags::DROBU);
        let result = self.modify(smf, id, request, whole, ctx);
        let is_changed = result.is_ok();
        let mut ended = Vec::new();
        let mut measured = Measured::default();
        let (cause, created_pdrs, failed_rule) = match result {
            Ok((created, tunnels, usage)) => {
                ctx.emit(|| Event::SessionModified(id));
                (ended, measured) = (tunnels, usage);
                (Cause::RequestAccepted, created, None)
            }
            Err(refusal) => {
                refusal.report(ctx);
                (refusal.cause, Vec::new(), refusal.rule)
            }
        };
        let response = SessionModificationResponse {
            cause,
            offending_element: None,
            created_pdrs,
            usage: core::mem::take(&mut measured.reports),
            failed_rule,
            more_reports: None,
            overload: None,
        };
        let remote = self.session_of(smf, id).map(Session::remote);
        self.answer(reply, Some(remote.unwrap_or_default()), response, ctx);
        for tunnel in ended {
            self.send_end_marker(tunnel, ctx);
        }
        if is_changed {
            // Before anything is forwarded, which a new quota may allow.
            self.usage_changed(id, measured, ctx);
            if gives_up {
                self.give_up_buffered(id, ctx);
            }
            self.rules_changed(id, &fars, ctx);
            self.forward_early(id, ctx);
        }
    }

    /// Makes all changes or none (TS 29.244 §6.3.3.3). Returns the tunnels that it chose, those
    /// to gNBs that get an end marker, and what was measured.
    fn modify(
        &mut self,
        smf: NodeId,
        id: Seid,
        request: SessionModificationRequest,
        whole: bool,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(Vec<CreatedPdr>, Vec<Tunnel>, Measured), Refusal> {
        let mut session = self.find(smf, id)?.clone();
        if !whole {
            return Err(Cause::ServiceNotSupported.into());
        }
        let now = ctx.now();
        let mut usage = session.usage.take().map_or_default(|usage| *usage);
        let (mut measured, urrs) = self.change_usage(&mut usage, &request, now)?;
        let mut change = self.change(session.rules.clone(), ctx);
        change.remove_bar(request.remove_bar.as_ref())?;
        change.create_bar(request.create_bar.as_ref())?;
        change.update_bar(request.update_bar.as_ref())?;
        change.remove(
            &request.remove_pdrs,
            &request.remove_fars,
            &request.remove_qers,
            &request.remove_urrs,
        )?;
        change.create(
            request.create_pdrs,
            request.create_fars,
            request.create_qers,
        )?;
        change.update(
            request.update_pdrs,
            request.update_fars,
            request.update_qers,
        )?;
        let Changed {
            rules,
            order,
            created,
            ended,
        } = change.finish(&urrs)?;
        self.leave_usage(&mut usage, (&session.rules, &rules), &mut measured, now);
        session.usage = usage.boxed();
        session.note_relays(&rules);
        if let Some(rates) = &mut session.rates {
            rates.keep(&rules);
        }
        (session.rules, session.order) = (rules, order);
        session.remote = request.cp_seid.unwrap_or(session.remote);
        self.store(id, session);
        self.use_paths(id, ctx);
        Ok((created, ended, measured))
    }

    pub(crate) fn deletion_requested(
        &mut self,
        smf: NodeId,
        id: Seid,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let result = self.find(smf, id).map(Session::remote);
        let mut usage = Vec::new();
        let (cause, remote) = match result {
            Ok(remote) => {
                self.give_up_buffered(id, ctx);
                self.give_up_early(id, ctx);
                usage = self.end_usage(id, ctx);
                self.remove(id);
                ctx.emit(|| Event::SessionDeleted(id));
                (Cause::RequestAccepted, remote)
            }
            Err(refusal) => {
                refusal.report(ctx);
                (refusal.cause, Seid::default())
            }
        };
        // Reports that the SMF has not answered are sent again, also after the session.
        let has_more = (self.delivery).is_waiting(|purpose| purpose.session() == Some(id));
        let response = SessionDeletionResponse {
            cause,
            offending_element: None,
            usage,
            more_reports: None,
            overload: None,
            flags: if has_more {
                DeletionResponseFlags::PURU
            } else {
                DeletionResponseFlags::default()
            },
        };
        self.answer(reply, Some(remote), response, ctx);
    }

    fn find(&self, smf: NodeId, id: Seid) -> Result<&Session, Refusal> {
        if !self.is_associated(smf) {
            return Err(Cause::NoEstablishedPfcpAssociation.into());
        }
        self.session_of(smf, id)
            .ok_or(Cause::SessionContextNotFound.into())
    }

    /// Starts to change rules. New tunnels get random numbers, so that those from before
    /// a restart are not used again soon (TS 23.527 §4.3.2).
    fn change<'a>(
        &'a self,
        rules: Rules,
        ctx: &'a mut Ctx<'_, Self>,
    ) -> Change<impl FnMut() -> Teid + 'a> {
        let tunnels = &self.tunnels;
        let choose = move || loop {
            let [a, b, c, d, ..] = ctx.random_u64().to_be_bytes();
            let teid = Teid(u32::from_be_bytes([a, b, c, d]));
            // 0 is for messages that are not about a tunnel (TS 29.281 §5.1).
            if teid != Teid(0) && !tunnels.contains_key(&teid) {
                return teid;
            }
        };
        Change::new(rules, self.config.n3_address, choose)
    }

    /// Stores a session, and how to find it.
    fn store(&mut self, id: Seid, session: Session) {
        self.remove(id);
        for teid in session.rules.tunnels() {
            self.tunnels.insert(teid, id);
        }
        for phone in session.rules.phones() {
            self.phones.insert((phone, id));
        }
        for address in session.rules.all_peers() {
            if let Some(peer) = self.peer_at(address) {
                self.served.insert((peer, id));
            }
        }
        self.sessions.insert(id, Box::new(session));
    }

    /// Deletes a session, if there is one with this name.
    pub(crate) fn remove(&mut self, id: Seid) {
        // A session has few tunnels and addresses, but the UPF has many.
        if let Some(old) = self.sessions.remove(&id) {
            for teid in old.rules.tunnels() {
                self.tunnels.remove(&teid);
            }
            for phone in old.rules.phones() {
                self.phones.remove(&(phone, id));
            }
            for address in old.rules.all_peers() {
                if let Some(peer) = self.peer_at(address) {
                    self.served.remove(&(peer, id));
                }
            }
        }
    }
}

impl Refusal {
    fn report(&self, ctx: &mut Ctx<'_, Upf>) {
        let (cause, rule): (Cause, Option<FailedRuleId>) = (self.cause, self.rule);
        ctx.emit(|| Event::Refused { cause, rule });
    }
}
