//! Unified data management and its repository (UDM and UDR).
//!
//! [`Udm`] is the state machine. It knows what the home network stores about each
//! [`Subscriber`], makes the challenges that authenticate phones, and keeps the
//! results (TS 29.503 §5.4). It tells the AMF what a phone may do (§5.2) and
//! remembers which AMF serves it, and which SMF each of its data sessions (§5.3).
//! It tells an SMF which data sessions a phone may have (§5.2).
//!
//! An AMF or an SMF that registers for a phone, or ends that, says when it started. If that is later than before, it
//! restarted, and the UDM forgets everything that it served in its former life (TS 23.527 §6.4.2).
//! After a restart of its own, the UDM does not learn again who serves a phone until somebody
//! registers for it (issue #686).
//!
//! A phone can conceal its identity in a SUCI. The UDM reveals it with a
//! [`HomeNetworkKey`], the function that TS 33.501 §6.12.5 calls SIDF. It also takes an
//! identity that is not concealed, even if it has such keys.
//!
//! All of its state serializes, keys included, so that a snapshot is complete. Never put a
//! [`Subscriber`] or a [`HomeNetworkKey`] in an event or an API response.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod concealment;
mod sequence;
mod subscriber;
mod vector;

use core::num::NonZeroU8;

use rusty_core_codec::sbi::{
    AnsweredRequests, Arrival, Life, OwnOverload, Peers, Request, RequestId, SupiOrSuci,
    nudm::{
        AccessData, AuthData, AuthEvent, DeregisterAmf, DeregisterSmf, Error, GenerateAuthData,
        GetAccessData, GetSessionData, RegisterAmf, RegisterSmf, SessionData,
    },
};
use rusty_core_node::{Ctx, Input, Node, NodeId, Time};
use rusty_core_types::{
    Dnn, Guami, PduSessionId, Plmn, ServingNetworkName, SmallMap, Snssai, Supi,
    collections::BTreeMap,
};
use serde::{Deserialize, Serialize};

/// What the UDM and its peers send each other.
pub use concealment::HomeNetworkKey;
pub use rusty_core_codec::sbi::nudm::Message;
pub use rusty_core_codec::sbi::nudm::{InvalidSlices, SubscribedSlices};
pub use sequence::{InvalidSequenceNumber, SequenceNumber};
pub use subscriber::{Authentication, Method, Subscriber};

/// The state of a UDM.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Udm {
    subscribers: BTreeMap<Supi, Subscriber>,
    /// By identifier.
    home_network_keys: BTreeMap<NonZeroU8, HomeNetworkKey>,
    /// The latest authentication of each phone in each network.
    auth_events: BTreeMap<Supi, SmallMap<ServingNetworkName, AuthEvent>>,
    /// The AMF that serves each phone.
    serving_amfs: BTreeMap<Supi, Serving<Guami>>,
    /// The SMF that serves each data session of a phone. A phone that never had any has no
    /// entry.
    serving_smfs: BTreeMap<Supi, SmallMap<PduSessionId, Serving<ServingSmf>>>,
    /// What AMFs, AUSFs and SMFs told it, because a late copy would undo what came after it. A copy
    /// of a question does no harm: it changes nothing, or only skips a sequence number.
    answered: AnsweredRequests<Result<(), Error>>,
    /// When these AMFs and SMFs started.
    peers: Peers,
    /// What it tells others while it gets more messages than it can handle.
    overload: OwnOverload,
}

/// Who serves something of a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Serving<T> {
    /// `None` if nobody does any more. That has to be known too, because the request that said the
    /// opposite before can still arrive.
    by: Option<T>,
    /// Who said so, and with which request. An older one of the same function comes too late.
    said_by: (NodeId, RequestId),
}

impl<T> Serving<T> {
    /// This request says that nobody does.
    const fn nobody(said_by: (NodeId, RequestId)) -> Self {
        Self { by: None, said_by }
    }

    /// The numbers of different functions say nothing about their order.
    fn is_newer_than(&self, (sender, request): (NodeId, RequestId)) -> bool {
        self.said_by.0 == sender && self.said_by.1 > request
    }
}

