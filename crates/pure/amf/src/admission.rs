//! Asks the NSACF whether slices have room for a phone (TS 23.501 §5.15.11.1, TS 23.502
//! §4.2.11.2).

use alloc::vec::Vec;

use rusty_core_codec::{
    nas::{RefusedSlice, SliceRefusal, Timer as BackOff},
    ngap::AmfUeNgapId,
    sbi::{
        self, RequestId,
        nnsacf::{self, Change, Refusal, UpdatePhones},
        nudm::SubscribedSlices,
    },
};
use rusty_core_crypto::key::KGnb;
use rusty_core_node::{Ctx, NodeId, TimerId};
use rusty_core_types::{
    Snssai, Supi,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use crate::{
    Amf, Event, Message, Timer,
    phones::{Asked, Request, Step},
    sessions::repeating::{FIRST_PAUSE, LAST_EXPIRY_OF_RELEASE},
    slices,
    waiting::{FUNCTION_TIMEOUT, LAST_EXPIRY},
};

/// A registration, or an update of it, while the slices of the phone are decided.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Admission {
    pub request: Request,
    /// The slices that the phone gets if they have room.
    pub allowed: Vec<Snssai>,
    /// Those that it may use at all.
    pub subscribed: SubscribedSlices,
    /// Whether the phone names the slices itself. In a periodic update it does not (TS 24.501 §8.2.6.5), so that
    /// does not end its time to wait for a full one.
    pub names_slices: bool,
}

impl Admission {
    pub(crate) const fn new(
        request: Request,
        allowed: Vec<Snssai>,
        subscribed: SubscribedSlices,
    ) -> Self {
        Self {
            request,
            allowed,
            subscribed,
            names_slices: true,
        }
    }

    fn asks_for(&self, slice: Snssai) -> bool {
        self.names_slices && self.request.slices.contains(&slice)
    }
}

/// What the NSACF knows of the phones here. Those without a slice that can be full are absent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Seats {
    of_phones: BTreeMap<Supi, Vec<(Snssai, Seat)>>,
    /// The questions for room without a registration that goes on, one for each phone at most.
    entering: BTreeMap<Supi, (RequestId, Question)>,
    /// Whom these are about.
    asked: BTreeMap<RequestId, Supi>,
    /// What the NSACF did not confirm yet. If it never heard of it, the places would stay taken.
    left: BTreeMap<RequestId, Question>,
}

/// What the NSACF hears again until it answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Question {
    operation: UpdatePhones,
    timer: TimerId,
    expiries: u8,
}

/// Whether a phone counts in a slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Seat {
    /// The NSACF was asked, so it may count the phone.
    Asked,
    /// It does.
    Taken,
    /// There was no room, and the phone does not know that yet: it did not ask for the slice.
    Untold,
    /// There was no room.
    None,
}

impl Seat {
    const fn is_full(self) -> bool {
        matches!(self, Self::None | Self::Untold)
    }
}

impl Seats {
    fn set(&mut self, supi: Supi, slices: &[Snssai], seat: Seat) {
        let seats = self.of_phones.entry(supi).or_default();
        seats.retain(|(slice, _)| !slices.contains(slice));
        seats.extend(slices.iter().map(|slice| (*slice, seat)));
        seats.shrink_to_fit();
    }

    /// Takes no place for certain any more.
    fn ask_again(&mut self, supi: Supi) {
        for (_, seat) in self.of_phones.get_mut(&supi).into_iter().flatten() {
            if *seat == Seat::Taken {
                *seat = Seat::Asked;
            }
        }
    }

    /// Goes by an answer about all slices for which it was asked. Nobody has told the phone yet which are full.
    fn answered(&mut self, supi: Supi, full: &[Snssai]) {
        for (slice, seat) in self.of_phones.entry(supi).or_default() {
            if *seat == Seat::Asked {
                *seat = if full.contains(slice) {
                    Seat::Untold
                } else {
                    Seat::Taken
                };
            }
        }
    }

