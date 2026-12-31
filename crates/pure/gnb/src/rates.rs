//! Keeps phones to what all their data sessions may use together, and each flow with a guaranteed rate to
//! the most that it may use (TS 23.501 §5.7.1.8, §5.7.2.5 and §5.7.2.6).

use rusty_core_codec::{
    ngap::RanUeNgapId,
    rate::{BothWays, RateLimit, WINDOW, Way},
    session::Ambr,
    traffic::{Amount, Example},
};
use rusty_core_types::{PduSessionId, Qfi};

use crate::{Ctx, Event, Gnb, Rate};

const fn in_direction(ambr: Ambr, way: Way) -> u64 {
    match way {
        Way::Uplink => ambr.uplink.get(),
        Way::Downlink => ambr.downlink.get(),
    }
}

impl Gnb {
    /// From now on, it keeps to the rates that the core says.
    pub const fn enforce_rates(&mut self) {
        self.config.enforces_rates = true;
    }

    /// How much of some packets of a flow may pass now. It counts as passed, and the rest as dropped. `None` if it
    /// is nothing.
    pub(crate) fn keep_to_rate(
        &mut self,
        (id, session, flow): (RanUeNgapId, PduSessionId, Qfi),
        way: Way,
        traffic: Example,
        ctx: &mut Ctx<'_>,
    ) -> Option<Amount> {
        let all = traffic.amount;
        if !self.config.enforces_rates {
            return Some(all);
        }
        // A phone that is here as at its second gNB has no connection.
        let Some(connection) = self.connections.of_ran_id(id) else {
            return Some(all);
        };
        let phone = connection.phone;
        let slice = self.sessions.get(id, session).map(|it| it.slice);
        let above = |rate, amount: Amount, ctx: &mut Ctx<'_>| {
            let Some(phone) = phone.filter(|_| amount.packets > 0) else {
                return;
            };
            ctx.emit(|| Event::AboveRate {
                phone,
                session,
                slice,
                way,
                rate,
                amount,
            });
        };
        if let Some((limit, used)) = self.maximum_of(id, session, flow, way) {
            let amount = used.of(way).pass(limit, ctx.now(), traffic);
            above(Rate::Flow(flow), all.minus(amount), ctx);
            return (amount.packets > 0).then_some(amount);
        }
        let of_sessions = self.sessions.of(id);
        let of_sessions = of_sessions.filter_map(|(_, session)| session.ambr);
        let of_sessions = of_sessions.fold(0, |sum: u64, ambr| {
            sum.saturating_add(in_direction(ambr, way))
        });
        let of_phone = connection.limit.map(|limit| in_direction(limit, way));
        let (rate, bits) = match of_phone {
            Some(of_phone) if of_phone < of_sessions => (Rate::Phone, of_phone),
            _ => (Rate::Sessions, of_sessions),
        };
        let limit = RateLimit {
            rate: bits,
            window: WINDOW,
        };
        let used = self.connections.used(id)?;
        let amount = used.of(way).pass(limit, ctx.now(), traffic);
        above(rate, all.minus(amount), ctx);
        (amount.packets > 0).then_some(amount)
    }

    /// The most that a flow with a guaranteed rate may use, and what it used of that. `None` for
    /// others.
    fn maximum_of(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        flow: Qfi,
        way: Way,
    ) -> Option<(RateLimit, &mut BothWays)> {
        let session = self.sessions.get_mut(id, session)?;
        let rates = session.flows.iter().find(|it| it.id == flow)?.rates?;
        let rate = match way {
            Way::Uplink => rates.maximum_uplink,
            Way::Downlink => rates.maximum_downlink,
        };
        let limit = RateLimit {
            rate: rate.get(),
            window: WINDOW,
        };
        let used = &mut session.more.get_or_insert_default().used;
        if !used.contains_key(&flow) {
            used.insert(flow, BothWays::default());
        }
        Some((limit, used.get_mut(&flow)?))
    }
}
