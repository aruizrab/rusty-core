//! Keeps phones to what all their data sessions may use together (TS 23.501 §5.7.1.8 and §5.7.2.6).

use rusty_core_codec::{
    ngap::RanUeNgapId,
    rate::{RateLimit, WINDOW, Way},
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
        if !self.config.enforces_rates || self.is_guaranteed(id, session, flow) {
            return Some(all);
        }
        // A phone that is here as at its second gNB has no connection.
        let Some(connection) = self.connections.of_ran_id(id) else {
            return Some(all);
        };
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
        let rest = all.minus(amount);
        if rest.packets > 0
            && let Some(phone) = connection.phone
        {
            let slice = self.sessions.get(id, session).map(|session| session.slice);
            ctx.emit(|| Event::AboveRate {
                phone,
                session,
                slice,
                way,
                rate,
                amount: rest,
            });
        }
        (amount.packets > 0).then_some(amount)
    }

    /// Whether a flow has a guaranteed rate, so that these limits are not about it.
    fn is_guaranteed(&self, id: RanUeNgapId, session: PduSessionId, flow: Qfi) -> bool {
        let session = self.sessions.get(id, session);
        let mut flows = session.into_iter().flat_map(|session| &session.flows);
        flows.any(|it| it.id == flow && it.rates.is_some())
    }
}
