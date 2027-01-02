//! What the AMF does when nobody answers (TS 24.501 §10.2).
//!
//! A phone waits for one thing at a time, its [`Step`], so it has one timer at most.
//! [`Amf::enter`] starts the right one with each step.

use core::time::Duration;

use rusty_core_codec::{
    nas::{GmmCause, IdentityRequest, IdentityType},
    ngap::{AmfUeNgapId, Cause, CauseNas},
};
use rusty_core_node::Ctx;

use crate::{
    Amf, Config, Event, Failure, Timer, availability, congestion, handover, paging,
    phones::{Question, Step},
    reachability,
    sessions::repeating,
};

/// T3522, T3550, T3555, T3560 and T3570 (TS 24.501 §10.2).
pub(crate) const PHONE_TIMEOUT: Duration = Duration::from_secs(6);
/// At this expiry the AMF gives up, instead of sending its message again
/// (TS 24.501 §5.4.1.3.7 b, §5.4.2.7 b, §5.4.3.6 b, §5.4.4.6 a, §5.5.1.2.8 c and
/// §5.5.2.3.5 a). For what it tells a gNB or asks another function, this is our choice.
pub(crate) const LAST_EXPIRY: u8 = 5;
/// How long the AUSF, the UDM, the NSSF, the NSACF or the 5G-EIR may take before they are asked again (TS 29.500 §5.2.8).
/// Our choice: until the last expiry, that is longer than the AUSF waits for the UDM, and shorter
/// than a phone waits for the AMF (T3510).
pub(crate) const FUNCTION_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a gNB may take to let a phone go, before it is told again. Our choice.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

impl Timer {
    /// What to wait for in a step.
    const fn of(step: &Step, id: AmfUeNgapId) -> Option<Self> {
        Some(match step {
            Step::Identity(_) | Step::DeviceIdentity { .. } => Self::Identity(id),
            Step::Answer { .. } | Step::SecurityMode { .. } => Self::Authentication(id),
            Step::Accepted { .. } => Self::Accept(id),
            Step::Removal(_) => Self::Removal(id),
            Step::Challenge { .. }
            | Step::Confirmation { .. }
            | Step::EquipmentCheck { .. }
            | Step::UdmRegistration { .. }
            | Step::AccessData { .. }
            | Step::SliceSelection { .. }
            | Step::Admission { .. } => Self::Function(id),
            Step::Release => Self::Release(id),
            Step::Registered { .. } => return None,
        })
    }

    pub(crate) fn duration(self, config: &Config) -> Duration {
        match self {
            Self::Identity(_) | Self::Authentication(_) | Self::Accept(_) | Self::Removal(_) => {
                PHONE_TIMEOUT
            }
            Self::Configuration(_) => PHONE_TIMEOUT,
            Self::Report => availability::REPORT_TIMEOUT,
            Self::Function(_) => FUNCTION_TIMEOUT,
            Self::Smf(_) | Self::Seats(_) => repeating::FIRST_PAUSE,
            Self::Release(_) => RELEASE_TIMEOUT,
            Self::Paging(_) => paging::ANSWER_TIMEOUT,
            Self::Reachability(_) => config.periodic_update + reachability::LONGER,
            Self::Handover(_) => handover::TIMEOUT,
            Self::Overload => config.ask_gnbs.unwrap_or(congestion::ASK_GNBS),
        }
    }
}

impl Amf {
    /// Starts the next step of a phone, and the timer that belongs to it.
    ///
    /// To put back a step that goes on, use `set_step` of the phones, which leaves the
    /// timer alone.
    pub(crate) fn enter(&mut self, id: AmfUeNgapId, step: Step, ctx: &mut Ctx<'_, Self>) {
        // It could have been let go because no message can be sent to it any more.
        if !self.phones.is_released(id) {
            self.start_timer(id, &step, ctx);
            // It will be registered again, with new keys or after an update.
            let may_wait = step.registration().is_some();
            let is_registered = matches!(step, Step::Registered { .. });
            if !is_registered {
                self.stop_moving(id, ctx);
            }
            // New keys do not change what the phone was told, and an update has stopped this
            // already.
            if !may_wait {
                self.stop_slice_change(id, ctx);
            }
            self.phones.set_step(id, step);
            if is_registered {
                let held = self.phones.take_held(id);
                self.deliver_again(id, held, ctx);
                self.update_slices(id, ctx);
            } else if !may_wait {
                let held = self.phones.take_held(id);
                self.deliver_held(held, ctx);
            }
        }
    }

    pub(crate) fn start_timer(&mut self, id: AmfUeNgapId, step: &Step, ctx: &mut Ctx<'_, Self>) {
        let timer =
            Timer::of(step, id).map(|timer| ctx.set_timer(timer.duration(&self.config), timer));
        if let Some(old) = self.phones.set_deadline(id, timer) {
            ctx.cancel_timer(old);
        }
    }

    /// Waits as long as before for the same thing. The expiries so far still count.
    pub(crate) fn wait_again(&mut self, id: AmfUeNgapId, timer: Timer, ctx: &mut Ctx<'_, Self>) {
        let timer = ctx.set_timer(timer.duration(&self.config), timer);
        if let Some(old) = self.phones.extend_deadline(id, timer) {
            ctx.cancel_timer(old);
        }
    }