    /// Waits for no answer about a registered phone any more.
    fn stop_asking(&mut self, supi: Supi, ctx: &mut Ctx<'_, Amf>) {
        if let Some((id, question)) = self.entering.remove(&supi) {
            self.asked.remove(&id);
            ctx.cancel_timer(question.timer);
        }
    }

    /// The phone hears that these slices are full, or may not have heard it after all.
    fn tell(&mut self, supi: Supi, full: &[Snssai], is_told: bool) {
        let seats = self.of_phones.get_mut(&supi).into_iter().flatten();
        for (_, seat) in seats.filter(|(slice, seat)| seat.is_full() && full.contains(slice)) {
            *seat = if is_told { Seat::None } else { Seat::Untold };
        }
    }
}

impl Request {
    /// Whether the phone reads in an extended list why it does not get some slices (TS 24.501
    /// §5.5.1.2.4).
    pub(crate) const fn is_refused_at_length(&self) -> bool {
        self.reads_extended_refusals && !self.refused_slices.is_empty()
    }
}

impl Amf {
    /// Goes on with a registration or an update once the slices of the phone have room for it.
    ///
    /// The AMF always asks before it accepts the phone, as if early admission control was active in
    /// all slices (TS 24.501 §4.6.2.5).
    pub(crate) fn admit(
        &mut self,
        id: AmfUeNgapId,
        admission: Admission,
        k_gnb: &KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(supi) = self.phones.supi(id) else {
            return;
        };
        // It may try again. What it does not ask for, for example because it is in another area before its time
        // to wait is over, it still does not get.
        if let Some(seats) = self.seats.of_phones.get_mut(&supi) {
            seats.retain(|(slice, seat)| !seat.is_full() || !admission.asks_for(*slice));
        }
        // The NSACF can have forgotten it meanwhile. To ask once more changes nothing otherwise (TS 23.502
        // §4.2.11.2).
        if admission.request.registered.is_none() {
            self.seats.ask_again(supi);
        }
        let full = self.full_for(id);
        if admission.allowed.iter().any(|slice| full.contains(slice)) {
            let full: Vec<_> = full.into_iter().collect();
            return self.admit_without(id, supi, admission, &full, k_gnb, ctx);
        }
        self.admit_to(id, supi, admission, k_gnb, ctx);
    }

    fn admit_to(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        admission: Admission,
        k_gnb: &KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let missing = self.missing_seats(supi, &admission.allowed);
        let registers = admission.request.registered.is_none();
        if registers && !missing.is_empty() && self.turns_away_from_slices(id, ctx) {
            return;
        }
        let Some((nsacf, operation)) = self.request_seats(supi, &missing) else {
            return self.accept_admitted(id, admission, k_gnb, ctx);
        };
        self.seats.stop_asking(supi, ctx);
        let k_gnb = k_gnb.clone();
        self.enter(id, Step::Admission { admission, k_gnb }, ctx);
        let question = |id| {
            Asked::Nnsacf(nnsacf::Message::UpdatePhones(sbi::Request {
                id,
                operation,
            }))
        };
        self.ask(id, nsacf, question, ctx);
    }

    /// Those of these slices that can be full, and in which the phone does not count for certain.
    fn missing_seats(&self, supi: Supi, slices: &[Snssai]) -> Vec<Snssai> {
        let Some(choice) = &self.config.nsacf else {
            return Vec::new();
        };
        let seats = self.seats.of_phones.get(&supi);
        let has = |slice| seats.is_some_and(|seats| seats.contains(&(slice, Seat::Taken)));
        let slices = slices.iter().copied();
        slices
            .filter(|slice| choice.slices.contains(slice) && !has(*slice))
            .collect()
    }

