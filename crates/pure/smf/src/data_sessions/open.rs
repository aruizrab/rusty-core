//! Opens a data session (TS 23.502 §4.3.2.2.1, TS 24.501 §6.4.1).

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    nas::{
        NasContainer, Side,
        sm::{self, EstablishmentReject, SmCause, Status, Transaction},
    },
    ngap::{Cause, CauseRadioNetwork, SetupResponseTransfer},
    pfcp::{CreatedPdr, Seid, Tunnel},
    sbi::{
        Life, Request, RequestId,
        namf::{self, N1N2MessageTransfer, Transferred},
        nsmf::{self, CreateSmContext, SmContextRef, Updated},
        nudm::{self, GetSessionData, RegisterSmf, SessionData},
    },
};
use rusty_core_node::{Ctx, NodeId, Time};
use rusty_core_types::{Dnn, PduSessionId, Supi, collections::BTreeSet};

use super::{
    Asker, Chain, DataSession, End, Offer, Stage, UserPlane, Way, answer_other_session,
    answer_unreadable, encode,
    modification::{is_handover, refused_flows},
    protection::is_unprotected,
    update_error,
};
use crate::{
    DataNetwork, Event, NewSession, NoUpf, NotSent, Smf,
    policy::{self, Anchor, Choice, Refusal, Share, Terms, Wish},
    pool::Pool,
    rules::{self, PlaneChange},
    ways::{Choices, Ways},
};

/// How long the UDM and the PCF may take together. Our choice: shorter than a phone waits for the network
/// (T3580, 16 seconds), so that it is told before it asks again.
const UDM_TIMEOUT: Duration = Duration::from_secs(10);
/// After this time, a session that needs another UPF, or one that restarted, makes no new try. Our
/// choice, for the same reason, although the last try can take longer than the phone waits. The end keeps
/// UPFs that always lose it from making the SMF ask for ever.
const PATIENCE: Duration = Duration::from_secs(15);
/// How long to wait before the AMF is asked again about a phone that was registering, and
/// how often to ask. Our choice.
pub(super) const RETRY_AFTER: Duration = Duration::from_secs(2);
pub(super) const MAX_TRIES: u8 = 5;
/// How long the AMF and the gNB may take to set a session up. Our choice: longer than the
/// AMF holds messages back while a phone switches to new keys, which can take 30 seconds.
pub(super) const GNB_TIMEOUT: Duration = Duration::from_secs(60);

