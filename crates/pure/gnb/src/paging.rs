//! Calls phones without a connection for the AMF (TS 38.413 §8.5.1).

use alloc::{collections::BTreeSet, vec::Vec};

use rusty_core_codec::ngap::{Paging, PagingAreas, PagingIdentity};
use rusty_core_node::NodeId;
use rusty_core_types::STmsi;
use serde::{Deserialize, Serialize};

use crate::{Ctx, Downlink, Event, Gnb, Message};

/// The phones that listen in the cell, by the identity with which they are called. Several could
/// have the same one, if the core gave it away twice.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Listeners(BTreeSet<(STmsi, NodeId)>);

impl Listeners {
    pub(crate) fn add(&mut self, identity: STmsi, phone: NodeId) {
        self.0.insert((identity, phone));
    }

    pub(crate) fn remove(&mut self, identity: STmsi, phone: NodeId) {
        self.0.remove(&(identity, phone));
    }

    fn with(&self, identity: STmsi) -> impl Iterator<Item = NodeId> {
        let all = (identity, NodeId::new(0, 0))..=(identity, NodeId::new(u32::MAX, u32::MAX));
        self.0.range(all).map(|(_, phone)| *phone)
    }
}

impl Gnb {
    /// Calls a phone if the cell belongs to one of the tracking areas.
    pub(crate) fn page(&self, page: &Paging, ctx: &mut Ctx<'_>) {
        let PagingIdentity(identity) = page.identity;
        let PagingAreas(areas) = &page.tracking_areas;
        if !areas.contains(&self.config.location().tai) {
            return;
        }
        let phones: Vec<_> = self.listeners.with(identity).collect();
        for phone in phones {
            ctx.send(phone, Message::Downlink(Downlink::Page(identity)));
            ctx.emit(|| Event::PhonePaged { phone });
        }
    }
}
