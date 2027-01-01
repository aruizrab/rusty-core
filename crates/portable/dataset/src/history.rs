//! What a recording that starts in the middle of a run has to know of what happened before.

use std::io;

use rusty_core_crypto::Direction;
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{EventId, EventKind, NodeId, RunEvent};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{Event, Message, Simulation, Timer, antennas, nas_ciphering};
use rusty_core_types::collections::BTreeMap;

use crate::decrypt::Decrypter;
use crate::keys::Authentications;
use crate::news::News;
use crate::tables::{Row, Rows};
use crate::validation::Seen;

/// Follows a run from its start, so that a [`Recorder`](crate::Recorder) can join at any moment.
///
/// It keeps only what can still matter: the faults behind what is under way, and the keys of phones
/// if the scenario wants something that needs them. So it costs little time and memory.
#[derive(Clone)]
pub struct History {
    pub(crate) rows: Rows,
    pub(crate) secrets: Option<Secrets>,
    pub(crate) seen: Seen,
    /// What the nodes are called.
    names: BTreeMap<NodeId, String>,
    /// Whether anything has happened.
    pub(crate) has_begun: bool,
}

/// The keys that phones have.
#[derive(Clone)]
pub(crate) struct Secrets {
    pub(crate) authentications: Authentications,
    pub(crate) decrypter: Decrypter,
}

impl History {
    /// Of a run in which nothing has happened yet.
    #[must_use]
    pub fn new(scenario: &Scenario, simulation: &Simulation) -> Self {
        let capture = &scenario.capture;
        let has_secrets = capture.export_keys || capture.decrypted_n1;
        Self {
            rows: Rows::new(simulation.steps.clone(), antennas(scenario)),
            secrets: has_secrets.then(|| Secrets {
                authentications: Authentications::new(scenario),
                decrypter: Decrypter::new(nas_ciphering(scenario)),
            }),
            seen: Seen::new(scenario),
            names: simulation.names.clone(),
            has_begun: false,
        }
    }

    /// Learns what was added to the run, before anything of it is in an event.
    pub fn learn(&mut self, news: News) {
        let News { steps, names } = news;
        self.seen.learn(&steps);
        self.rows.add_steps(steps);
        self.names.extend(names);
    }

    /// Follows the next event.
    pub fn follow(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.look_at(event);
        self.rows.follow(event, &self.names);
    }

    /// Follows the next event too, and returns its row, as [`Rows::next`].
    ///
    /// # Errors
    ///
    /// The same.
    pub fn next<'a>(
        &mut self,
        event: &RunEvent<'_, Message, Timer, Event>,
        names: &'a BTreeMap<NodeId, String>,
    ) -> io::Result<Option<Row<'a>>> {
        self.look_at(event);
        self.rows.next(event, names)
    }

    fn look_at(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.has_begun = true;
        self.seen.event(event);
        if let Some(secrets) = &mut self.secrets
            && let EventKind::Sent { to, message } = &event.kind
        {
            secrets.sent(event.id, [event.node, *to], message.with_keys());
        }
    }
}

impl Secrets {
    fn sent(&mut self, event: EventId, nodes: [NodeId; 2], message: &Message) {
        if let Message::Nudm(message) = message
            && let Some(authentication) = self.authentications.sent(event, nodes, message)
        {
            self.decrypter.authentication(&authentication);
        }
        if let Some((phone, direction, octets)) = on_n1(nodes, message) {
            self.decrypter.open(phone, direction, octets);
        }
    }
}

/// Whose message on N1 this is, which way it goes and its octets, if it is one.
pub(crate) fn on_n1(
    [from, to]: [NodeId; 2],
    message: &Message,
) -> Option<(NodeId, Direction, &[u8])> {
    match message {
        Message::Uplink(Uplink::Connect { nas, .. } | Uplink::Nas(nas)) => {
            Some((from, Direction::Uplink, &nas.0))
        }
        Message::Downlink(Downlink::Nas(nas)) => Some((to, Direction::Downlink, &nas.0)),
        _ => None,
    }
}
