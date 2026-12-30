//! Paging (TS 24.501 §5.6.2, TS 23.502 §4.2.3.3): calls a registered phone without a connection,
//! because something waits for it.

use alloc::{collections::BTreeMap, vec, vec::Vec};
use core::time::Duration;

use rusty_core_codec::{
    ngap::{AmfUeNgapId, Paging, PagingAreas, PagingIdentity},
    sbi::{
        Request,
        namf::{self, NotifyTransferFailure, Transferred},
        nsmf::SmContextRef,
    },
};
use rusty_core_node::{Ctx, NodeId, TimerId};
use rusty_core_types::{Guti, PduSessionId, Supi};
use serde::{Deserialize, Serialize};

use crate::{Amf, Event, Message, Timer, n2::send_ngap};

/// T3513. It depends on the network (TS 24.501 §10.2). Ours is longer than the 2.56 s after which
/// every phone has listened once (TS 38.304 §7.1).
pub(crate) const ANSWER_TIMEOUT: Duration = Duration::from_secs(4);
/// How often a phone is called in a row. Our choice.
const MAX_ATTEMPTS: u8 = 3;

/// The phones that are being called.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pages(BTreeMap<Supi, Page>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Page {
    /// T3513. It does not run while the phone updates its registration.
    timer: Option<TimerId>,
    attempt: u8,
    /// The session for which packets wait.
    session: PduSessionId,
    /// The SMF that wants to know if the phone does not answer, and its name for the session.
    notify: Option<(NodeId, SmContextRef)>,
}

impl Pages {
    /// The phone is there and has proved who it is, or is gone. Returns the sessions for which it
    /// was called.
    pub(crate) fn answered(&mut self, supi: Supi, ctx: &mut Ctx<'_, Amf>) -> Vec<PduSessionId> {
        let Some(page) = self.0.remove(&supi) else {
            return Vec::new();
        };
        if let Some(timer) = page.timer {
            ctx.cancel_timer(timer);
        }
        vec![page.session]
    }

    /// Whether the AMF calls this phone right now.
    pub(crate) fn calls(&self, supi: Supi) -> bool {
        self.0.contains_key(&supi)
    }

    /// The phone is there, but first updates its registration. That is an answer too (TS 24.501
    /// §5.6.2.2.1).
    pub(crate) fn hold(&mut self, supi: Supi, ctx: &mut Ctx<'_, Amf>) {
        let page = self.0.get_mut(&supi);
        if let Some(timer) = page.and_then(|page| page.timer.take()) {
            ctx.cancel_timer(timer);
        }
    }
}

impl Amf {
    /// Calls a phone for which packets wait in a session (step 4b). While it is called already,
    /// the SMF has to ask again later, because nothing is more urgent than something else.
    pub(crate) fn page(
        &mut self,
        supi: Supi,
        session: PduSessionId,
        notify: Option<(NodeId, SmContextRef)>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Transferred, namf::Error> {
        if self.pages.0.contains_key(&supi) {
            return Err(namf::Error::AlreadyPaging);
        }
        if self.silent.is_unreachable(supi) {
            return Err(namf::Error::UeNotReachable);
        }
        self.send_page(supi, 1, session, notify, ctx);
        Ok(Transferred::Attempting)
    }

    /// Every gNB of the tracking area calls it (TS 38.413 §8.5.1).
    fn send_page(
        &mut self,
        supi: Supi,
        attempt: u8,
        session: PduSessionId,
        notify: Option<(NodeId, SmContextRef)>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let page = Page {
            timer: Some(ctx.set_timer(ANSWER_TIMEOUT, Timer::Paging(supi))),
            attempt,
            session,
            notify,
        };
        self.pages.0.insert(supi, page);
        let Some((numbers, area)) = self.phones.to_page(supi) else {
            return;
        };
        let guami = self.config.guami;
        for tmsi in numbers {
            let message = Paging {
                identity: PagingIdentity(Guti { guami, tmsi }.s_tmsi()),
                drx: None,
                tracking_areas: PagingAreas(vec![area]),
            };
            let message = message.into();
            for (node, gnb) in &self.gnbs {
                if area.plmn == guami.plmn && gnb.tracking_areas.contains_key(&area.tac) {
                    send_ngap(*node, &message, ctx);
                }
            }
        }
        ctx.emit(|| Event::Paged { supi, attempt });
    }

    /// T3513 expired. The AMF calls the phone again, or gives up.
    pub(crate) fn not_answered(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let Some(page) = self.pages.0.get(&supi).cloned() else {
            return;
        };
        let Page {
            attempt,
            session,
            notify,
            ..
        } = page;
        if attempt < MAX_ATTEMPTS {
            return self.send_page(supi, attempt + 1, session, notify, ctx);
        }
        ctx.emit(|| Event::NotReached(supi));
        self.stop_paging(supi, ctx);
    }

    /// The phone has updated its registration, and gets the user plane for which it was called.
    pub(crate) fn bring_what_waits(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        if let Some(supi) = self.phones.supi(id) {
            let called = self.pages.answered(supi, ctx);
            if !called.is_empty() {
                self.activate_sessions(id, supi, None, &called, ctx);
            }
        }
    }

    /// The phone lost its connection before it had updated its registration, so the AMF calls it
    /// again.
    pub(crate) fn page_again(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let page = self.pages.0.get(&supi);
        let held = page.filter(|page| page.timer.is_none()).cloned();
        if let Some(page) = held.filter(|_| self.phones.id_of(supi).is_none()) {
            self.send_page(supi, 1, page.session, page.notify, ctx);
        }
    }

    /// Nothing comes of it, so the SMF has to know (step 5).
    fn stop_paging(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) {
        let Some(page) = self.pages.0.remove(&supi) else {
            return;
        };
        if let Some(timer) = page.timer {
            ctx.cancel_timer(timer);
        }
        if let Some((smf, context)) = page.notify {
            let id = self.phones.new_question();
            let operation = NotifyTransferFailure { context };
            let request = namf::Message::NotifyTransferFailure(Request { id, operation });
            ctx.send(smf, Message::Namf(request));
        }
    }
}
