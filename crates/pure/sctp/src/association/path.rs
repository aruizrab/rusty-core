//! What an association knows about each address of its peer.

use alloc::vec::Vec;
use core::net::IpAddr;
use core::ops::{Index, IndexMut};
use core::time::Duration;

use rusty_core_node::{Time, random_below};
use serde::{Deserialize, Serialize};

use super::window::Window;
use crate::config::Config;
use crate::event::{AssociationId, Ctx, Event};
use crate::number::Number;

/// One address of the peer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Path {
    pub(crate) address: IpAddr,
    /// Our address to send from. The system decides until a packet shows which one works.
    pub(crate) source: Option<IpAddr>,
    /// Whether the address surely belongs to the peer (RFC 9260 §5.4).
    pub(crate) confirmed: bool,
    /// Whether the peer answers there, as far as we know (RFC 9260 §8.2).
    active: bool,
    /// The value of `active` that the user knows.
    reported: bool,
    /// Times in a row that no answer came.
    failures: u32,

    /// The round trip and how much it varies (RFC 9260 §6.3.1), once measured.
    round_trip: Option<(Duration, Duration)>,
    /// How long to wait for an answer (RTO).
    timeout: Duration,
    /// The chunk that measures the round trip, and when it was sent.
    pub(super) measuring: Option<(Number, Time)>,

    /// How much may be on its way.
    pub(super) window: Window,
    /// When to give up on what is on its way (T3-rtx).
    pub(super) retransmit_at: Option<Time>,
    /// Our address that the last data went out from.
    pub(super) data_source: Option<IpAddr>,
    heartbeat: Heartbeat,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Heartbeat {
    /// The next one is sent then, unless the path is used before.
    Next(Time),
    /// Waits for the answer to one.
    Sent {
        nonce: u64,
        source: Option<IpAddr>,
        at: Time,
        until: Time,
    },
}

impl Path {
    pub(crate) fn new(address: IpAddr, confirmed: bool, config: &Config, now: Time) -> Self {
        Self {
            address,
            source: None,
            confirmed,
            active: true,
            reported: true,
            failures: 0,
            round_trip: None,
            timeout: config.initial_timeout,
            measuring: None,
            window: Window::new(address, config, now),
            retransmit_at: None,
            data_source: None,
            // A path that is not confirmed is tested at once (RFC 9260 §5.4).
            heartbeat: Heartbeat::Next(if confirmed {
                now.after(config.heartbeat_interval + config.initial_timeout)
            } else {
                now
            }),
        }
    }

    pub(crate) fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Whether data can go there.
    pub(crate) fn is_usable(&self) -> bool {
        self.confirmed && self.active
    }

    /// Takes a measured round trip (RFC 9260 §6.3.1).
    pub(crate) fn measured(&mut self, round_trip: Duration, config: &Config) {
        let (smooth, variation) = match self.round_trip {
            None => (round_trip, round_trip / 2),
            Some((smooth, variation)) => (
                (smooth * 7 + round_trip) / 8,
                (variation * 3 + smooth.abs_diff(round_trip)) / 4,
            ),
        };
        let variation = variation.max(Duration::from_nanos(1));
        self.round_trip = Some((smooth, variation));
        self.timeout = (smooth + variation * 4).clamp(config.min_timeout, config.max_timeout);
    }

    /// Waits longer for the next answer (RFC 9260 §6.3.3, rule E2).
    pub(crate) fn back_off(&mut self, config: &Config) {
        self.timeout = (self.timeout * 2).min(config.max_timeout);
    }

    /// Nothing came back in time for what went out from `source`.
    pub(crate) fn failed(&mut self, source: Option<IpAddr>, local: &[IpAddr], config: &Config) {
        self.back_off(config);
        self.failures = self.failures.saturating_add(1);
        if self.failures > config.max_path_failures {
            self.active = false;
        }
        // We have changed to another address since, which this says nothing about.
        if source != self.source {
            return;
        }
        // Perhaps another one of our own addresses still works. RFC 9260 §6.4.1 asks for
        // the pair of addresses that differs most.
        let mut others = local
            .iter()
            .filter(|address| address.is_ipv4() == self.address.is_ipv4());
        let first = others.clone().next().copied();
        if self.source.is_some() {
            others
                .by_ref()
                .find(|&&address| Some(address) == self.source);
        }
        self.source = others.next().copied().or(first);
    }

    /// The peer answered something that was sent there.
    pub(crate) fn succeeded(&mut self) {
        self.failures = 0;
        self.active = true;
        self.window.reopen();
    }

    /// A packet from there arrived at our address `to`.
    pub(crate) fn heard(&mut self, to: IpAddr) {
        if self.source.is_none() || self.failures > 0 {
            self.source = Some(to);
        }
    }

    /// Everything on its way got lost.
    pub(super) fn collapse(&mut self, config: &Config) {
        self.window.collapse(config);
        self.measuring = None;
        self.retransmit_at = None;
    }

    /// Something was sent that the peer will answer, so no heartbeat is needed for a while
    /// (RFC 9260 §8.3).
    pub(crate) fn postpone_heartbeat(&mut self, config: &Config, ctx: &mut Ctx<'_>) {
        if let Heartbeat::Next(_) = self.heartbeat {
            self.plan_heartbeat(config, ctx);
        }
    }

    fn plan_heartbeat(&mut self, config: &Config, ctx: &mut Ctx<'_>) {
        // The timeout, varied by up to half of it.
        let timeout = u64::try_from(self.timeout.as_nanos()).unwrap_or(u64::MAX);
        let timeout = timeout / 2 + random_below(ctx.rng, timeout);
        let pause = config.heartbeat_interval + Duration::from_nanos(timeout);
        self.heartbeat = Heartbeat::Next(ctx.now.after(pause));
    }

