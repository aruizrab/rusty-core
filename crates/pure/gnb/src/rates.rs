//! Keeps phones to what all their data sessions may use together, each flow with a guaranteed rate to
//! the most that it may use, and all flows in a slice to what the phone may use there (TS 23.501 §5.7.1.8,
//! §5.7.1.10, §5.7.2.5 and §5.7.2.6).

use rusty_core_codec::{
    ngap::RanUeNgapId,
    rate::{BothWays, RateLimit, WINDOW, Way},
    session::{Ambr, FlowRates},
    traffic::{Amount, Example},
};
use rusty_core_types::{PduSessionId, Qfi};

use crate::{Ctx, Event, Gnb, Rate, connections::Connection};

pub(crate) const fn in_direction(ambr: Ambr, way: Way) -> u64 {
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
        let now = ctx.now();
        let is_kept = (self.not_kept.iter()).all(|(place, _)| *place != (id, session, flow));
        let own = self.maximum_of(id, session, flow, way);
        let guaranteed = own.as_ref().map(|(rates, ..)| match way {
            Way::Uplink => rates.guaranteed_uplink.get(),
            Way::Downlink => rates.guaranteed_downlink.get(),
        });
        let (mut rate, limit, mut amount) = if let Some((_, limit, used)) = own {
            let amount = used.of(way).allows(limit, now, traffic);
            (Rate::Flow(flow), limit, amount)
        } else {
            let (rate, limit) = self.of_ordinary_flows(&connection, way);
            let used = self.connections.used(id)?;
            (rate, limit, used.of(way).allows(limit, now, traffic))
        };
        // What does not pass one of them counts for none.
        let in_slice = slice.and_then(|slice| self.connections.in_slices.get_mut(id, slice));
        if let Some(in_slice) = in_slice {
            let rest = Example { amount, ..traffic };
            let less = in_slice.pass(
                (session, flow),
                guaranteed.filter(|_| is_kept),
                way,
                now,
                rest,
            );
            if less.packets < amount.packets {
                (rate, amount) = (Rate::Slice, less);
            }
        }
        above(rate, all.minus(amount), ctx);
        if amount.packets == 0 {
            return None;
        }
        let used = if guaranteed.is_some() {
            let (_, more) = self.sessions.more_flows(id, session)?;
            more.as_mut()?.used.get_mut(&flow)?
        } else {
            self.connections.used(id)?
        };
        used.of(way).add(limit, now, traffic, amount);
        Some(amount)
    }

    /// The most that all flows of a phone without a guaranteed rate may use together, and what it comes from.
    fn of_ordinary_flows(&self, connection: &Connection, way: Way) -> (Rate, RateLimit) {
        let of_sessions = self.sessions.of(connection.ran_id);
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
        (rate, limit)
    }

    /// The rates of a flow with a guaranteed one, the most that it may use, and what it used of that. `None` for
    /// others.
    fn maximum_of(
        &mut self,
        id: RanUeNgapId,
        session: PduSessionId,
        flow: Qfi,
        way: Way,
    ) -> Option<(FlowRates, RateLimit, &mut BothWays)> {
        let (flows, more) = self.sessions.more_flows(id, session)?;
        let rates = flows.iter().find(|it| it.id == flow)?.rates?;
        let rate = match way {
            Way::Uplink => rates.maximum_uplink,
            Way::Downlink => rates.maximum_downlink,
        };
        let limit = RateLimit {
            rate: rate.get(),
            window: WINDOW,
        };
        let used = &mut more.get_or_insert_default().used;
        if !used.contains_key(&flow) {
            used.insert(flow, BothWays::default());
        }
        Some((rates, limit, used.get_mut(&flow)?))
    }
}