    /// What to ask for seats in these slices, and whom. `None` if there are none.
    fn request_seats(&mut self, supi: Supi, slices: &[Snssai]) -> Option<(NodeId, UpdatePhones)> {
        let nsacf = self.config.nsacf.as_ref()?.nsacf;
        if slices.is_empty() {
            return None;
        }
        self.seats.set(supi, slices, Seat::Asked);
        let slices = slices.iter().map(|slice| (*slice, Change::Enter));
        let operation = UpdatePhones {
            supi,
            slices: slices.collect(),
            recovery_time: self.recovery_time,
        };
        Some((nsacf, operation))
    }

    pub(crate) fn receive_nnsacf(&mut self, message: nnsacf::Message, ctx: &mut Ctx<'_, Self>) {
        let nnsacf::Message::UpdatePhonesResponse(response) = message else {
            return ctx.emit(|| Event::Ignored);
        };
        // An NSACF that knows this AMF only from a later life has no use for the answer either.
        let refused = response.result.unwrap_or_default();
        // A slice that the NSACF does not know has no limit there.
        let full = refused.into_iter().filter_map(|(slice, why)| match why {
            Refusal::TooManyPhones => Some(slice),
            Refusal::UnknownSlice | Refusal::TooManySessions => None,
        });
        let full: Vec<_> = full.collect();
        if let Some(supi) = self.seats.asked.get(&response.id).copied() {
            self.seats.stop_asking(supi, ctx);
            // If the phone has no connection any more, this is asked again when it is back.
            if let Some(id) = self.phones.id_of(supi) {
                self.seats.answered(supi, &full);
                report_full(id, full, ctx);
                self.update_slices(id, ctx);
            }
            return;
        }
        if let Some(question) = self.seats.left.remove(&response.id) {
            return ctx.cancel_timer(question.timer);
        }
        // Nobody waits for the answer about a phone that is gone.
        let Some(id) = self.phones.answered(response.id) else {
            return;
        };
        let (Some(step), Some(supi)) = (self.phones.take_step(id), self.phones.supi(id)) else {
            return;
        };
        let Step::Admission { admission, k_gnb } = step else {
            return self.wrong_answer(id, step, ctx);
        };
        self.seats.answered(supi, &full);
        report_full(id, full.clone(), ctx);
        self.admit_without(id, supi, admission, &full, &k_gnb, ctx);
    }

    /// Goes on without the slices that are full.
    fn admit_without(
        &mut self,
        id: AmfUeNgapId,
        supi: Supi,
        mut admission: Admission,
        full: &[Snssai],
        k_gnb: &KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        // It is only refused what it asked for (TS 24.501 §4.6.2.2).
        let asked_for = full.iter().copied();
        let asked_for: Vec<_> = asked_for.filter(|it| admission.asks_for(*it)).collect();
        let Admission {
            request,
            allowed,
            subscribed,
            ..
        } = &mut admission;
        allowed.retain(|slice| !full.contains(slice));
        if !asked_for.is_empty() {
            self.seats.tell(supi, &asked_for, true);
            let reason = if request.reads_extended_refusals {
                let back_off = Some(back_off(ctx));
                SliceRefusal::TooManyPhones { back_off }
            } else {
                // What TS 24.501 §5.5.1.2.4 proposes for a phone that does not know the other one.
                SliceRefusal::NotInArea
            };
            let refused = asked_for
                .into_iter()
                .map(|slice| RefusedSlice { slice, reason });
            request.refused_slices.extend(refused);
            request.refused_slices.sort_by_key(|refused| refused.slice);
        }
        if allowed.is_empty() {
            // The default slices, if they are never full (TS 24.501 §4.6.2.5 b).
            let available = self.slices_at(id);
            *allowed = slices::choose(subscribed, &[], &available, self.config.nsacf.as_ref());
        }
        self.admit_to(id, supi, admission, k_gnb, ctx);
    }

