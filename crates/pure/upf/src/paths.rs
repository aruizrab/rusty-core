//! Asks other UPFs whether they are there (TS 29.281 §7.2.1), and measures how long that takes
//! (TS 28.552 §5.4.4.1).
//!
//! It asks each UPF that gets packets from the phone, and each one that gets what comes from a data
//! network here. The other direction of a path between two UPFs that are both in the middle is not
//! measured, because no measurement needs it. Nothing follows from an answer that does not come.

use alloc::vec::Vec;
use core::time::Duration;

use rusty_core_codec::{
    gtpu::{Message as TunnelMessage, Packet},
    pfcp::Seid,
};
use rusty_core_node::{Ctx, NodeId, Time};
use rusty_core_types::Teid;
use serde::{Deserialize, Serialize};

use crate::{Event, Role, Timer, Upf};

/// How often it asks. TS 29.281 §7.2.1 forbids more.
const PERIOD: Duration = Duration::from_secs(60);

/// A path to another UPF. While there is one, its timer runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Path {
    to: NodeId,
    /// The number of the last question.
    sequence: u16,
    /// When it was asked, if there is no answer yet.
    asked: Option<Time>,
}

impl Upf {
    /// Asks the UPFs to which this session has the first tunnel for a while.
    pub(crate) fn use_paths(&mut self, id: Seid, ctx: &mut Ctx<'_, Self>) {
        // Most networks have only one.
        if self.config.upfs.is_empty() {
            return;
        }
        let Some(session) = self.sessions.get(&id) else {
            return;
        };
        let rules = session.rules();
        let peers = rules.next_upfs().chain(rules.receivers_from_network());
        let upfs = peers.filter_map(|address| self.config.upfs.get(&address).copied());
        let new = upfs.filter(|upf| self.paths.iter().all(|path| path.to != *upf));
        for upf in new.collect::<Vec<_>>() {
            self.measure_path(upf, ctx);
        }
    }

    /// Asks a UPF, if any session still needs the path to it, and again later.
    pub(crate) fn measure_path(&mut self, upf: NodeId, ctx: &mut Ctx<'_, Self>) {
        if self.roles(upf).is_empty() {
            self.paths.retain(|path| path.to != upf);
            return;
        }
        // The first number is random, so that late answers from before a restart fit to nothing.
        let sequence = if let Some(path) = self.path_to(upf) {
            path.sequence.wrapping_add(1)
        } else {
            let [a, b, ..] = ctx.random_u64().to_be_bytes();
            u16::from_be_bytes([a, b])
        };
        self.paths.retain(|path| path.to != upf);
        self.paths.push(Path {
            to: upf,
            sequence,
            asked: Some(ctx.now()),
        });
        let question = Packet {
            teid: Teid(0),
            sequence: Some(sequence),
            container: None,
            message: TunnelMessage::EchoRequest,
        };
        self.send_about_tunnels(upf, &question, ctx);
        ctx.set_timer(PERIOD, Timer::Path(upf));
    }

    pub(crate) fn path_answered(
        &mut self,
        upf: NodeId,
        sequence: Option<u16>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let path = self.path_to(upf);
        let path = path.filter(|path| Some(path.sequence) == sequence);
        // One that comes twice counts once.
        let Some(asked) = path.and_then(|path| path.asked.take()) else {
            return ctx.emit(|| Event::Ignored);
        };
        let round_trip = ctx.now().since(asked);
        for role in self.roles(upf) {
            ctx.emit(|| Event::PathMeasured {
                upf,
                role,
                round_trip,
            });
        }
    }

    fn path_to(&mut self, upf: NodeId) -> Option<&mut Path> {
        self.paths.iter_mut().find(|path| path.to == upf)
    }

    /// What this UPF is for the sessions that use the path to another one.
    fn roles(&self, upf: NodeId) -> Vec<Role> {
        let leads_there = |address| self.config.upfs.get(&address) == Some(&upf);
        let (mut is_anchor, mut is_between) = (false, false);
        for session in self.sessions_with(upf) {
            let rules = session.rules();
            is_anchor = is_anchor || rules.receivers_from_network().any(leads_there);
            is_between = is_between || rules.next_upfs().any(leads_there);
            if is_anchor && is_between {
                break;
            }
        }
        let roles = [
            is_anchor.then_some(Role::Anchor),
            is_between.then_some(Role::Intermediate),
        ];
        roles.into_iter().flatten().collect()
    }
}
