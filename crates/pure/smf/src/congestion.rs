//! What the SMF does while it gets more messages than it can handle (TS 23.501 §5.19.6 and §5.19.7.3).
//!
//! It refuses new data sessions, and tells phones for how long they may not ask for one in that data network again
//! (T3396). What is open stays open and can change, so that what has begun comes to an end.
//!
//! It does the same with a share of the new sessions if the UDM, the PCF, the NSACF or a UPF has too much to do and says so (TS
//! 29.500 §6.4.3.5.2, TS 29.244 §6.2.4). Then it fails them as if the other function had refused them.

use core::{iter, time::Duration};

use rusty_core_codec::{
    nas::{
        Timer as BackOff,
        sm::{EstablishmentReject, SmCause},
    },
    sbi::nsmf::{self, SmContextRef},
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{Gather as _, Snssai, collections::BTreeSet};

use crate::{Smf, policy::Refusal};

/// The most that phones wait, unless the configuration names another value. Our choice: the same as for what the AMF
/// refuses.
pub const BACK_OFF: Duration = Duration::from_mins(30);

impl Smf {
    /// How to refuse a new session, if the SMF or one that it has to ask has too much to do.
    pub(crate) fn congestion(&self, slice: Snssai, ctx: &mut Ctx<'_, Self>) -> Option<Refusal> {
        let most = self.config.back_off?;
        let asked = iter::once(self.config.udm).chain(self.config.pcf);
        let nsacf = self.config.nsacf.as_ref();
        let nsacf = nsacf.filter(|choice| choice.slices.contains(&slice));
        let asked = asked.chain(nsacf.map(|choice| choice.nsacf));
        if !self.is_overloaded && !self.holds_back(asked, ctx) {
            return None;
        }
        Some(Self::congested(most, ctx))
    }

    /// The UPFs that do not get a new session now, because they have too much to do. Another one can take it, because
    /// the SMF considers their load (TS 23.501 §6.3.3.3). Chance decides once for all of them. So if each asks for half
    /// as many, no UPF takes half of the sessions, however many UPFs there are.
    pub(crate) fn full_upfs(&self, id: SmContextRef, ctx: &mut Ctx<'_, Self>) -> BTreeSet<NodeId> {
        // Sessions with priority are the last to be held back (TS 29.244 §6.2.4.5.1). Here they never are.
        if self.config.back_off.is_none() || self.data_sessions.has_priority(id) {
            return BTreeSet::new();
        }
        let now = ctx.now();
        let upfs = self.config.upfs.iter().copied();
        // Without that, nothing may change, also not what chance decides elsewhere.
        if self.peers.highest(upfs.clone(), now) == 0 {
            return BTreeSet::new();
        }
        let chance = ctx.random_below(100);
        upfs.filter(|&upf| chance < u64::from(self.peers.highest([upf], now)))
            .gather()
    }

    /// How to refuse a new session that no UPF takes, because all have too much to do.
    pub(crate) fn no_upf_takes_it(&self, ctx: &mut Ctx<'_, Self>) -> Refusal {
        Self::congested(self.config.back_off.unwrap_or(BACK_OFF), ctx)
    }

    /// Whether not to ask these for something new now.
    fn holds_back(&self, asked: impl IntoIterator<Item = NodeId>, ctx: &mut Ctx<'_, Self>) -> bool {
        let now = ctx.now();
        let reduction = self.peers.highest(asked, now);
        reduction > 0 && ctx.random_below(100) < u64::from(reduction)
    }

    fn congested(most: Duration, ctx: &mut Ctx<'_, Self>) -> Refusal {
        // Phones that are told the same would all come back together.
        let count = u64::try_from(BackOff::waits(most).count()).unwrap_or(u64::MAX);
        let chosen = usize::try_from(ctx.random_below(count.max(1))).unwrap_or_default();
        let reject = EstablishmentReject {
            back_off: BackOff::waits(most).nth(chosen).map(BackOff::Seconds),
            ..EstablishmentReject::new(SmCause::InsufficientResources)
        };
        let error = nsmf::Error::DnnCongestion;
        Refusal { error, reject }
    }
}
