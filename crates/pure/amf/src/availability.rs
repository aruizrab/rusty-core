//! What the AMF asks the NSSF and hears from it (TS 29.531), if there is one: which slices a
//! phone gets, and which there are in each tracking area at the moment.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};
use core::{cmp::Ordering, time::Duration};

use rusty_core_codec::{
    nas::{GmmCause, RefusedSlice, SliceRefusal},
    ngap::AmfUeNgapId,
    sbi::{
        self, RequestId, SubscribedSlices,
        nnssf::{
            self, AreaSlices, DeleteAvailability, Notify, SelectSlices, SelectedSlices, Subscribe,
            UpdateAvailability,
        },
    },
};
use rusty_core_crypto::key::KGnb;
use rusty_core_node::{Ctx, NodeId, Time, TimerId};
use rusty_core_types::{Gather as _, Snssai, Tac, Tai};
use serde::{Deserialize, Serialize};

use crate::{
    Amf, Event, Message, Timer,
    admission::Admission,
    phones::{Asked, Request, Step},
    slices,
    waiting::LAST_EXPIRY,
};

/// How long the NSSF may take to answer what the AMF says about all areas, before it is told again.
/// Our choice.
pub(crate) const REPORT_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the AMF then waits, once it has said it as often as it may (TS 29.500 §5.2.8), before
/// it says what is true by then. Our choice.
const REPORT_PAUSE: Duration = Duration::from_secs(30);

/// The slices that may be used at the moment, if an NSSF decides that.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Availability {
    /// What the NSSF said last. It does not name areas without slices.
    authorized: BTreeMap<Tac, BTreeSet<Snssai>>,
    /// Those of the areas that the AMF reported last of which the NSSF knows. It says nothing about
    /// others, if the report was lost for example, so all slices may be used there.
    known: BTreeSet<Tac>,
    /// The areas in the last report.
    reported: BTreeSet<Tac>,
    /// Whether the NSSF may have a report. Nobody knows it for certain until it answers.
    is_reported: bool,
    /// What the NSSF has not answered yet. An answer to anything earlier is out of date.
    open: Option<Open>,
    /// The number of the subscription to the areas of the last report, once the AMF asked for it.
    /// Notices that name another one leave out areas, or name some that are gone.
    subscription: Option<RequestId>,
    /// The newest notice of the NSSF that arrived.
    last_notice: Option<RequestId>,
}

/// A request to the NSSF about all areas.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Open {
    id: RequestId,
    /// The whole request, to repeat it.
    message: nnssf::Message,
    timer: TimerId,
    expiries: u8,
}

impl Availability {
    /// Whether the slice may be used in the area.
    pub(crate) fn allows(&self, slice: Snssai, area: Tac) -> bool {
        let there = self.authorized.get(&area);
        !self.is_known(area) || there.is_some_and(|there| there.contains(&slice))
    }

    /// Whether the NSSF said which slices may be used in the area.
    pub(crate) fn is_known(&self, area: Tac) -> bool {
        self.known.contains(&area)
    }

    fn report(&mut self, areas: BTreeSet<Tac>) {
        self.known.retain(|area| areas.contains(area));
        self.reported = areas;
        self.subscription = None;
    }

    /// Takes over what the NSSF says about all areas of the last report. Returns whether that is new.
    fn take(&mut self, authorized: &[AreaSlices]) -> bool {
        let areas = authorized.iter();
        let areas = areas.map(|area| (area.area.tac, area.slices.iter().copied().gather()));
        let authorized: BTreeMap<_, _> = areas.gather();
        let is_new = (&self.authorized, &self.known) != (&authorized, &self.reported);
        self.authorized = authorized;
        self.known.clone_from(&self.reported);
        is_new
    }
}

impl Amf {
    /// Tells the NSSF which slices this AMF and its gNBs support in each area (TS 29.531
    /// §5.3.2.2), or has it forget that if there are none any more (§5.3.2.6).
    pub(crate) fn report_slices(&mut self, ctx: &mut Ctx<'_, Self>) {
        if self.config.nssf.is_none() {
            return;
        }
        let mut supported = BTreeMap::<Tac, BTreeSet<Snssai>>::new();
        for (area, slices) in self.gnbs.values().flat_map(|gnb| &gnb.tracking_areas) {
            let slices = slices.iter().copied();
            let slices = slices.filter(|slice| self.config.slices.contains(slice));
            supported.entry(*area).or_default().extend(slices);
        }
        supported.retain(|_, slices| !slices.is_empty());
        self.availability.report(supported.keys().copied().gather());
        let originated = ctx.now().since(Time::ZERO);
        if supported.is_empty() {
            // A report cannot be empty (TS 29.531 §6.2.6.2.2).
            if self.availability.is_reported {
                let operation = DeleteAvailability { originated };
                let delete =
                    |id| nnssf::Message::DeleteAvailability(sbi::Request { id, operation });
                self.tell_nssf(delete, ctx);
            }
            return;
        }
        let plmn = self.config.guami.plmn;
        let supported = supported.into_iter().map(|(tac, slices)| AreaSlices {
            area: Tai { plmn, tac },
            slices: slices.into_iter().collect(),
        });
        let operation = UpdateAvailability {
            amf_set: self.config.guami.into(),
            supported: supported.collect(),
            originated,
        };
        self.availability.is_reported = true;
        let update = |id| nnssf::Message::UpdateAvailability(sbi::Request { id, operation });
        self.tell_nssf(update, ctx);
    }