    /// Goes on without an answer of the NSACF, as if there was room. This is our choice: a function
    /// that fails should not keep everyone out.
    pub(crate) fn skip_admission(
        &mut self,
        id: AmfUeNgapId,
        admission: Admission,
        k_gnb: &KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        ctx.emit(|| Event::SlicesNotCounted(id));
        if let Some(supi) = self.phones.supi(id) {
            // It may count the phone all the same.
            self.seats.answered(supi, &[]);
        }
        self.accept_admitted(id, admission, k_gnb, ctx);
    }

    fn accept_admitted(
        &mut self,
        id: AmfUeNgapId,
        admission: Admission,
        k_gnb: &KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if admission.request.registered.is_some() {
            return self.accept_update(id, admission, k_gnb, ctx);
        }
        let Admission {
            request,
            allowed,
            subscribed,
            ..
        } = admission;
        self.accept_allowed(id, request, allowed, &subscribed, k_gnb, ctx);
    }

    /// The slices that had no room for a phone when it was last asked.
    pub(crate) fn full_for(&self, id: AmfUeNgapId) -> BTreeSet<Snssai> {
        let full = self.seats_of(id).filter(|(_, seat)| seat.is_full());
        full.map(|(slice, _)| *slice).collect()
    }

    /// Those of them of which the phone does not know it.
    pub(crate) fn full_without_notice(&self, id: AmfUeNgapId) -> BTreeSet<Snssai> {
        let full = self.seats_of(id).filter(|(_, seat)| *seat == Seat::Untold);
        full.map(|(slice, _)| *slice).collect()
    }

    fn seats_of(&self, id: AmfUeNgapId) -> impl Iterator<Item = &(Snssai, Seat)> {
        let seats = self.phones.supi(id);
        let seats = seats.and_then(|supi| self.seats.of_phones.get(&supi));
        seats.into_iter().flatten()
    }

    /// The phone hears now that these slices are full, or did not confirm that it did.
    pub(crate) fn tell_of_full(&mut self, id: AmfUeNgapId, full: &[Snssai], is_told: bool) {
        if let Some(supi) = self.phones.supi(id) {
            self.seats.tell(supi, full, is_told);
        }
    }

    /// Asks for room in slices that a registered phone gets back. Returns whether it has to wait for the answer.
    pub(crate) fn ask_for_seats(
        &mut self,
        id: AmfUeNgapId,
        slices: &[Snssai],
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let Some(supi) = self.phones.supi(id) else {
            return false;
        };
        let missing = self.missing_seats(supi, slices);
        if let Some((_, question)) = self.seats.entering.get(&supi) {
            let asked = question.operation.slices.iter().map(|(slice, _)| slice);
            if asked.eq(&missing) {
                return true;
            }
        }
        self.seats.stop_asking(supi, ctx);
        let Some((nsacf, operation)) = self.request_seats(supi, &missing) else {
            return false;
        };
        let id = self.phones.new_question();
        let question = Question {
            operation: operation.clone(),
            timer: ctx.set_timer(FUNCTION_TIMEOUT, Timer::Seats(id)),
            expiries: 0,
        };
        self.seats.entering.insert(supi, (id, question));
        self.seats.asked.insert(id, supi);
        ask(nsacf, id, operation, ctx);
        true
    }

    /// The phone has these slices now. It counts in no others any more.
    pub(crate) fn leave_other_slices(
        &mut self,
        id: AmfUeNgapId,
        allowed: &[Snssai],
        ctx: &mut Ctx<'_, Self>,
    ) {
        if let Some(supi) = self.phones.supi(id) {
            self.leave_slices(supi, allowed, ctx);
        }
    }