    /// When [`expire_heartbeat`](Self::expire_heartbeat) has something to do.
    pub(crate) fn heartbeat_due(&self) -> Time {
        match self.heartbeat {
            Heartbeat::Next(at) => at,
            Heartbeat::Sent { until, .. } => until,
        }
    }

    /// Whether a heartbeat got no answer in time. Plans the next one.
    pub(crate) fn expire_heartbeat(
        &mut self,
        local: &[IpAddr],
        config: &Config,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Heartbeat::Sent { source, until, .. } = self.heartbeat else {
            return false;
        };
        if until > ctx.now {
            return false;
        }
        self.failed(source, local, config);
        if !self.confirmed && self.active {
            self.heartbeat = Heartbeat::Next(ctx.now); // RFC 9260 §5.4.
        } else {
            self.plan_heartbeat(config, ctx);
        }
        true
    }

    /// Notes that a heartbeat is sent now, and returns the number that it has to carry.
    pub(crate) fn start_heartbeat(&mut self, ctx: &mut Ctx<'_>) -> u64 {
        let nonce = ctx.rng.next_u64();
        self.heartbeat = Heartbeat::Sent {
            nonce,
            source: self.source,
            at: ctx.now,
            until: ctx.now.after(self.timeout),
        };
        nonce
    }

    /// Takes the answer to a heartbeat. Returns whether it was one of this path.
    pub(crate) fn finish_heartbeat(
        &mut self,
        answer: u64,
        config: &Config,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let Heartbeat::Sent { nonce, at, .. } = self.heartbeat else {
            return false;
        };
        if nonce != answer {
            return false;
        }
        self.confirmed = true;
        self.succeeded();
        self.measured(ctx.now.since(at), config);
        self.plan_heartbeat(config, ctx);
        true
    }
}

/// All addresses of the peer. There is at least one, and the first is preferred.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Paths(Vec<Path>);

impl Paths {
    /// `addresses` must not be empty. The first `confirmed` of them surely belong to the
    /// peer.
    pub(crate) fn new(addresses: &[IpAddr], confirmed: usize, config: &Config, now: Time) -> Self {
        let paths = addresses.iter().enumerate();
        Self(
            paths
                .map(|(i, &address)| Path::new(address, i < confirmed, config, now))
                .collect(),
        )
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Path> {
        self.0.iter()
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut Path> {
        self.0.iter_mut()
    }

    pub(crate) fn add(&mut self, path: Path) {
        self.0.push(path);
    }

    pub(crate) fn find(&self, address: IpAddr) -> Option<usize> {
        self.0.iter().position(|path| path.address == address)
    }

    /// Where to send new data: the first path that works, or else the first one.
    pub(crate) fn current(&self) -> usize {
        self.0.iter().position(Path::is_usable).unwrap_or_else(|| {
            let confirmed = self.0.iter().position(|path| path.confirmed);
            confirmed.unwrap_or_default()
        })
    }

    /// Where to repeat what got lost on `path`: another one that works, or else the next
    /// one that belongs to the peer (RFC 9260 §6.4).
    pub(crate) fn other_than(&self, path: usize) -> usize {
        let others = || (1..self.len()).map(|step| (path + step) % self.len());
        others()
            .find(|&other| self[other].is_usable())
            .or_else(|| {
                let works = self[path].is_usable();
                others().find(|&other| !works && self[other].confirmed)
            })
            .unwrap_or(path)
    }

    /// Tells the user which paths changed since the last time.
    pub(crate) fn report_changes(&mut self, association: AssociationId, ctx: &mut Ctx<'_>) {
        // A path that never worked is no loss.
        let known = self.0.iter_mut().filter(|path| path.confirmed);
        for path in known.filter(|path| path.active != path.reported) {
            path.reported = path.active;
            ctx.report(Event::PathChanged {
                association,
                address: path.address,
                reachable: path.active,
            });
        }
    }
}

impl Index<usize> for Paths {
    type Output = Path;

    fn index(&self, path: usize) -> &Path {
        &self.0[path]
    }
}

impl IndexMut<usize> for Paths {
    fn index_mut(&mut self, path: usize) -> &mut Path {
        &mut self.0[path]
    }
}

#[cfg(test)]
mod tests {
    use rand_chacha::ChaCha8Rng;
    use rand_core::SeedableRng;

    use super::*;

    #[test]
    fn an_unanswered_heartbeat_says_nothing_about_another_address_of_ours() {
        let own: [IpAddr; 2] = [[192, 0, 2, 2].into(), [198, 51, 100, 2].into()];
        let config = Config::default();
        let mut path = Path::new([192, 0, 2, 1].into(), true, &config, Time::ZERO);
        path.heard(own[0]);
        let mut ctx = Ctx {
            now: Time::ZERO,
            rng: &mut ChaCha8Rng::seed_from_u64(1),
            actions: &mut Vec::new(),
        };
        path.start_heartbeat(&mut ctx);
        path.failed(Some(own[0]), &own, &config); // Data did not get through either.
        assert_eq!(path.source, Some(own[1]));
        ctx.now = path.heartbeat_due();
        assert!(path.expire_heartbeat(&own, &config, &mut ctx));
        assert_eq!(path.source, Some(own[1]));

        path.start_heartbeat(&mut ctx);
        ctx.now = path.heartbeat_due();
        path.expire_heartbeat(&own, &config, &mut ctx);
        assert_eq!(path.source, Some(own[0]), "this one came from there");
    }
}