    /// Asks to hear when the NSSF takes a slice away in the areas that it was told of (§5.3.2.3).
    /// That happens after its answer about them. Otherwise the answer to this could say that there
    /// are no slices, because the NSSF has not heard of any yet.
    fn subscribe_to_slices(&mut self, ctx: &mut Ctx<'_, Self>) {
        let plmn = self.config.guami.plmn;
        let areas = self.availability.reported.iter();
        let operation = Subscribe {
            areas: areas.map(|tac| Tai { plmn, tac: *tac }).collect(),
            originated: ctx.now().since(Time::ZERO),
        };
        let subscribe = |id| nnssf::Message::Subscribe(sbi::Request { id, operation });
        self.availability.subscription = self.tell_nssf(subscribe, ctx);
    }

    /// Sends a request about all areas, instead of the one that has no answer yet. Returns its number.
    fn tell_nssf(
        &mut self,
        message: impl FnOnce(RequestId) -> nnssf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) -> Option<RequestId> {
        let nssf = self.config.nssf?;
        let id = self.phones.new_question();
        let message = message(id);
        ctx.send(nssf, Message::Nnssf(message.clone()));
        let open = Open {
            id,
            message,
            timer: ctx.set_timer(REPORT_TIMEOUT, Timer::Report),
            expiries: 0,
        };
        if let Some(old) = self.availability.open.replace(open) {
            ctx.cancel_timer(old.timer);
        }
        Some(id)
    }

    /// The NSSF did not answer, so the request or the answer may be lost.
    pub(crate) fn report_expired(&mut self, ctx: &mut Ctx<'_, Self>) {
        let (Some(nssf), Some(open)) = (self.config.nssf, &mut self.availability.open) else {
            return;
        };
        open.expiries += 1;
        match open.expiries.cmp(&LAST_EXPIRY) {
            Ordering::Less => {
                ctx.send(nssf, Message::Nnssf(open.message.clone()));
                open.timer = ctx.set_timer(REPORT_TIMEOUT, Timer::Report);
            }
            Ordering::Equal => {
                open.timer = ctx.set_timer(REPORT_PAUSE, Timer::Report);
                ctx.emit(|| Event::NssfSilent);
            }
            Ordering::Greater => self.report_slices(ctx),
        }
    }

    /// Whether the AMF still waited for an answer to this request. Now it does not any more.
    fn answered_by_nssf(&mut self, id: RequestId, ctx: &mut Ctx<'_, Self>) -> bool {
        let open = self.availability.open.take_if(|open| open.id == id);
        open.map(|open| ctx.cancel_timer(open.timer)).is_some()
    }