    /// Tells the NSACF that a phone does not have other slices than these any more. It hears
    /// that again until it answers, but nothing waits for it.
    pub(crate) fn leave_slices(&mut self, supi: Supi, allowed: &[Snssai], ctx: &mut Ctx<'_, Self>) {
        let (Some(choice), Some(seats)) = (&self.config.nsacf, self.seats.of_phones.get_mut(&supi))
        else {
            return;
        };
        let mut left = Vec::new();
        seats.retain(|(slice, seat)| {
            let stays = allowed.contains(slice);
            if !stays && !seat.is_full() {
                left.push((*slice, Change::Leave));
            }
            // What was full stays known until the phone tries again or is gone.
            stays || (seat.is_full() && !allowed.is_empty())
        });
        if seats.is_empty() {
            self.seats.of_phones.remove(&supi);
        }
        if left.is_empty() {
            return;
        }
        let nsacf = choice.nsacf;
        self.seats.stop_asking(supi, ctx);
        let id = self.phones.new_question();
        let operation = UpdatePhones {
            supi,
            slices: left,
            recovery_time: self.recovery_time,
        };
        let question = Question {
            operation: operation.clone(),
            timer: ctx.set_timer(FIRST_PAUSE, Timer::Seats(id)),
            expiries: 0,
        };
        self.seats.left.insert(id, question);
        ask(nsacf, id, operation, ctx);
    }

    /// The NSACF did not answer about a phone that does not register. The question or the answer may be lost.
    pub(crate) fn nsacf_is_silent(&mut self, id: RequestId, ctx: &mut Ctx<'_, Self>) {
        let Some(nsacf) = self.config.nsacf.as_ref().map(|choice| choice.nsacf) else {
            return;
        };
        if let Some(supi) = self.seats.asked.get(&id).copied() {
            return self.has_no_answer(supi, nsacf, ctx);
        }
        // After about four minutes, the AMF gives up, as for the end of a session. If the phone is back
        // meanwhile, that was a later request, which counts.
        let Some(question) = self.seats.left.get_mut(&id) else {
            return;
        };
        question.expiries += 1;
        if question.expiries == LAST_EXPIRY_OF_RELEASE {
            self.seats.left.remove(&id);
            return;
        }
        let pause = FIRST_PAUSE * (1 << question.expiries);
        question.timer = ctx.set_timer(pause, Timer::Seats(id));
        ask(nsacf, id, question.operation.clone(), ctx);
    }

    /// Nobody said whether slices have room that a registered phone gets back. The AMF asks as often as at a
    /// registration, and then goes on like there.
    fn has_no_answer(&mut self, supi: Supi, nsacf: NodeId, ctx: &mut Ctx<'_, Self>) {
        let phone = self.phones.id_of(supi);
        let Some((id, question)) = self.seats.entering.get_mut(&supi) else {
            return;
        };
        question.expiries += 1;
        if phone.is_some() && question.expiries < LAST_EXPIRY {
            question.timer = ctx.set_timer(FUNCTION_TIMEOUT, Timer::Seats(*id));
            return ask(nsacf, *id, question.operation.clone(), ctx);
        }
        self.seats.stop_asking(supi, ctx);
        // Without a connection, this is asked again when the phone is back.
        if let Some(phone) = phone {
            ctx.emit(|| Event::SlicesNotCounted(phone));
            self.seats.answered(supi, &[]);
            self.update_slices(phone, ctx);
        }
    }
}

fn ask(nsacf: NodeId, id: RequestId, operation: UpdatePhones, ctx: &mut Ctx<'_, Amf>) {
    let request = sbi::Request { id, operation };
    let message = nnsacf::Message::UpdatePhones(request);
    ctx.send(nsacf, Message::Nnsacf(message));
}

fn report_full(phone: AmfUeNgapId, slices: Vec<Snssai>, ctx: &mut Ctx<'_, Amf>) {
    if !slices.is_empty() {
        ctx.emit(|| Event::SlicesFull { phone, slices });
    }
}

/// How long a phone waits before it asks for a full slice again: between 32 and 62 seconds. That is our
/// choice. It differs between phones, so that they do not all come back at once (TS 24.501
/// §5.5.1.2.4).
pub(crate) fn back_off(ctx: &mut Ctx<'_, Amf>) -> BackOff {
    let mut random = [0];
    ctx.fill_random(&mut random);
    let [random] = random;
    BackOff::Seconds(32 + 2 * u64::from(random % 16))
}
