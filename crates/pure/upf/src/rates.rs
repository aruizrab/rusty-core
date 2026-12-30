//! Keeps sessions to the maximum rates of their rules for quality of service (TS 29.244 §5.4.4).

use core::time::Duration;

use rusty_core_codec::{
    pfcp::{CreatePdr, CreateQer, PdrId, QerId, Seid},
    rate::{BothWays, Passed, RateLimit, WINDOW, Way},
    traffic::{Amount, Example},
};
use rusty_core_node::{Ctx, Time};
use rusty_core_types::SmallMap;
use serde::{Deserialize, Serialize};

use crate::{
    DropReason, Rules, Session, Upf,
    forwarding::{Limit, Orders, UserPacket},
};

/// What passed the rates of a session so far, by rule.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Rates(SmallMap<QerId, BothWays>);

impl Rates {
    /// Forgets the rules that are gone.
    pub(crate) fn keep(&mut self, rules: &Rules) {
        self.0.retain(|qer, _| rules.qers.contains_key(qer));
    }

    fn passed(&self, qer: QerId, way: Way) -> Passed {
        let mut both = self.0.get(&qer).copied().unwrap_or_default();
        *both.of(way)
    }
}

/// The most that a rule lets pass in this direction, if it has a limit.
fn limit(qer: &CreateQer, way: Way) -> Option<RateLimit> {
    let maximum = qer.maximum?;
    let kbps = match way {
        Way::Uplink => maximum.uplink,
        Way::Downlink => maximum.downlink,
    };
    let window = qer.averaging_window;
    Some(RateLimit {
        rate: kbps.saturating_mul(1000),
        window: window.map_or(WINDOW, |millis| Duration::from_millis(millis.into())),
    })
}

impl Session {
    /// The limits for packets of a detection rule. One counts once, however often it is named.
    fn limits(&self, pdr: &CreatePdr, way: Way) -> impl Iterator<Item = (QerId, RateLimit)> {
        let ids = pdr.qers.iter().enumerate();
        let ids = ids.filter(|(index, id)| !pdr.qers.iter().take(*index).any(|it| it == *id));
        ids.filter_map(move |(_, id)| Some((*id, limit(self.rules().qers.get(id)?, way)?)))
    }

    /// How much of a packet may pass now.
    fn allows(&self, pdr: &CreatePdr, way: Way, packet: &UserPacket<'_>, now: Time) -> Amount {
        let traffic = packet.traffic();
        let allowed = self.limits(pdr, way).map(|(id, limit)| {
            let passed = self.rates.as_ref().map(|rates| rates.passed(id, way));
            passed.unwrap_or_default().allows(limit, now, traffic)
        });
        let least = allowed.min_by_key(|amount| amount.packets);
        least.unwrap_or(traffic.amount)
    }
}

impl Upf {
    /// From now on, it drops what is above the maximum rates.
    pub const fn enforce_rates(&mut self) {
        self.config.enforces_rates = true;
    }

    /// Sends as much of a packet as the rates allow. Returns how much that is. [`Upf::sent`] has to
    /// be told afterwards.
    pub(crate) fn send_in_rate(
        &self,
        (session, pdr, way): (&Session, &CreatePdr, Way),
        orders: &Orders<'_>,
        packet: &UserPacket<'_>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Amount, DropReason> {
        let amount = if self.config.enforces_rates {
            session.allows(pdr, way, packet, ctx.now())
        } else {
            packet.amount()
        };
        let usage = session.usage.as_ref();
        let amount = usage.map_or(amount, |usage| usage.allows(&pdr.urrs, way, amount));
        if amount.packets > 0 {
            self.send(orders, &packet.first(amount), ctx)?;
        }
        Ok(amount)
    }

    /// So much of a packet was sent. Counts that, and drops the rest.
    pub(crate) fn sent(
        &mut self,
        (id, pdr, way): (Seid, PdrId, Way),
        packet: &UserPacket<'_>,
        amount: Amount,
        ctx: &mut Ctx<'_, Self>,
    ) {
        self.count_forwarded(id, pdr, (way, amount), ctx);
        if self.config.enforces_rates
            && let Some(session) = self.sessions.get_mut(&id)
        {
            let mut rates = session.rates.take();
            let pdr = session.rules().pdrs.get(&pdr);
            for (id, limit) in pdr.into_iter().flat_map(|pdr| session.limits(pdr, way)) {
                let rates = &mut rates.get_or_insert_default().0;
                let mut both = rates.get(&id).copied().unwrap_or_default();
                both.of(way).add(limit, ctx.now(), packet.traffic(), amount);
                rates.insert(id, both);
            }
            session.rates = rates;
        }
        let amount = packet.amount().minus(amount);
        if amount.packets == 0 {
            return;
        }
        let session = self.sessions.get(&id);
        let is_used_up = session.is_some_and(|session| {
            let pdr = session.rules().pdrs.get(&pdr);
            pdr.is_some_and(|pdr| session.is_used_up(pdr))
        });
        let limit = if is_used_up {
            Limit::Quota
        } else {
            Limit::Rate
        };
        self.stop((id, way), limit, amount, ctx);
    }
}

impl UserPacket<'_> {
    fn traffic(&self) -> Example {
        self.stands_for.unwrap_or_else(|| self.amount().into())
    }
}