    pub(crate) fn receive_nnssf(
        &mut self,
        nssf: NodeId,
        message: nnssf::Message,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match message {
            nnssf::Message::SelectSlicesResponse(response) => {
                let Some((id, step)) = self.answered(response.id, ctx) else {
                    return;
                };
                let Step::SliceSelection {
                    request,
                    k_gnb,
                    subscribed,
                    is_known,
                } = step
                else {
                    return self.wrong_answer(id, step, ctx);
                };
                match response.result {
                    Ok(selected) => {
                        self.accept_selected(id, request, &k_gnb, &subscribed, selected, ctx);
                    }
                    // The answer does not say why. The AMF knows it, because it hears of each change.
                    Err(nnssf::Error::SnssaiNotSupported) => {
                        let available = if is_known {
                            BTreeSet::new()
                        } else {
                            // The report about the area was late, so the NSSF could not say.
                            self.slices_at(id)
                        };
                        self.accept_with(id, request, &k_gnb, &subscribed, &available, ctx);
                    }
                    Err(
                        nnssf::Error::MandatoryIeIncorrect
                        | nnssf::Error::ResourceNotFound
                        | nnssf::Error::LateOverlappingRequest,
                    ) => self.reject(id, GmmCause::ProtocolErrorUnspecified, ctx),
                }
            }
            nnssf::Message::UpdateAvailabilityResponse(response) => {
                if self.answered_by_nssf(response.id, ctx) {
                    match response.result {
                        Ok(authorized) => {
                            self.take_availability(authorized, ctx);
                            self.subscribe_to_slices(ctx);
                        }
                        Err(_) => ctx.emit(|| Event::Ignored),
                    }
                }
            }
            nnssf::Message::SubscribeResponse(response) => {
                if self.answered_by_nssf(response.id, ctx) {
                    match response.result {
                        Ok(authorized) => self.take_availability(authorized, ctx),
                        Err(_) => ctx.emit(|| Event::Ignored),
                    }
                }
            }
            // Also if the NSSF has nothing to delete, for example because it answers a copy.
            nnssf::Message::DeleteAvailabilityResponse(response) => {
                if self.answered_by_nssf(response.id, ctx) {
                    self.availability.is_reported = false;
                }
            }
            nnssf::Message::Notify(request) => {
                let answer = nnssf::Message::NotifyResponse(request.respond(Ok(())));
                ctx.send(nssf, Message::Nnssf(answer));
                self.receive_notice(request, ctx);
            }
            nnssf::Message::SelectSlices(_)
            | nnssf::Message::UpdateAvailability(_)
            | nnssf::Message::DeleteAvailability(_)
            | nnssf::Message::Subscribe(_)
            | nnssf::Message::NotifyResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    /// The NSSF took slices away or brought them back (§5.3.2.5).
    ///
    /// A notice of an earlier subscription says nothing about new areas. The AMF does not need it:
    /// the NSSF sent it before it had the current subscription, so the answer to that is newer.
    fn receive_notice(&mut self, notice: sbi::Request<Notify>, ctx: &mut Ctx<'_, Self>) {
        let availability = &mut self.availability;
        let Notify {
            subscription,
            authorized,
        } = notice.operation;
        if availability.last_notice > Some(notice.id)
            || availability.subscription != Some(subscription)
        {
            return;
        }
        availability.last_notice = Some(notice.id);
        // The NSSF has the subscription, and its answer is older than this.
        self.answered_by_nssf(subscription, ctx);
        self.take_availability(authorized, ctx);
    }

    /// Goes on with what the NSSF says about all areas.
    fn take_availability(&mut self, authorized: Vec<AreaSlices>, ctx: &mut Ctx<'_, Self>) {
        if self.availability.take(&authorized) {
            ctx.emit(|| Event::SlicesAvailable(authorized));
            self.update_slices_of_all(ctx);
        }
    }

    /// Asks which slices a phone gets (TS 23.501 §5.15.5.2.1 B).
    pub(crate) fn ask_slices(
        &mut self,
        nssf: NodeId,
        id: AmfUeNgapId,
        (request, subscribed): (Request, SubscribedSlices),
        k_gnb: KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(connection) = self.phones.connection(id) else {
            return;
        };
        let operation = SelectSlices {
            requested: request.slices.clone(),
            subscribed: subscribed.clone(),
            area: connection.tracking_area,
        };
        let step = Step::SliceSelection {
            request,
            k_gnb,
            subscribed,
            is_known: self.availability.is_known(connection.tracking_area.tac),
        };
        self.enter(id, step, ctx);
        let question =
            |id| Asked::Nnssf(nnssf::Message::SelectSlices(sbi::Request { id, operation }));
        self.ask(id, nssf, question, ctx);
    }

    /// Accepts the phone with the slices that the NSSF chose for it.
    fn accept_selected(
        &mut self,
        id: AmfUeNgapId,
        mut request: Request,
        k_gnb: &KGnb,
        subscribed: &SubscribedSlices,
        selected: SelectedSlices,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(set) = selected.amf_set
            && set != self.config.guami.into()
        {
            ctx.emit(|| Event::BetterServedBy { phone: id, set });
        }
        // Without another AMF, the phone gets what this one and the gNB have.
        let supported = self.supported_at(id);
        let (mut allowed, missing): (Vec<_>, Vec<_>) =
            (selected.allowed.into_iter()).partition(|slice| supported.contains(slice));
        let counted = self.config.nsacf.as_ref();
        allowed = slices::without_counted(allowed, &request.slices, counted);
        if allowed.is_empty() {
            // The NSSF did not know that this gNB has none of them.
            allowed = slices::choose(subscribed, &[], &self.slices_at(id), counted);
        }
        let missing = missing.into_iter().filter(|it| request.slices.contains(it));
        let not_in_area = selected.not_in_area.into_iter().chain(missing);
        let refused = |reason| move |slice| RefusedSlice { slice, reason };
        let not_in_network = selected.not_in_network.into_iter();
        let mut refused_slices: Vec<_> = not_in_network
            .map(refused(SliceRefusal::NotInNetwork))
            .chain(not_in_area.map(refused(SliceRefusal::NotInArea)))
            .collect();
        refused_slices.sort_by_key(|refused| refused.slice);
        request.refused_slices = refused_slices;
        let admission = Admission::new(request, allowed, subscribed.clone());
        self.admit(id, admission, k_gnb, ctx);
    }
}
