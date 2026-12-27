//! What the AMF asks the NSSF and hears from it (TS 29.531), if there is one: which slices a
//! phone gets, and which there are in each tracking area at the moment.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};

use rusty_core_codec::{
    nas::{GmmCause, RefusedSlice, SliceRefusal},
    ngap::AmfUeNgapId,
    sbi::{
        self, RequestId, SubscribedSlices,
        nnssf::{self, AreaSlices, SelectSlices, SelectedSlices, Subscribe, UpdateAvailability},
    },
};
use rusty_core_crypto::key::KGnb;
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{Snssai, Tac, Tai};
use serde::{Deserialize, Serialize};

use crate::{
    Amf, Event, Message,
    phones::{Request, Step},
};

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
    /// The last questions about that. An answer to an earlier one is out of date.
    update: Option<RequestId>,
    subscription: Option<RequestId>,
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
    }

    /// Takes over what the NSSF says about all areas that it knows. Returns whether that is new.
    fn take(&mut self, authorized: &[AreaSlices], answers_report: bool) -> bool {
        let areas = authorized.iter();
        let areas = areas.map(|area| (area.area.tac, area.slices.iter().copied().collect()));
        let authorized: BTreeMap<_, _> = areas.collect();
        let mut known = self.known.clone();
        if answers_report {
            known.clone_from(&self.reported);
        }
        known.extend(authorized.keys());
        let is_new = (&self.authorized, &self.known) != (&authorized, &known);
        (self.authorized, self.known) = (authorized, known);
        is_new
    }
}

impl Amf {
    /// Tells the NSSF which slices this AMF and its gNBs support in each area, and asks to hear
    /// when it takes one away (TS 29.531 §5.3.2.2 and §5.3.2.3).
    pub(crate) fn report_slices(&mut self, ctx: &mut Ctx<'_, Self>) {
        let Some(nssf) = self.config.nssf else {
            return;
        };
        let plmn = self.config.guami.plmn;
        let mut supported = BTreeMap::<Tac, BTreeSet<Snssai>>::new();
        for (area, slices) in self.gnbs.values().flat_map(|gnb| &gnb.tracking_areas) {
            let slices = slices.iter().copied();
            let slices = slices.filter(|slice| self.config.slices.contains(slice));
            supported.entry(*area).or_default().extend(slices);
        }
        supported.retain(|_, slices| !slices.is_empty());
        self.availability
            .report(supported.keys().copied().collect());
        if supported.is_empty() {
            // The list cannot be empty (TS 29.531 §6.2.6.2.2), and there is no phone that it would matter to.
            return;
        }
        let tai = |tac| Tai { plmn, tac };
        let areas = supported.keys().map(|tac| tai(*tac)).collect();
        let supported = supported.into_iter().map(|(tac, slices)| AreaSlices {
            area: tai(tac),
            slices: slices.into_iter().collect(),
        });
        let operation = UpdateAvailability {
            amf_set: self.config.guami.into(),
            supported: supported.collect(),
        };
        let id = self.phones.new_question();
        self.availability.update = Some(id);
        let update = nnssf::Message::UpdateAvailability(sbi::Request { id, operation });
        ctx.send(nssf, Message::Nnssf(update));

        let id = self.phones.new_question();
        self.availability.subscription = Some(id);
        let operation = Subscribe { areas };
        let subscribe = nnssf::Message::Subscribe(sbi::Request { id, operation });
        ctx.send(nssf, Message::Nnssf(subscribe));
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
                } = step
                else {
                    return self.wrong_answer(id, step, ctx);
                };
                self.accept_selected(id, request, &k_gnb, &subscribed, response.result, ctx);
            }
            nnssf::Message::UpdateAvailabilityResponse(response) => {
                let is_latest = self.availability.update == Some(response.id);
                self.take_availability((is_latest, true), response.result, ctx);
            }
            nnssf::Message::SubscribeResponse(response) => {
                let is_latest = self.availability.subscription == Some(response.id);
                self.take_availability((is_latest, false), response.result, ctx);
            }
            nnssf::Message::Notify(request) => {
                let answer = nnssf::Message::NotifyResponse(request.respond(Ok(())));
                ctx.send(nssf, Message::Nnssf(answer));
                self.take_availability((true, false), Ok(request.operation.authorized), ctx);
            }
            nnssf::Message::SelectSlices(_)
            | nnssf::Message::UpdateAvailability(_)
            | nnssf::Message::Subscribe(_)
            | nnssf::Message::NotifyResponse(_) => ctx.emit(|| Event::Ignored),
        }
    }

    /// Goes on with what the NSSF says about all areas. When gNBs connect one after the other,
    /// some answers are out of date when they arrive, and the last one follows.
    fn take_availability(
        &mut self,
        (is_latest, answers_report): (bool, bool),
        authorized: Result<Vec<AreaSlices>, nnssf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if !is_latest {
            return;
        }
        let Ok(authorized) = authorized else {
            ctx.emit(|| Event::Ignored);
            return;
        };
        if self.availability.take(&authorized, answers_report) {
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
        };
        self.enter(id, step, ctx);
        let question = sbi::Request {
            id: self.phones.ask(id),
            operation,
        };
        let question = nnssf::Message::SelectSlices(question);
        ctx.send(nssf, Message::Nnssf(question));
    }

    /// Accepts the phone with the slices that the NSSF chose for it.
    fn accept_selected(
        &mut self,
        id: AmfUeNgapId,
        mut request: Request,
        k_gnb: &KGnb,
        subscribed: &SubscribedSlices,
        result: Result<SelectedSlices, nnssf::Error>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let selected = match result {
            Ok(selected) => selected,
            // The answer does not say why. The AMF knows it, because it hears of each change.
            Err(nnssf::Error::SnssaiNotSupported) => {
                return self.accept_with(id, request, k_gnb, subscribed, &BTreeSet::new(), ctx);
            }
            Err(nnssf::Error::MandatoryIeIncorrect) => {
                return self.reject(id, GmmCause::ProtocolErrorUnspecified, ctx);
            }
        };
        if let Some(set) = selected.amf_set
            && set != self.config.guami.into()
        {
            ctx.emit(|| Event::BetterServedBy { phone: id, set });
        }
        // Without another AMF, the phone gets what this one and the gNB have.
        let supported = self.supported_at(id);
        let (mut allowed, missing): (Vec<_>, Vec<_>) =
            (selected.allowed.into_iter()).partition(|slice| supported.contains(slice));
        if allowed.is_empty() {
            // The NSSF did not know that this gNB has none of them.
            allowed = subscribed.select(&[], &self.slices_at(id));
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
        self.accept_allowed(id, request, allowed, subscribed, k_gnb, ctx);
    }
}