/// An SMF that serves a data session, and what it said about that.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServingSmf {
    /// The SMF.
    pub smf: NodeId,
    /// The slice of the session.
    pub slice: Snssai,
    /// Its data network.
    pub dnn: Dnn,
    /// The network of the SMF.
    pub plmn: Plmn,
}

/// The UDM sets no timers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {}

/// What the UDM reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// It made a challenge for this phone.
    ChallengeMade(Supi),
    /// It goes on with the sequence number that this phone reported.
    Resynchronized(Supi),
    /// It recorded how an authentication ended.
    ResultRecorded(AuthEvent),
    /// This AMF now serves the phone.
    AmfRegistered {
        /// The phone.
        supi: Supi,
        /// The AMF.
        guami: Guami,
    },
    /// No AMF serves this phone any more.
    AmfDeregistered(Supi),
    /// This SMF now serves a data session.
    SmfRegistered {
        /// The phone.
        supi: Supi,
        /// The session.
        session: PduSessionId,
        /// The SMF.
        smf: NodeId,
    },
    /// No SMF serves this data session any more.
    SmfDeregistered {
        /// The phone.
        supi: Supi,
        /// The session.
        session: PduSessionId,
    },
    /// An AMF or an SMF restarted, and does not serve what it served before.
    PeerRestarted(NodeId),
    /// It refused a request.
    Refused(Error),
    /// It dropped a message that a UDM does not expect.
    Ignored,
}

impl Udm {
    /// Creates a UDM that serves these subscribers.
    ///
    /// The keys reveal concealed identities. Each has the identifier that phones send with
    /// an identity that they concealed for it.
    #[must_use]
    pub fn new(
        subscribers: BTreeMap<Supi, Subscriber>,
        home_network_keys: BTreeMap<NonZeroU8, HomeNetworkKey>,
    ) -> Self {
        Self {
            subscribers,
            home_network_keys,
            auth_events: BTreeMap::new(),
            serving_amfs: BTreeMap::new(),
            serving_smfs: BTreeMap::new(),
            answered: AnsweredRequests::default(),
            peers: Peers::default(),
            overload: OwnOverload::new(None),
        }
    }

    /// What it adds to its answers while it gets more messages than it can handle (TS 29.500 §6.4.3). Whoever runs it
    /// says whether it does, because it cannot know that by itself. Usually it says nothing.
    #[must_use]
    pub const fn overload(&mut self) -> &mut OwnOverload {
        &mut self.overload
    }

    /// Adds subscribers, or replaces what is stored about them.
    pub fn add_subscribers(&mut self, subscribers: BTreeMap<Supi, Subscriber>) {
        self.subscribers.extend(subscribers);
    }

    /// What is stored about a phone.
    #[must_use]
    pub fn subscriber(&self, supi: Supi) -> Option<&Subscriber> {
        self.subscribers.get(&supi)
    }

    /// How the latest authentication of a phone in a network ended.
    #[must_use]
    pub fn last_authentication(
        &self,
        supi: Supi,
        network: ServingNetworkName,
    ) -> Option<&AuthEvent> {
        self.auth_events.get(&supi)?.get(&network)
    }

    /// The AMF that serves a phone, if any does.
    #[must_use]
    pub fn serving_amf(&self, supi: Supi) -> Option<Guami> {
        self.serving_amfs.get(&supi)?.by
    }

    /// The SMF that serves a data session of a phone.
    #[must_use]
    pub fn serving_smf(&self, supi: Supi, session: PduSessionId) -> Option<&ServingSmf> {
        self.serving_smfs.get(&supi)?.get(&session)?.by.as_ref()
    }

    /// Does what a request says, unless it is a copy. Returns the result, also of the first one for
    /// a copy, and the error if there is a new one to report.
    fn once(
        &mut self,
        from: NodeId,
        id: RequestId,
        now: Time,
        carry_out: impl FnOnce(&mut Self) -> Result<(), Error>,
    ) -> (Result<(), Error>, Option<Error>) {
        if let Arrival::Answered(result) = self.answered.receive(from, id, now) {
            return (result, None);
        }
        let result = carry_out(self);
        self.answered.answer(from, id, result);
        (result, result.err())
    }

