//! What the flows of data sessions are called.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use rusty_core_node::{EventKind, NodeId, RunEvent, Time};
use rusty_core_setup::{Event, Message, Timer, phone_supi};
use rusty_core_smf as smf;
use rusty_core_types::{PduSessionId, Qfi, Supi};

/// How long packets of a flow that is gone can still be dropped. Another flow can get its number after that,
/// and nobody hears its name before all know it. This is our choice.
const STILL_ON_THEIR_WAY: Duration = Duration::from_secs(2);

/// The lowest number of a flow.
const FIRST: Qfi = match Qfi::new(0) {
    Ok(first) => first,
    Err(_) => panic!("0 is the number of a flow"),
};

/// The names of flows of their own. A gNB or UPF only knows their numbers.
#[derive(Clone, Default)]
pub(super) struct FlowNames {
    /// The address of the phone in each session that had such flows.
    addresses: BTreeMap<(Supi, PduSessionId), Ipv4Addr>,
    /// By the address, because that is what a UPF knows of a phone. No two data sessions have the same one at
    /// the same time.
    names: BTreeMap<(Ipv4Addr, Qfi), Named>,
    now: Time,
}

#[derive(Clone)]
struct Named {
    name: Arc<str>,
    /// Since when the flow is gone.
    gone: Option<Time>,
}

impl FlowNames {
    /// Has to see every event of a run, in their order.
    pub(super) fn follow(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.now = event.time;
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
        let known = self.addresses.get(&phone).copied();
        let Some(address) = address.or(known) else {
            return;
        };
        if known.is_some() {
            let of_session = self.names.range_mut((address, FIRST)..);
            for (_, named) in of_session.take_while(|((of, _), _)| *of == address) {
                named.gone = named.gone.or(Some(event.time));
            }
        }
        if !flows.is_empty() {
            self.addresses.insert(phone, address);
            let names = flows.iter().map(|it| {
                let name = Arc::clone(&it.name);
                ((address, it.flow), Named { name, gone: None })
            });
            self.names.extend(names);
        }
    }

    /// The name of a flow of the phone with this address.
    pub(super) fn at(&self, address: Ipv4Addr, flow: Qfi) -> Option<&str> {
        let named = self.names.get(&(address, flow))?;
        let is_there = |gone| self.now.since(gone) <= STILL_ON_THEIR_WAY;
        named.gone.is_none_or(is_there).then_some(&*named.name)
    }

    /// The name of a flow in a data session of this phone.
    pub(super) fn of(&self, phone: NodeId, session: PduSessionId, flow: Qfi) -> Option<&str> {
        self.at(*self.addresses.get(&(phone_supi(phone)?, session))?, flow)
    }
}
