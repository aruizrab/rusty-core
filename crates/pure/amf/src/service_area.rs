//! Areas in which a phone may not be served, because its contract leaves them out (TS 23.501
//! §5.3.4.1). It stays registered there, but gets nothing for its data.

use alloc::{boxed::Box, collections::BTreeMap, vec::Vec};

use rusty_core_codec::{
    nas::ServiceType,
    ngap::{AmfUeNgapId, MobilityRestrictions},
    sbi::namf,
};
use rusty_core_node::Ctx;
use rusty_core_types::{PduSessionId, ServiceArea, Supi, Tai};
use serde::{Deserialize, Serialize};

use crate::{Amf, Event};

/// The phones that may not be served everywhere.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ServiceAreas(BTreeMap<Supi, Box<ServiceArea>>);

impl ServiceAreas {
    /// Forgets a phone that is gone.
    pub(crate) fn forget(&mut self, supi: Supi) {
        self.0.remove(&supi);
    }
}

impl Amf {
    /// The UDM said where the phone may be served.
    pub(crate) fn keep_service_area(&mut self, id: AmfUeNgapId, area: Option<Box<ServiceArea>>) {
        if let Some(supi) = self.phones.supi(id) {
            match area {
                Some(area) => self.service_areas.0.insert(supi, area),
                None => self.service_areas.0.remove(&supi),
            };
        }
    }

    /// Where the phone may be served, if not everywhere.
    pub(crate) fn service_area(&self, id: AmfUeNgapId) -> Option<&ServiceArea> {
        // Most networks have no such phone.
        if self.service_areas.0.is_empty() {
            return None;
        }
        self.service_areas
            .0
            .get(&self.phones.supi(id)?)
            .map(Box::as_ref)
    }

    /// The same for its gNB, which chooses the next one (TS 38.413 §9.3.1.85).
    pub(crate) fn restrictions(&self, id: AmfUeNgapId) -> Option<Box<MobilityRestrictions>> {
        let area = self.service_area(id)?;
        let restrictions = MobilityRestrictions::new(self.config.guami.plmn, area);
        Some(Box::new(restrictions))
    }

    /// Whether the phone may be served in this area.
    pub(crate) fn is_served_in(&self, id: AmfUeNgapId, area: Tai) -> bool {
        self.service_area(id)
            .is_none_or(|served| served.allows(area))
    }

    /// Whether a phone is where it may not be served.
    pub(crate) fn is_barred(&self, supi: Supi) -> bool {
        self.service_areas.0.get(&supi).is_some_and(|allowed| {
            let area = self.phones.area(supi);
            area.is_some_and(|area| !allowed.allows(area))
        })
    }

    /// The phone was called and is there. Returns the sessions for which it was. Where it may not be
    /// served, it gets none of them, and the SMF learns that nothing comes of it (TS 23.502
    /// §4.2.3.2, step 3).
    pub(crate) fn called(&mut self, supi: Supi, ctx: &mut Ctx<'_, Self>) -> Vec<PduSessionId> {
        if self.is_barred(supi) {
            if self.stop_paging(supi, ctx) {
                ctx.emit(|| Event::TransferRefused(namf::Error::UeInNonAllowedArea));
            }
            return Vec::new();
        }
        self.pages.answered(supi, ctx)
    }
}

/// Whether the phone asks for something on its own that it does not get where it may not be served
/// (TS 24.501 §5.6.1.5).
pub(crate) fn is_for_itself(kind: ServiceType) -> bool {
    matches!(kind, ServiceType::Signalling | ServiceType::Data)
}
