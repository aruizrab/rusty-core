//! What the flows of data sessions are called.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::Arc;

use rusty_core_node::{EventKind, NodeId, RunEvent};
use rusty_core_setup::{Event, Message, Timer, phone_supi};
use rusty_core_smf as smf;
use rusty_core_types::{PduSessionId, Qfi, Supi};

/// The names of flows of their own. A gNB or UPF only knows their numbers.
#[derive(Clone, Default)]
pub(super) struct FlowNames {
    /// The address of the phone in each session that had such flows.
    addresses: BTreeMap<(Supi, PduSessionId), Ipv4Addr>,
    /// By the address, because that is what a UPF knows of a phone. No two data sessions have the same one at
    /// the same time.
    names: BTreeMap<(Ipv4Addr, Qfi), Arc<str>>,
}

impl FlowNames {
    /// Has to see every event of a run, in their order.
    pub(super) fn follow(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        let EventKind::Reported(Event::Smf(said)) = &event.kind else {
            return;
        };
        let (phone, address, flows) = match said {
            smf::Event::DataSessionOpened {
                supi,
                session,
                address,
                flows,
            } => ((*supi, *session), Some(*address), flows),
            smf::Event::DataSessionChanged {
                supi,
                session,
                address,
                flows,
                ..
            } => ((*supi, *session), *address, flows),
            _ => return,
        };
        // Packets that were on their way can still be dropped in a flow that is gone.
        if let (Some(address), false) = (address, flows.is_empty()) {
            self.addresses.insert(phone, address);
            let names = flows.iter().map(|it| ((address, it.flow), it.name.clone()));
            self.names.extend(names);
        }
    }

    /// The name of a flow of the phone with this address.
    pub(super) fn at(&self, address: Ipv4Addr, flow: Qfi) -> Option<&str> {
        self.names.get(&(address, flow)).map(AsRef::as_ref)
    }

    /// The name of a flow in a data session of this phone.
    pub(super) fn of(&self, phone: NodeId, session: PduSessionId, flow: Qfi) -> Option<&str> {
        self.at(*self.addresses.get(&(phone_supi(phone)?, session))?, flow)
    }
}