    /// Makes a challenge (TS 29.503 §5.4.2.2).
    fn generate_auth_data(
        &mut self,
        request: &GenerateAuthData,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<AuthData, Error> {
        let (supi, was_hidden) = match &request.identity {
            SupiOrSuci::Supi(supi) => (*supi, false),
            SupiOrSuci::Suci(suci) => (concealment::reveal(suci, &self.home_network_keys)?, true),
        };
        let subscriber = self.subscribers.get_mut(&supi);
        let authentication = &mut subscriber.ok_or(Error::UserNotFound)?.authentication;

        if let Some(request) = &request.resynchronization {
            let sqn = vector::resynchronize(authentication, request);
            if sqn != authentication.sqn {
                authentication.sqn = sqn;
                ctx.emit(|| Event::Resynchronized(supi));
            }
        }
        let sqn = authentication.sqn.next().ok_or(Error::SystemFailure)?;
        let mut rand = [0; 16];
        ctx.fill_random(&mut rand);
        let vector = vector::make(authentication, sqn, rand, request.serving_network)
            .map_err(|_| Error::SystemFailure)?;
        authentication.sqn = sqn;

        ctx.emit(|| Event::ChallengeMade(supi));
        Ok(AuthData {
            vector,
            supi: was_hidden.then_some(supi),
        })
    }

    /// Records a result in place of the last one (TS 29.503 §5.4.2.3).
    fn record(&mut self, event: &AuthEvent, ctx: &mut Ctx<'_, Self>) -> Result<(), Error> {
        if !self.subscribers.contains_key(&event.supi) {
            return Err(Error::UserNotFound);
        }
        let of_phone = self.auth_events.entry(event.supi).or_default();
        of_phone.insert(event.serving_network, event.clone());
        ctx.emit(|| Event::ResultRecorded(event.clone()));
        Ok(())
    }

    /// Records which AMF serves a phone (TS 29.503 §5.3.2.2.2). An AMF that served it
    /// before is not told, because there is only one so far.
    fn register_amf(
        &mut self,
        amf: NodeId,
        request: &Request<RegisterAmf>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), Error> {
        let RegisterAmf {
            supi,
            guami,
            recovery_time,
        } = request.operation;
        if !self.subscribers.contains_key(&supi) {
            return Err(Error::UserNotFound);
        }
        match self.peers.heard(amf, recovery_time) {
            Life::Current => {}
            Life::New => self.forget_former_amf(amf, guami, ctx),
            Life::Former => return Err(Error::SystemFailure),
        }
        let said_by = (amf, request.id);
        let known = self.serving_amfs.get(&supi);
        if known.is_some_and(|known| known.is_newer_than(said_by)) {
            // What it said later counts.
            return Ok(());
        }
        let by = Some(guami);
        self.serving_amfs.insert(supi, Serving { by, said_by });
        ctx.emit(|| Event::AmfRegistered { supi, guami });
        Ok(())
    }

    /// An AMF restarted, and does not know the phones of its former life any more (TS 23.527
    /// §6.4.2).
    fn forget_former_amf(&mut self, amf: NodeId, guami: Guami, ctx: &mut Ctx<'_, Self>) {
        ctx.emit(|| Event::PeerRestarted(amf));
        self.serving_amfs.retain(|supi, known| {
            let is_served = known.by != Some(guami);
            if !is_served {
                ctx.emit(|| Event::AmfDeregistered(*supi));
            }
            is_served
        });
    }

    /// The same for an SMF and its sessions.
    fn forget_former_smf(&mut self, smf: NodeId, ctx: &mut Ctx<'_, Self>) {
        ctx.emit(|| Event::PeerRestarted(smf));
        self.serving_smfs.retain(|&supi, of_phone| {
            of_phone.retain(|&session, known| {
                let is_served = known.said_by.0 != smf;
                if !is_served && known.by.is_some() {
                    ctx.emit(|| Event::SmfDeregistered { supi, session });
                }
                is_served
            });
            !of_phone.is_empty()
        });
    }

    /// Forgets which AMF serves a phone (TS 29.503 §5.3.2.4.2). Only that AMF can ask for
    /// this, so that a late request does not remove its successor. The pointer of an AMF
    /// does not count there (§6.2.6.2.7).
    fn deregister_amf(
        &mut self,
        amf: NodeId,
        request: &Request<DeregisterAmf>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), Error> {
        let DeregisterAmf {
            supi,
            guami,
            recovery_time,
        } = request.operation;
        if !self.subscribers.contains_key(&supi) {
            return Err(Error::UserNotFound);
        }
        match self.peers.heard(amf, recovery_time) {
            Life::Current => {}
            Life::New => self.forget_former_amf(amf, guami, ctx),
            // The one that serves the phone now may be the same AMF, after its restart.
            Life::Former => return Err(Error::ContextNotFound),
        }
        let said_by = (amf, request.id);
        let known = self.serving_amfs.entry(supi);
        let known = known.or_insert(Serving::nobody(said_by));
        let Some(by) = known.by else {
            // The registration can still be on its way.
            if !known.is_newer_than(said_by) {
                *known = Serving::nobody(said_by);
            }
            return Err(Error::ContextNotFound);
        };
        let set = |guami: Guami| (guami.plmn, guami.amf.region(), guami.amf.set());
        if set(by) != set(guami) {
            return Err(Error::InvalidGuami);
        }
        if known.is_newer_than(said_by) {
            // The phone has registered again since.
            return Err(Error::ContextNotFound);
        }
        *known = Serving::nobody(said_by);
        ctx.emit(|| Event::AmfDeregistered(supi));
        Ok(())
    }

    /// Records which SMF serves a data session (TS 29.503 §5.3.2.2.4).
    fn register_smf(
        &mut self,
        smf: NodeId,
        request: &Request<RegisterSmf>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), Error> {
        let RegisterSmf {
            supi,
            session,
            slice,
            ref dnn,
            plmn,
            recovery_time,
        } = request.operation;
        let subscriber = self.subscribers.get(&supi).ok_or(Error::UserNotFound)?;
        if subscriber.sessions(slice, dnn).is_none() {
            return Err(Error::DnnNotAllowed);
        }
        match self.peers.heard(smf, recovery_time) {
            Life::Current => {}
            Life::New => self.forget_former_smf(smf, ctx),
            Life::Former => return Err(Error::SystemFailure),
        }
        let serving = ServingSmf {
            smf,
            slice,
            dnn: dnn.clone(),
            plmn,
        };
        let said_by = (smf, request.id);
        let of_phone = self.serving_smfs.entry(supi).or_default();
        let known = of_phone.get(&session);
        if known.is_some_and(|known| known.is_newer_than(said_by)) {
            // What it said later counts.
            return Ok(());
        }
        let by = Some(serving);
        of_phone.insert(session, Serving { by, said_by });
        ctx.emit(|| Event::SmfRegistered { supi, session, smf });
        Ok(())
    }

    /// Forgets which SMF serves a data session (TS 29.503 §5.3.2.4.4). Only that SMF can
    /// ask for this, so that a late request does not remove its successor (§6.2.3.5.2.2).
    fn deregister_smf(
        &mut self,
        smf: NodeId,
        request: &Request<DeregisterSmf>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), Error> {
        let DeregisterSmf {
            supi,
            session,
            recovery_time,
        } = request.operation;
        if !self.subscribers.contains_key(&supi) {
            return Err(Error::UserNotFound);
        }
        match self.peers.heard(smf, recovery_time) {
            Life::Current => {}
            Life::New => self.forget_former_smf(smf, ctx),
            Life::Former => return Err(Error::ContextNotFound),
        }
        let said_by = (smf, request.id);
        let of_phone = self.serving_smfs.entry(supi).or_default();
        let is_served = match of_phone.get(&session) {
            Some(known) if known.is_newer_than(said_by) => return Err(Error::ContextNotFound),
            Some(Serving { by: Some(by), .. }) if by.smf != smf => {
                return Err(Error::ContextNotFound);
            }
            known => known.is_some_and(|known| known.by.is_some()),
        };
        // Also if there is nothing to end, because the registration can still be on its way.
        of_phone.insert(session, Serving::nobody(said_by));
        if !is_served {
            return Err(Error::ContextNotFound);
        }
        ctx.emit(|| Event::SmfDeregistered { supi, session });
        Ok(())
    }

    fn access_data(&self, request: &GetAccessData) -> Result<AccessData, Error> {
        let subscriber = self.subscribers.get(&request.supi);
        let subscriber = subscriber.ok_or(Error::UserNotFound)?;
        Ok(AccessData {
            slices: subscriber.slices.clone(),
            ue_ambr: subscriber.ue_ambr,
            slice_rates: subscriber.slice_rates.clone(),
        })
    }

    fn session_data(&self, request: &GetSessionData) -> Result<SessionData, Error> {
        let GetSessionData { supi, slice, dnn } = request;
        let subscriber = self.subscribers.get(supi).ok_or(Error::UserNotFound)?;
        let data = subscriber.sessions(*slice, dnn);
        data.cloned().ok_or(Error::DataNotFound)
    }
}

impl Udm {
    fn answer(&self, to: NodeId, answer: Message, ctx: &mut Ctx<'_, Self>) {
        let overload = self.overload.tell(ctx.now());
        ctx.send(to, answer.telling(overload));
    }
}

impl Node for Udm {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        let (from, message) = match input {
            Input::Start => return,
            Input::Message { from, message } => (from, message),
            Input::Timer(timer) => match timer {},
        };
        let refused = match message {
            Message::GenerateAuthData(request) => {
                let result = self.generate_auth_data(&request.operation, ctx);
                let refused = result.as_ref().err().copied();
                let response = request.respond(result);
                self.answer(from, Message::GenerateAuthDataResponse(response), ctx);
                refused
            }
            Message::ConfirmAuth(request) => {
                let (result, refused) = self.once(from, request.id, ctx.now(), |udm| {
                    udm.record(&request.operation, ctx)
                });
                let response = request.respond(result);
                self.answer(from, Message::ConfirmAuthResponse(response), ctx);
                refused
            }
            Message::RegisterAmf(request) => {
                let (result, refused) = self.once(from, request.id, ctx.now(), |udm| {
                    udm.register_amf(from, &request, ctx)
                });
                let response = request.respond(result);
                self.answer(from, Message::RegisterAmfResponse(response), ctx);
                refused
            }
            Message::DeregisterAmf(request) => {
                let (result, refused) = self.once(from, request.id, ctx.now(), |udm| {
                    udm.deregister_amf(from, &request, ctx)
                });
                let response = request.respond(result);
                self.answer(from, Message::DeregisterAmfResponse(response), ctx);
                refused
            }
            Message::RegisterSmf(request) => {
                let (result, refused) = self.once(from, request.id, ctx.now(), |udm| {
                    udm.register_smf(from, &request, ctx)
                });
                let response = request.respond(result);
                self.answer(from, Message::RegisterSmfResponse(response), ctx);
                refused
            }
            Message::DeregisterSmf(request) => {
                let (result, refused) = self.once(from, request.id, ctx.now(), |udm| {
                    udm.deregister_smf(from, &request, ctx)
                });
                let response = request.respond(result);
                self.answer(from, Message::DeregisterSmfResponse(response), ctx);
                refused
            }
            Message::GetAccessData(request) => {
                let result = self.access_data(&request.operation);
                let refused = result.as_ref().err().copied();
                let response = request.respond(result);
                self.answer(from, Message::GetAccessDataResponse(response), ctx);
                refused
            }
            Message::GetSessionData(request) => {
                let result = self.session_data(&request.operation);
                let refused = result.as_ref().err().copied();
                let response = request.respond(result);
                self.answer(from, Message::GetSessionDataResponse(response), ctx);
                refused
            }
            Message::GenerateAuthDataResponse(_)
            | Message::ConfirmAuthResponse(_)
            | Message::RegisterAmfResponse(_)
            | Message::DeregisterAmfResponse(_)
            | Message::RegisterSmfResponse(_)
            | Message::DeregisterSmfResponse(_)
            | Message::GetAccessDataResponse(_)
            | Message::GetSessionDataResponse(_) => {
                ctx.emit(|| Event::Ignored);
                None
            }
        };
        if let Some(error) = refused {
            ctx.emit(|| Event::Refused(error));
        }
    }
}
