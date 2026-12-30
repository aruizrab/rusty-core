//! Phones that rest: their gNB lets go of the radio, but keeps N2 and N3, so for the AMF they stay
//! connected (TS 23.501 §5.3.3.2.5). The gNB decides which phones do and when.

use rusty_core_codec::ngap::{
    AmfUeNgapId, InactiveAssistance, InactiveReports, PeriodicUpdate, RrcInactiveTransitionReport,
    RrcState, UeContextModificationRequest,
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{Guti, Tai};
use serde::{Deserialize, Serialize};

use crate::{Amf, Event, n2::send_ngap, phones::ToldLimit};

/// Whether gNBs may let phones rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rest {
    /// The AMF tells gNBs nothing about it, as in a network that does not support it.
    #[default]
    No,
    /// They may, and the AMF does not know which phones rest.
    Yes,
    /// They may, and the AMF wants to know each time that a phone starts or stops resting
    /// (TS 23.502 §4.8.3).
    Reported,
}

impl Amf {
    /// What a gNB needs to let a phone rest that has this identity and is in this area.
    ///
    /// A phone that came from another area is not registered in this one yet. But it says so at once,
    /// and then gets this area.
    pub(crate) fn assistance(&self, guti: Option<Guti>, area: Tai) -> Option<InactiveAssistance> {
        let guti = guti.filter(|_| self.config.rest != Rest::No)?;
        let every = self.config.periodic_update.as_secs();
        Some(InactiveAssistance {
            index: guti.s_tmsi().into(),
            drx: None,
            // No phone has to do so after a time that is too long to say.
            periodic_update: u32::try_from(every)
                .map_or(PeriodicUpdate::Never, PeriodicUpdate::Seconds),
            areas: [area].into(),
        })
    }

    /// Whether gNBs have to report which phones rest.
    pub(crate) fn wanted_reports(&self) -> Option<InactiveReports> {
        (self.config.rest == Rest::Reported).then_some(InactiveReports::Each)
    }

    /// A phone has another identity or area, and its gNB has to know (TS 23.501 §5.3.3.2.5). No
    /// answer says what it is about, so the request repeats how much the phone may use.
    pub(crate) fn update_assistance(
        &mut self,
        id: AmfUeNgapId,
        guti: Guti,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let Some(connection) = self.phones.connection(id) else {
            return;
        };
        let Some(assistance) = self.assistance(Some(guti), connection.tracking_area) else {
            return;
        };
        let told = self.phones.told_limit(id);
        let request = UeContextModificationRequest {
            amf_ue_id: id,
            ran_ue_id: connection.ran_id,
            ue_ambr: told.and_then(ToldLimit::repeat),
            assistance: Some(assistance),
            reports: self.wanted_reports(),
        };
        send_ngap(connection.gnb, &request.into(), ctx);
    }

    /// The gNB says that a phone rests or does not any more (TS 38.413 §8.3.5).
    pub(crate) fn rest_reported(
        &mut self,
        gnb: NodeId,
        report: &RrcInactiveTransitionReport,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let phone = report.amf_ue_id;
        if self.identify(gnb, phone, report.ran_ue_id, ctx) {
            ctx.emit(|| match report.state {
                Some(RrcState::Inactive) => Event::Rests(phone),
                Some(RrcState::Connected) => Event::RestsNoMore(phone),
                _ => Event::Ignored,
            });
        }
    }
}
