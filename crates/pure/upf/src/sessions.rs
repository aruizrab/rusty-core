//! Sessions, which SMFs create, change and delete (TS 29.244 §6.3).

use alloc::vec::Vec;

use rusty_core_codec::pfcp::{
    Addresses, Cause, CreatedPdr, FSeid, FailedRuleId, Ignored, PdnType, Seid,
    SessionDeletionResponse, SessionEstablishmentRequest, SessionEstablishmentResponse,
    SessionModificationRequest, SessionModificationResponse, delivery::ReplyTo,
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::Teid;
use serde::{Deserialize, Serialize};

use crate::{
    Event, Rules, Upf,
    rules::{Change, Refusal, refuse_buffering, refuse_usage_reports},
};

/// A session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    smf: NodeId,
    remote: FSeid,
    rules: Rules,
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
                }
            }
            Err(Refusal { cause, rule }) => SessionEstablishmentResponse {
                node,
                cause,
                offending_element: None,
                up_seid: None,
                created_pdrs: Vec::new(),
                failed_rule: rule,
            },
        };
        self.answer(reply, Some(remote.seid), response, ctx);
    }

    fn establish(
        &mut self,
        smf: NodeId,
        request: SessionEstablishmentRequest,
        whole: bool,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(Seid, Vec<CreatedPdr>), Refusal> {
        let is_ipv4 = matches!(request.pdn_type, None | Some(PdnType::Ipv4));
        if !whole || !is_ipv4 || request.inactivity_timer.is_some() {
            return Err(Cause::ServiceNotSupported.into());
        }
        let mut change = self.change(Rules::default(), ctx);
        refuse_usage_reports(request.urrs.first().map(|urr| urr.id))?;
        refuse_buffering(request.bar.map(|bar| bar.id))?;
        change.create(request.pdrs, request.fars, request.qers)?;
        let (rules, created) = change.finish()?;

        let id = Seid(self.next_session);
        self.next_session += 1;
        let remote = request.cp_seid;
        self.store(id, Session { smf, remote, rules });
        Ok((id, created))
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
        let result = self.modify(smf, id, request, whole, ctx);
        let (cause, created_pdrs, failed_rule) = match result {
            Ok(created) => {
                ctx.emit(|| Event::SessionModified(id));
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
            usage: Vec::new(),
            failed_rule,
            more_reports: None,
        };
        let remote = self.session_of(smf, id).map(Session::remote);
        self.answer(reply, Some(remote.unwrap_or_default()), response, ctx);
    }

    /// Makes all changes or none (TS 29.244 §6.3.3.3).
    fn modify(
        &mut self,
        smf: NodeId,
        id: Seid,
        request: SessionModificationRequest,
        whole: bool,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Vec<CreatedPdr>, Refusal> {
        let mut session = self.find(smf, id)?.clone();
        if !whole || request.inactivity_timer.is_some() {
            return Err(Cause::ServiceNotSupported.into());
        }
        let mut change = self.change(session.rules, ctx);
        refuse_usage_reports(first([
            request.create_urrs.first().map(|urr| urr.id),
            request.update_urrs.first().map(|urr| urr.id),
            request.remove_urrs.first().map(|urr| urr.id),
            request.query_urrs.first().map(|urr| urr.id),
        ]))?;
        refuse_buffering(first([
            request.create_bar.map(|bar| bar.id),
            request.update_bar.map(|bar| bar.id),
            request.remove_bar.map(|bar| bar.id),
        ]))?;
        change.remove(
            &request.remove_pdrs,
            &request.remove_fars,
            &request.remove_qers,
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
        let (rules, created) = change.finish()?;
        session.rules = rules;
        session.remote = request.cp_seid.unwrap_or(session.remote);
        self.store(id, session);
        Ok(created)
    }

    pub(crate) fn deletion_requested(
        &mut self,
        smf: NodeId,
        id: Seid,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let result = self.find(smf, id);
        let result = result.map(|session| (session.remote(), session.rules.tunnels()));
        let (cause, remote) = match result {
            Ok((remote, tunnels)) => {
                self.sessions.remove(&id);
                for teid in tunnels {
                    self.tunnels.remove(&teid);
                }
                ctx.emit(|| Event::SessionDeleted(id));
                (Cause::RequestAccepted, remote)
            }
            Err(refusal) => {
                refusal.report(ctx);
                (refusal.cause, Seid::default())
            }
        };
        let response = SessionDeletionResponse {
            cause,
            offending_element: None,
            usage: Vec::new(),
            more_reports: None,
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

    /// Stores a session, and which tunnels belong to it.
    fn store(&mut self, id: Seid, session: Session) {
        // A session has few tunnels, but the UPF has many.
        if let Some(old) = self.sessions.get(&id) {
            for teid in old.rules.tunnels() {
                self.tunnels.remove(&teid);
            }
        }
        for teid in session.rules.tunnels() {
            self.tunnels.insert(teid, id);
        }
        self.sessions.insert(id, session);
    }
}

fn first<T, const N: usize>(ids: [Option<T>; N]) -> Option<T> {
    ids.into_iter().flatten().next()
}

impl Refusal {
    fn report(&self, ctx: &mut Ctx<'_, Upf>) {
        let (cause, rule): (Cause, Option<FailedRuleId>) = (self.cause, self.rule);
        ctx.emit(|| Event::Refused { cause, rule });
    }
}