/// Says which UPF a session gets and by which way, or why none.
fn which_upf(
    (supi, session): (Supi, PduSessionId),
    chosen: &Result<(Choice<'_>, Vec<NodeId>), NoUpf>,
) -> Event {
    match chosen {
        Ok((Choice { anchor, reason, .. }, between)) => Event::UpfChosen {
            supi,
            session,
            upf: anchor.upf,
            through: between.iter().rev().copied().collect(),
            reason: *reason,
        },
        Err(reason) => Event::NoUpf {
            supi,
            session,
            reason: *reason,
        },
    }
}

impl Smf {
    /// Steps 3 and 4.
    pub(super) fn creation_requested(
        &mut self,
        amf: NodeId,
        request: Request<CreateSmContext>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let create = Asker {
            node: amf,
            request: request.id,
            after: None,
        };
        let CreateSmContext {
            supi,
            guami,
            session,
            slice,
            dnn,
            nas,
            gnb,
            has_priority,
            recovery_time,
        } = request.operation;
        match self.amfs.heard(amf, recovery_time) {
            Life::Current => {}
            Life::New => self.end_former_sessions(amf, ctx),
            // The phone asked an AMF that has forgotten it since.
            Life::Former => {
                let error = nsmf::Error::SystemFailure;
                return self.answer_creation(create, Err((error, None)), ctx);
            }
        }
        if self.has_newer(amf, supi, session, create.request) {
            let error = nsmf::Error::LateOverlappingRequest;
            return self.answer_creation(create, Err((error, None)), ctx);
        }
        let (transaction, wish) = match read_request(session, &nas) {
            Ok(request) => request,
            Err(nas) => {
                let error = nsmf::Error::N1SmError;
                return self.answer_creation(create, Err((error, nas)), ctx);
            }
        };
        self.replace(amf, supi, session, ctx);
        let networks = self.config.networks.get(&slice);
        let network = networks.and_then(|networks| networks.get_key_value(&dnn));
        let network = network.ok_or_else(|| self.unknown_network(&dnn));
        let network = network.and_then(|(dnn, _)| match self.congestion(slice, ctx) {
            Some(refusal) if !has_priority => Err(refusal),
            _ => Ok(dnn),
        });
        let dnn = match network {
            Ok(dnn) => dnn.clone(),
            Err(refusal) => {
                let nas = encode(&sm::Message {
                    session: Some(session),
                    transaction: Some(transaction),
                    body: refusal.reject.into(),
                });
                let error = refusal.error;
                self.answer_creation(create, Err((error, nas)), ctx);
                return ctx.emit(|| Event::DataSessionRefused {
                    supi,
                    session,
                    cause: refusal.reject.cause,
                });
            }
        };
        let id = SmContextRef(self.data_sessions.new_id());
        let data = DataSession {
            amf,
            newest: create.request,
            supi,
            session,
            slice,
            dnn,
            plmn: guami.plmn,
            gnb,
            has_priority,
            transaction,
            stage: Stage::Checking { create, wish },
            timer: None,
            question: None,
            data_waits: false,
            in_vain: 0,
            drops: false,
            call: None,
            user_plane: None,
            chain: None,
            for_gnb: None,
            registration: None,
            is_counted: false,
            policy: None,
            handover: None,
            relay: None,
        };
        self.data_sessions.contexts.insert(id, Box::new(data));
        let of_phone = self.data_sessions.by_phone.entry(supi).or_default();
        of_phone.insert(session, id);
        self.count_or_check(id, create, wish, ctx);
    }

    /// Asks the UDM what the phone may have.
    pub(super) fn check(
        &mut self,
        id: SmContextRef,
        create: Asker,
        wish: Wish,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let (supi, slice, dnn) = (session.supi, session.slice, session.dnn.clone());
        let stage = Stage::Checking { create, wish };
        self.enter(id, stage, Some(UDM_TIMEOUT), ctx);
        let operation = GetSessionData { supi, slice, dnn };
        let request = |id| nudm::Message::GetSessionData(Request { id, operation }).into();
        self.ask(id, self.config.udm, request, ctx);
    }

    /// Whether the phone has a session with this number for which the AMF asked later. Then the
    /// phone does not wait for the older one any more (TS 29.502 §5.2.3.3.1.2).
    fn has_newer(
        &self,
        amf: NodeId,
        supi: Supi,
        session: PduSessionId,
        request: RequestId,
    ) -> bool {
        let of_phone = self.data_sessions.by_phone.get(&supi);
        let known = of_phone.and_then(|sessions| sessions.get(&session));
        let known = known.and_then(|id| self.data_sessions.contexts.get(id));
        // The numbers of different AMFs say nothing about their order.
        known.is_some_and(|known| known.amf == amf && known.newest > request)
    }

    /// An AMF restarted, so nobody can use what its former life asked for (TS 23.527 §6.4.2).
    fn end_former_sessions(&mut self, amf: NodeId, ctx: &mut Ctx<'_, Self>) {
        let all = &self.data_sessions.contexts;
        let of_amf = all.iter().filter(|(_, session)| session.amf == amf);
        let ids: Vec<_> = of_amf.map(|(id, _)| *id).collect();
        ctx.emit(|| Event::PeerRestarted(amf));
        for id in ids {
            self.close(id, End::ByAmf, ctx);
        }
    }

    /// A phone starts anew with a number that it already uses, so it does not have the old
    /// session any more (TS 24.501 §6.4.1.7 c).
    fn replace(&mut self, amf: NodeId, supi: Supi, session: PduSessionId, ctx: &mut Ctx<'_, Self>) {
        let of_phone = self.data_sessions.by_phone.get(&supi);
        let Some(&old) = of_phone.and_then(|sessions| sessions.get(&session)) else {
            return;
        };
        // Another AMF still thinks that it has the session (TS 29.502 §5.2.2.2.1).
        let end = if self.is_known_to(amf, old) {
            End::ByAmf
        } else {
            End::Released
        };
        self.close(old, end, ctx);
    }

    /// TS 24.501 §6.4.1.4.1: #70 says that the data network exists, but in another slice.
    fn unknown_network(&self, dnn: &Dnn) -> Refusal {
        let mut slices = self.config.networks.values();
        let cause = if slices.any(|networks| networks.contains_key(dnn)) {
            SmCause::MissingOrUnknownDnnInSlice
        } else {
            SmCause::MissingOrUnknownDnn
        };
        Refusal::new(nsmf::Error::DnnNotSupported, cause)
    }

    pub(super) fn answer_is_late(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let error = nsmf::Error::PeerNotResponding;
        self.refuse(id, Refusal::new(error, SmCause::NetworkFailure), ctx);
    }

    /// Steps 5 to 10. The AMF gets its answer once nothing but the UPF can fail.
    pub(super) fn subscription_answered(
        &mut self,
        id: SmContextRef,
        result: Result<SessionData, nudm::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let Stage::Checking { create, wish } = session.stage else {
            return;
        };
        let terms = result
            .map_err(Refusal::by_udm)
            .and_then(|subscription| self.decide(id, wish, &subscription));
        if let Ok(terms) = &terms
            && self.ask_for_policy(id, terms, ctx)
        {
            // The timer goes on.
            if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
                session.stage = Stage::Authorizing {
                    create,
                    terms: terms.clone(),
                    newer: None,
                };
            }
            return;
        }
        self.go_on_with(id, create, terms, ctx);
    }

    /// What the phone gets without a PCF.
    fn decide(
        &self,
        id: SmContextRef,
        wish: Wish,
        subscription: &SessionData,
    ) -> Result<Terms, Refusal> {
        let failure = Refusal::new(nsmf::Error::SystemFailure, SmCause::NetworkFailure);
        let session = self.data_sessions.contexts.get(&id).ok_or(failure)?;
        let networks = self.config.networks.get(&session.slice);
        let network = networks.and_then(|networks| networks.get(&session.dnn));
        policy::decide(wish, subscription, network.ok_or(failure)?)
    }

    /// Creates the user plane once it is certain what the session may do, or refuses it.
    pub(super) fn go_on_with(
        &mut self,
        id: SmContextRef,
        create: Asker,
        terms: Result<Terms, Refusal>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let until = ctx.now().after(PATIENCE);
        let full = self.full_upfs(id, ctx);
        let stage = terms.and_then(|terms| self.create_or_wait(id, terms, until, &full, ctx));
        match stage {
            Ok(stage) => {
                self.enter(id, stage, None, ctx);
                self.answer_creation(create, Ok(id), ctx);
            }
            Err(refusal) => self.refuse(id, refusal, ctx),
        }
    }

    /// Asks a UPF for the user plane. If there is none, but one that restarted will soon have a new
    /// association, the session waits for that.
    fn create_or_wait(
        &mut self,
        id: SmContextRef,
        terms: Terms,
        until: Time,
        full: &BTreeSet<NodeId>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Stage, Refusal> {
        if !self.has_to_wait(id, full) {
            return self.create_user_plane(id, terms, until, full, ctx);
        }
        if let Some(session) = self.data_sessions.contexts.get(&id) {
            let (supi, session) = (session.supi, session.session);
            ctx.emit(|| Event::DataSessionWaits { supi, session });
        }
        Ok(Stage::Waiting { terms, until })
    }

    fn create_user_plane(
        &mut self,
        id: SmContextRef,
        terms: Terms,
        until: Time,
        full: &BTreeSet<NodeId>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Stage, Refusal> {
        let failure = Refusal::new(nsmf::Error::SystemFailure, SmCause::NetworkFailure);
        let session = self.data_sessions.contexts.get(&id).ok_or(failure)?;
        let (supi, number) = (session.supi, session.session);
        let (slice, dnn) = (session.slice, session.dnn.clone());
        let policy = session.policy.as_deref();
        let is_open = !policy.is_some_and(|policy| policy.is_stopped);
        let counted = policy.and_then(|policy| Some((policy.reference, policy.monitoring?)));
        let no_upf = Refusal::new(
            nsmf::Error::PeerNotResponding,
            SmCause::InsufficientResources,
        );
        let no_address = Refusal::new(
            nsmf::Error::InsufficientResources,
            SmCause::InsufficientSliceAndDnnResources,
        );
        let chosen = self.choose_upf(session, full).ok_or(failure)?;
        // Otherwise there is nothing to choose.
        if self.config.upfs.len() > 1 {
            ctx.emit(|| which_upf((supi, number), &chosen));
        }
        let (
            Choice {
                anchor: &Anchor { upf, addresses, .. },
                instead_of,
                ..
            },
            between,
        ) = chosen.map_err(|why| match why {
            NoUpf::OutOfReach | NoUpf::NotWorking => no_upf,
            NoUpf::NoAddresses => no_address,
            NoUpf::Full => self.no_upf_takes_it(ctx),
        })?;

        let first_place = self.data_sessions.first_place;
        let pools = self.data_sessions.pools.entry(slice).or_default();
        let pools = pools.entry(dnn.clone()).or_default();
        let pool = pools.entry(upf).or_default();
        let address = pool.take(addresses, first_place).ok_or(no_address)?;
        if let Some(full) = instead_of {
            pool.takes_for(address, full);
            pools.entry(full).or_default().elsewhere += 1;
        }
        // The message can only fail if a rate cannot be written.
        let accept = rules::accept(&terms, address, slice, dnn.clone());
        let session = self.data_sessions.contexts.get_mut(&id);
        let accept = session.and_then(|session| session.message(Some(session.transaction), accept));
        let result = accept.ok_or(failure).and_then(|accept| {
            let monitoring = counted.map(|(_, monitoring)| monitoring);
            let rules = NewSession {
                is_watched: between.is_empty(),
                ..rules::user_plane(address, &dnn, &terms, is_open, monitoring)
            };
            let seid = self
                .establish(upf, rules, ctx)
                .map_err(|error| match error {
                    NotSent::NotAssociated => no_upf,
                    NotSent::UnknownSession | NotSent::Busy | NotSent::Invalid(_) => failure,
                })?;
            Ok((seid, accept))
        });
        let (seid, accept) = match result {
            Ok(created) => created,
            Err(refusal) => {
                self.data_sessions.give_back(slice, &dnn, address);
                return Err(refusal);
            }
        };
        let plane = UserPlane {
            context: Some(id),
            supi,
            session: number,
            slice,
            dnn,
            address: Some(address),
        };
        self.data_sessions.user_planes.insert(seid, plane);
        if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
            session.user_plane = Some(seid);
            session.chain = (!between.is_empty()).then(|| Box::new(Chain::new(between)));
            if let Some(policy) = session.policy.as_deref_mut() {
                policy.has_open_gates = is_open;
            }
            if let Some((policy, monitoring)) = counted {
                self.start_counting((id, seid), policy, Some(monitoring));
            }
        }
        Ok(Stage::Creating {
            terms,
            accept,
            until,
        })
    }

    /// The UPF restarted or fell silent before it created the user plane. While the phone waits, the
    /// SMF asks again: another UPF at once, or one that restarted when they are associated again.
    /// Returns whether it does.
    pub(super) fn try_again(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) -> bool {
        let session = self.data_sessions.contexts.get(&id);
        let Some(Stage::Creating { terms, until, .. }) = session.map(|session| &session.stage)
        else {
            return false;
        };
        let is_possible = ctx.now() < *until;
        if is_possible {
            let (terms, until) = (terms.clone(), *until);
            self.forget_counting(id);
            // The other UPFs on the way may have it already, and the gNB must not get the old tunnel.
            self.drop_user_plane(id, ctx);
            if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
                session.for_gnb = None;
            }
            let full = self.full_upfs(id, ctx);
            self.create_again(id, terms, until, &full, ctx);
        }
        is_possible
    }

    fn create_again(
        &mut self,
        id: SmContextRef,
        terms: Terms,
        until: Time,
        full: &BTreeSet<NodeId>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match self.create_or_wait(id, terms, until, full, ctx) {
            Ok(stage) => self.enter(id, stage, None, ctx),
            Err(refusal) => self.reject_late(id, refusal.reject.cause, ctx),
        }
    }

    /// The network of a session, and how many sessions each UPF has there.
    fn network_of(
        &self,
        session: &DataSession,
    ) -> Option<(&DataNetwork, impl Fn(NodeId) -> Share + use<'_>)> {
        let networks = self.config.networks.get(&session.slice)?;
        let network = networks.get(&session.dnn)?;
        let pools = self.data_sessions.pools.get(&session.slice);
        let pools = pools.and_then(|pools| pools.get(&session.dnn));
        let sessions = move |upf| {
            pools
                .and_then(|pools| pools.get(&upf))
                .map_or(Share::default(), Pool::share)
        };
        Some((network, sessions))
    }

    /// The ways of a session through the UPFs that are like this, and those without the ones that are full.
    fn choices(
        &self,
        session: &DataSession,
        network: &DataNetwork,
        is_usable: impl Fn(NodeId) -> bool,
        full: &BTreeSet<NodeId>,
    ) -> Choices {
        let ways = |is_usable: &dyn Fn(NodeId) -> bool| {
            let at = (session.slice, session.gnb);
            Ways::new(&network.anchors, &self.config.waypoints, at, is_usable)
        };
        let has_room = |upf: NodeId| is_usable(upf) && !full.contains(&upf);
        Choices {
            all: None,
            working: ways(&is_usable),
            with_room: (!full.is_empty()).then(|| ways(&has_room)),
        }
    }

    /// Chooses among the UPFs that work, and says which ones are on the way there, beginning at the chosen one. `None`
    /// if the SMF does not know the network.
    fn choose_upf(
        &self,
        session: &DataSession,
        full: &BTreeSet<NodeId>,
    ) -> Option<Result<(Choice<'_>, Vec<NodeId>), NoUpf>> {
        let (network, sessions) = self.network_of(session)?;
        let works = |upf| self.is_associated(upf);
        let mut choices = self.choices(session, network, works, full);
        if !self.config.upfs.iter().all(|&upf| works(upf)) {
            let nobody = BTreeSet::new();
            let all = self.choices(session, network, |_| true, &nobody);
            choices.all = Some(all.working);
        }
        let chosen = network.anchor_for(&choices, sessions);
        Some(chosen.map(|choice| (choice, choices.open().before(choice.anchor.upf))))
    }

    /// Whether no UPF can take a session now, but soon one can, because it or one on the way to it
    /// restarted.
    fn has_to_wait(&self, id: SmContextRef, full: &BTreeSet<NodeId>) -> bool {
        let session = self.data_sessions.contexts.get(&id);
        let known = session.and_then(|session| Some((session, self.network_of(session)?)));
        known.is_some_and(|(session, (network, sessions))| {
            let works = |upf| self.is_associated(upf);
            let now = self.choices(session, network, works, full);
            let is_up_soon = |upf| works(upf) || self.returning.contains(&upf);
            let soon = || self.choices(session, network, is_up_soon, full);
            network.has_to_wait(&now, soon, sessions)
        })
    }

    /// A UPF that restarted has its new association, or there will be none very soon.
    pub(crate) fn end_waiting(&mut self, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        self.returning.remove(&upf);
        let all = self.data_sessions.contexts.iter();
        let waiting = all.filter_map(|(id, session)| match &session.stage {
            Stage::Waiting { terms, until } => Some((*id, terms.clone(), *until)),
            _ => None,
        });
        for (id, terms, until) in waiting.collect::<Vec<_>>() {
            let full = self.full_upfs(id, ctx);
            if !self.has_to_wait(id, &full) {
                // It is refused if there is still no UPF.
                self.create_again(id, terms, until, &full, ctx);
            }
        }
    }

    /// Refuses a session before the AMF knows its context (TS 29.502 §5.2.2.2.1).
    pub(super) fn refuse(&mut self, id: SmContextRef, refusal: Refusal, ctx: &mut Ctx<'_, Self>) {
        let Some(data) = self.forget(id, ctx) else {
            return;
        };
        let Refusal { error, reject } = refusal;
        if let Stage::Counting { create, .. }
        | Stage::Checking { create, .. }
        | Stage::Authorizing { create, .. } = data.stage
        {
            let nas = data.reject(reject);
            self.answer_creation(create, Err((error, nas)), ctx);
        }
        ctx.emit(|| Event::DataSessionRefused {
            supi: data.supi,
            session: data.session,
            cause: reject.cause,
        });
    }

    /// Refuses a session after the AMF was told its context (step 18).
    pub(super) fn reject_late(
        &mut self,
        id: SmContextRef,
        cause: SmCause,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let operation = N1N2MessageTransfer {
            supi: session.supi,
            session: session.session,
            context: id,
            slice: session.slice,
            nas: session.reject(EstablishmentReject::new(cause)),
            gnb: None,
            skip_if_idle: true,
            notify: None,
            recovery_time: self.recovery_time,
        };
        let request = |id| namf::Message::N1N2MessageTransfer(Request { id, operation }).into();
        self.tell(session.amf, request, ctx);
        self.close(id, End::Refused(cause), ctx);
    }

    /// Step 10b: the UPF at the gNB is ready.
    pub(super) fn user_plane_created(
        &mut self,
        id: SmContextRef,
        created: &[CreatedPdr],
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let Stage::Creating { terms, .. } = &session.stage else {
            return;
        };
        let transfer = rules::uplink_tunnel(created)
            .and_then(|uplink| rules::setup_request(terms, uplink).encode().ok());
        let Some(transfer) = transfer else {
            // The UPF accepted without a tunnel that can be used.
            return self.reject_late(id, SmCause::NetworkFailure, ctx);
        };
        session.for_gnb = Some(transfer);
        self.offer_once_connected(id, ctx);
    }

    /// Goes on if packets for the phone get to the UPF at the gNB.
    pub(super) fn offer_once_connected(&mut self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        if let Some(Stage::Creating { accept, .. }) = session.map(|session| &session.stage)
            && !self.chain_is_open(id)
        {
            let accept = accept.clone();
            self.offer(id, Offer { accept, tries: 0 }, ctx);
        }
    }

    /// Step 11: has the AMF tell the phone and the gNB.
    pub(super) fn offer(&mut self, id: SmContextRef, mut offer: Offer, ctx: &mut Ctx<'_, Self>) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        let amf = session.amf;
        let operation = N1N2MessageTransfer {
            supi: session.supi,
            session: session.session,
            context: id,
            slice: session.slice,
            nas: Some(offer.accept.clone()),
            gnb: session.for_gnb.clone().map(nsmf::ToGnb::SetUp),
            skip_if_idle: false,
            notify: None,
            recovery_time: self.recovery_time,
        };
        offer.tries += 1;
        self.enter(id, Stage::Offering(offer), Some(GNB_TIMEOUT), ctx);
        let request = |id| namf::Message::N1N2MessageTransfer(Request { id, operation }).into();
        self.ask(id, amf, request, ctx);
        self.change_gates(id, ctx);
        self.change_counting(id, ctx);
    }

    /// What the AMF did with a message for the phone or the gNB.
    pub(super) fn transfer_answered(
        &mut self,
        id: SmContextRef,
        result: Result<Transferred, namf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get(&id) else {
            return;
        };
        match (&session.stage, result) {
            (
                Stage::Offering(offer),
                Err(namf::Error::RegistrationOngoing | namf::Error::InsufficientResources),
            ) if offer.tries < MAX_TRIES => {
                let offer = offer.clone();
                self.enter(id, Stage::Postponed(offer), Some(RETRY_AFTER), ctx);
            }
            (_, Ok(Transferred::Initiated)) => {}
            (
                Stage::Releasing(_),
                Err(namf::Error::RegistrationOngoing | namf::Error::InsufficientResources),
            ) => self.tell_of_release_soon(id, ctx),
            // Another SMF has a newer session with this number, so the AMF must not be told
            // (TS 29.518 §5.2.2.3.1.2).
            (Stage::Offering(_) | Stage::Releasing(_), Err(namf::Error::InvalidSmContext)) => {
                self.close(id, End::ByAmf, ctx);
            }
            // Neither the phone nor the gNB can be told. So the session is not set up, or
            // there is nothing left to release (TS 23.502 §4.3.4.2, step 3b).
            (Stage::Offering(_) | Stage::Releasing(_), _) => self.close(id, End::Released, ctx),
            _ => {}
        }
    }

    /// Steps 14 to 16: the gNB has set the session up.
    pub(super) fn set_up(
        &mut self,
        id: SmContextRef,
        update: Asker,
        response: Option<&SetupResponseTransfer>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let session = self.data_sessions.contexts.get(&id);
        match session.map(|session| (&session.stage, session.user_plane)) {
            // A call for the phone can arrive when it has come back by itself. Then the AMF has the
            // gNB make another tunnel, and the one that the SMF knows is gone.
            Some((
                stage @ (Stage::Offering(_)
                | Stage::Activating
                | Stage::Active
                | Stage::Suspended
                | Stage::Connecting { .. }),
                Some(seid),
            )) => {
                let is_busy = matches!(stage, Stage::Connecting { .. });
                let accepted = response
                    .filter(|response| self.accepts_protection(id, response.protected, ctx));
                let Some(tunnel) = accepted.and_then(rules::downlink_tunnel) else {
                    let error = nsmf::Error::N2SmError;
                    self.answer_update(update, Err(update_error(error)), ctx);
                    return self.release_from_network(id, SmCause::NetworkFailure, ctx);
                };
                let refused =
                    response.map_or_default(|response| refused_flows(&response.failed_flows));
                self.gnb_took(id, refused, ctx);
                if is_busy {
                    return self.connect_next(id, (update, tunnel, Way::SetUp), ctx);
                }
                self.connect(id, seid, tunnel, (update, Way::SetUp), ctx);
            }
            // It crossed a release, which the gNB answers too.
            Some((Stage::Releasing(_), _)) => {
                self.answer_update(update, Ok(Updated::default()), ctx);
            }
            _ => self.answer_update(update, Err(update_error(nsmf::Error::SystemFailure)), ctx),
        }
    }

    /// Step 16a: has the UPF send packets for the phone through this tunnel.
    pub(super) fn connect(
        &mut self,
        id: SmContextRef,
        seid: Seid,
        tunnel: Tunnel,
        (update, way): (Asker, Way),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let stage = Stage::Connecting {
            update,
            way,
            then_suspend: None,
            then_activate: None,
            then_connect: None,
        };
        self.enter(id, stage, None, ctx);
        let ends_old = way != Way::SetUp && self.sends_end_markers(seid);
        let change = PlaneChange::Towards(tunnel, ends_old);
        if self.change_plane(seid, change, ctx).is_err() {
            self.user_plane_failed(id, SmCause::NetworkFailure, ctx);
        }
    }

    /// Steps 14 and 18: the gNB has not set the session up. The phone did not get the message
    /// that accepts a new one (TS 24.501 §6.4.1.7 e). If it is going to another gNB, that one is asked
    /// soon (TS 23.502 §4.9.1.2.1).
    pub(super) fn not_set_up(
        &mut self,
        id: SmContextRef,
        update: Asker,
        cause: Option<Cause>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.gnb_was_asked(id, ctx);
        let is_unprotected = cause.is_some_and(is_unprotected);
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        match &session.stage {
            Stage::Offering(offer) if is_handover(cause) && offer.tries < MAX_TRIES => {
                let offer = offer.clone();
                self.answer_update(update, Ok(Updated::default()), ctx);
                self.enter(id, Stage::Postponed(offer), Some(RETRY_AFTER), ctx);
            }
            Stage::Offering(_) => {
                let cause = SmCause::InsufficientResources;
                let nas = session.reject(EstablishmentReject::new(cause));
                if is_unprotected {
                    self.tell_unprotected(id, ctx);
                }
                self.answer_update(update, Ok(Updated { nas, gnb: None }), ctx);
                self.close(id, End::Refused(cause), ctx);
            }
            Stage::Activating | Stage::Active | Stage::Connecting { .. } if is_unprotected => {
                self.release_unprotected(id, update, ctx);
            }
            // TS 29.502 §5.2.2.3.2.2, step 3.
            Stage::Activating if is_handover(cause) || has_it_already(cause) => {
                self.give_up_activating(id, Some(update), ctx);
            }
            Stage::Activating => {
                self.drop_for_a_while(id, update, ctx);
            }
            // The tunnel that the SMF knows is gone, see `set_up`.
            Stage::Active | Stage::Connecting { .. } => self.suspend(id, update, ctx),
            Stage::Releasing(_) => self.gnb_released(id, update, ctx),
            _ => self.answer_update(update, Err(update_error(nsmf::Error::SystemFailure)), ctx),
        }
    }

    /// The session stays without a tunnel, and what waits for the phone is lost. Another try at once
    /// would most likely end the same.
    pub(super) fn give_up_activating(
        &mut self,
        id: SmContextRef,
        update: Option<Asker>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
            session.data_waits = false;
        }
        self.take_down(id, (update, None), PlaneChange::GiveUpWaiting, ctx);
    }

    /// Steps 16b to 17: packets can go both ways, for the first time or again. If the gNB
    /// asked for that itself, it learns so.
    pub(super) fn user_plane_connected(
        &mut self,
        id: SmContextRef,
        (update, way): (Asker, Way),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        let gnb = session.for_asking_gnb(way);
        if session.registration.is_some() {
            self.enter(id, Stage::Active, None, ctx);
            return self.answer_update(update, Ok(Updated { nas: None, gnb }), ctx);
        }
        let operation = RegisterSmf {
            supi: session.supi,
            session: session.session,
            slice: session.slice,
            dnn: session.dnn.clone(),
            plmn: session.plmn,
            recovery_time: self.recovery_time,
        };
        let (supi, number) = (session.supi, session.session);
        let anchor = session.anchor();
        let flows = session
            .policy
            .as_ref()
            .map_or_default(|policy| policy.own_flows());
        self.enter(id, Stage::Active, None, ctx);
        let request = |id| nudm::Message::RegisterSmf(Request { id, operation }).into();
        let udm = self.config.udm;
        let registration = self.tell_until_answered(udm, request, ctx);
        if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
            session.registration = Some(registration);
        }
        self.wait_for(id, udm, registration);
        self.answer_update(update, Ok(Updated { nas: None, gnb }), ctx);
        let plane = anchor.and_then(|seid| self.data_sessions.user_planes.get(&seid));
        if let Some(address) = plane.and_then(|plane| plane.address) {
            ctx.emit(|| Event::DataSessionOpened {
                supi,
                session: number,
                address,
                flows,
            });
        }
    }

    /// A session that the UDM does not accept has to end. If the UDM does not answer, it
    /// can stay: the subscription was checked.
    pub(super) fn registration_answered(
        &mut self,
        id: SmContextRef,
        result: Result<(), nudm::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Err(error) = result else {
            return;
        };
        let Some(session) = self.data_sessions.contexts.get_mut(&id) else {
            return;
        };
        session.registration = None;
        // It could be on its way out already.
        if !session.stage.is_offered() {
            return;
        }
        let cause = match error {
            // TS 29.524 §5.3.2.2.
            nudm::Error::UserNotFound => SmCause::UserAuthenticationOrAuthorizationFailed,
            nudm::Error::DnnNotAllowed => SmCause::MissingOrUnknownDnnInSlice,
            _ => SmCause::NetworkFailure,
        };
        self.release_from_network(id, cause, ctx);
    }
}

