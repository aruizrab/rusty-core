//! What a phone uses of the most that it may use in a slice (UE-Slice-MBR, TS 23.501 §5.7.1.10).

use alloc::vec::Vec;
use core::num::NonZeroU64;

use rusty_core_codec::{
    ngap::RanUeNgapId,
    rate::{BothWays, RateLimit, WINDOW, Way},
    session::{SliceRate, SliceRates},
    traffic::{Amount, Example},
};
use rusty_core_node::Time;
use rusty_core_types::{PduSessionId, Qfi, Snssai, collections::BTreeMap};
use serde::{Deserialize, Serialize};

use crate::{Capacity, rates::in_direction};

/// The phones that have such a rate in a slice.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct InSlices(BTreeMap<RanUeNgapId, Vec<InSlice>>);

/// What a phone may use in one slice, and what it used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InSlice {
    rate: SliceRate,
    /// What all its flows used so far.
    used: BothWays,
    /// What each flow used so far of its guaranteed rate, which it always gets.
    guaranteed: Vec<(PduSessionId, Qfi, BothWays)>,
}

impl InSlices {
    /// From now on, these are the rates of the phone.
    pub(crate) fn set(&mut self, phone: RanUeNgapId, rates: Option<&SliceRates>) {
        let Some(rates) = rates else {
            return self.forget(phone);
        };
        let slices = rates.iter().map(|rate| InSlice {
            rate: *rate,
            used: BothWays::default(),
            guaranteed: Vec::new(),
        });
        self.0.insert(phone, slices.collect());
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn forget(&mut self, phone: RanUeNgapId) {
        self.0.remove(&phone);
    }

    fn all(&self, phone: RanUeNgapId) -> &[InSlice] {
        self.0.get(&phone).map_or(&[], Vec::as_slice)
    }

    /// The rates of a phone, for its next gNB.
    pub(crate) fn rates(&self, phone: RanUeNgapId) -> Option<SliceRates> {
        SliceRates::new(self.all(phone).iter().map(|it| it.rate))
    }

    /// How much there is for the guaranteed rates of a phone in a slice.
    pub(crate) fn capacity(&self, phone: RanUeNgapId, slice: Snssai) -> Option<Capacity> {
        let mut all = self.all(phone).iter();
        let most = all.find(|it| it.rate.slice == slice)?.rate.most;
        // Zero has no value of its own there, but is next to nothing.
        let rate = |way| NonZeroU64::new(in_direction(most, way)).or(Some(NonZeroU64::MIN));
        Some(Capacity {
            downlink: rate(Way::Downlink),
            uplink: rate(Way::Uplink),
        })
    }

    pub(crate) fn get_mut(&mut self, phone: RanUeNgapId, slice: Snssai) -> Option<&mut InSlice> {
        let mut slices = self.0.get_mut(&phone)?.iter_mut();
        slices.find(|it| it.rate.slice == slice)
    }
}

/// What a flow used so far, in a sorted list of them.
fn of_flow(
    all: &mut Vec<(PduSessionId, Qfi, BothWays)>,
    (session, flow): (PduSessionId, Qfi),
) -> Option<&mut BothWays> {
    let place = all.binary_search_by_key(&(session, flow), |it| (it.0, it.1));
    let place = place.unwrap_or_else(|place| {
        all.insert(place, (session, flow, BothWays::default()));
        place
    });
    all.get_mut(place).map(|it| &mut it.2)
}

impl InSlice {
    /// How much of some packets of a flow may pass now, and counts it. A flow always gets its guaranteed rate, in
    /// bits per second, also if the others used everything. Then these wait for longer.
    pub(crate) fn pass(
        &mut self,
        flow: (PduSessionId, Qfi),
        guaranteed: Option<u64>,
        way: Way,
        now: Time,
        traffic: Example,
    ) -> Amount {
        let limit = |rate| RateLimit {
            rate,
            window: WINDOW,
        };
        let most = limit(in_direction(self.rate.most, way));
        let used = self.used.of(way);
        let mut amount = used.allows(most, now, traffic);
        if let Some(rate) = guaranteed
            && let Some(own) = of_flow(&mut self.guaranteed, flow)
        {
            let promised = own.of(way).pass(limit(rate), now, traffic);
            if promised.packets > amount.packets {
                amount = promised;
            }
        }
        if amount.packets > 0 {
            used.add(most, now, traffic, amount);
        }
        amount
    }
}