    pub(crate) fn expired(&mut self, timer: Timer, ctx: &mut Ctx<'_, Self>) {
        let id = match timer {
            Timer::Configuration(id) => return self.configuration_expired(id, ctx),
            Timer::Smf(id) => return self.smf_is_silent(id, ctx),
            Timer::Seats(id) => return self.nsacf_is_silent(id, ctx),
            Timer::Report => return self.report_expired(ctx),
            Timer::Overload => return self.ask_gnbs(ctx),
            Timer::Paging(supi) => return self.not_answered(supi, ctx),
            Timer::Reachability(supi) => return self.still_silent(supi, ctx),
            Timer::Handover(id) => return self.handover_expired(id, ctx),
            Timer::Identity(id)
            | Timer::Authentication(id)
            | Timer::Accept(id)
            | Timer::Removal(id)
            | Timer::Function(id)
            | Timer::Release(id) => id,
        };
        // The timer of a phone that is gone was cancelled.
        let Some(expiries) = self.phones.expired(id) else {
            return;
        };
        match timer {
            Timer::Identity(_)
            | Timer::Authentication(_)
            | Timer::Accept(_)
            | Timer::Removal(_) => {
                if expiries < LAST_EXPIRY {
                    self.wait_again(id, timer, ctx);
                    self.ask_again(id, ctx);
                } else {
                    self.give_up(id, ctx);
                }
            }
            // The question or the answer may be lost.
            Timer::Function(_) if expiries < LAST_EXPIRY => {
                self.wait_again(id, timer, ctx);
                if let Some(Question { to, asked, .. }) = self.phones.question(id) {
                    ctx.send(*to, asked.clone().into());
                }
            }
            Timer::Function(_) => {
                if let Some(step) = self.phones.take_step(id) {
                    self.phones.drop_question(id);
                    if let Step::EquipmentCheck {
                        request,
                        k_gnb,
                        pei,
                    } = step
                    {
                        self.skip_device_check(id, request, k_gnb, pei, ctx);
                    } else if let Step::Admission { admission, k_gnb } = step {
                        self.skip_admission(id, admission, &k_gnb, ctx);
                    } else {
                        let cause = GmmCause::ProtocolErrorUnspecified;
                        self.refuse(id, &step, cause, ctx);
                    }
                }
            }
            // The command or the answer may be lost. A gNB that has let the phone go already
            // reports that it does not know it (TS 38.413 §10.6).
            Timer::Release(_) => match self.phones.release_cause(id) {
                Some(cause) if expiries < LAST_EXPIRY => {
                    self.wait_again(id, timer, ctx);
                    self.command_release(id, cause, ctx);
                }
                // There is no use in keeping the phone.
                _ => self.forget(id, ctx),
            },
            // The connection does not wait for these.
            Timer::Smf(_)
            | Timer::Seats(_)
            | Timer::Report
            | Timer::Overload
            | Timer::Paging(_)
            | Timer::Reachability(_)
            | Timer::Handover(_)
            | Timer::Configuration(_) => {}
        }
    }

    /// Sends the message again that the phone did not answer. Each one gets a new count,
    /// so that it is not taken for a copy (§4.4.3.1).
    pub(crate) fn ask_again(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let Some(mut step) = self.phones.take_step(id) else {
            return;
        };
        match &mut step {
            Step::Identity(_) => {
                let identity = IdentityType::Suci;
                self.send(id, IdentityRequest { identity }, ctx);
            }
            Step::DeviceIdentity { .. } => self.ask_device(id, ctx),
            Step::Answer {
                request,
                authentication,
                ..
            } => self.send_challenge(id, request, authentication, ctx),
            Step::SecurityMode { request, new, eap } => {
                self.send_security_mode(id, request, new, eap.as_ref(), ctx);
            }
            Step::Accepted {
                request,
                registration,
            } => self.send_accept(id, request, registration, ctx),
            Step::Removal(cause) => self.send_removal(id, *cause, ctx),
            // The phone was not asked for anything.
            Step::Challenge { .. }
            | Step::Confirmation { .. }
            | Step::EquipmentCheck { .. }
            | Step::UdmRegistration { .. }
            | Step::AccessData { .. }
            | Step::SliceSelection { .. }
            | Step::Admission { .. }
            | Step::Registered { .. }
            | Step::Release => {}
        }
        self.phones.set_step(id, step);
    }

    /// Lets a phone go that does not answer.
    ///
    /// One that was accepted counts as registered from then on (§5.5.1.2.8 c). That the
    /// AMF also ends its connection is our choice. The phone stays known, by its old and
    /// its new temporary identity. One that was told to leave is gone (§5.5.2.3.5 a).
    fn give_up(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        self.abort(id, Failure::NoAnswer, ctx);
        ctx.emit(|| Event::PhoneSilent(id));
        self.release(id, Cause::Nas(CauseNas::Unspecified), ctx);
    }

    /// Reports that an unfinished registration ended, and tells the AUSF if it waits for
    /// an answer of the phone. The phone has to be released next.
    pub(crate) fn abort(&mut self, id: AmfUeNgapId, reason: Failure, ctx: &mut Ctx<'_, Self>) {
        let Some(step) = self.phones.end_step(id) else {
            return;
        };
        if let Step::Answer { authentication, .. } = &step {
            self.deny(id, authentication, ctx);
        }
        let is_done = matches!(
            step,
            Step::Accepted { .. } | Step::Removal(_) | Step::Release
        );
        if !is_done && step.registration().is_none() {
            ctx.emit(|| Event::NotRegistered { phone: id, reason });
        }
    }
}