/// Reads the request for a session. If that fails, returns what to tell the phone.
fn read_request(
    session: PduSessionId,
    nas: &NasContainer,
) -> Result<(Transaction, Wish), Option<NasContainer>> {
    let message =
        sm::Message::decode(&nas.0).map_err(|error| answer_unreadable(error, |_, _| false))?;
    if message.session != Some(session) {
        return Err(answer_other_session(&message));
    }
    let transaction = message.transaction;
    let cause = match (message.body, transaction) {
        (sm::Body::EstablishmentRequest(request), Some(transaction)) => {
            return Ok((transaction, request.into()));
        }
        // TS 24.501 §7.3.1 c.
        (sm::Body::EstablishmentRequest(_) | sm::Body::ReleaseRequest(_), None) => {
            SmCause::InvalidPtiValue
        }
        // TS 24.501 §7.3.1 a.
        (sm::Body::ReleaseComplete(_), _) => SmCause::PtiMismatch,
        // TS 24.501 §7.4.
        (body, _) if !body.is_for(Side::Network) => SmCause::MessageTypeNotImplemented,
        _ => SmCause::MessageTypeNotCompatible,
    };
    let session = Some(session);
    let body = Status { cause }.into();
    Err(encode(&sm::Message {
        session,
        transaction,
        body,
    }))
}

/// Whether a gNB refuses a session because it still has it (TS 38.413 §8.2.1.4). The AMF has that one
/// released before the next try, which then works.
const fn has_it_already(cause: Option<Cause>) -> bool {
    matches!(
        cause,
        Some(Cause::RadioNetwork(
            CauseRadioNetwork::MultiplePduSessionIdInstances
        ))
    )
}
