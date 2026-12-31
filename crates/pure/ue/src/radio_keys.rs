//! The keys that a moving phone shares with its gNBs (TS 33.501 §6.9.2).
//!
//! The radio is not encrypted, so only a phone that moves needs them: it proves to each new gNB
//! that it is the one that was expected. It works them out by itself, from its key for the core and
//! from what the command to go to that gNB says.

use rusty_core_codec::ngap::ChainingCount;
use rusty_core_crypto::{
    NasCount, TargetCell,
    key::{KAmf, KGnb, NextHop, exposed},
};
use serde::{Deserialize, Serialize};

/// The keys of a phone, as far as they matter to its gNBs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RadioKeys {
    /// What the next connection starts from, or a gNB that says so.
    latest: Start,
    /// What the gNB of the phone uses. `None` if that is what `latest` gives, so that a connection
    /// that never moves costs nothing.
    chain: Option<Chain>,
}

/// From this, the phone and the AMF make the first key for a gNB (TS 33.501 §6.8.1.2.2).
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Start {
    #[serde(with = "exposed")]
    k_amf: KAmf,
    /// The count of the message that started the connection, or that took the key into use.
    count: u32,
}

impl Start {
    fn key(&self) -> KGnb {
        KGnb::derive(&self.k_amf, self.count)
    }
}

/// The keys that follow from each other (TS 33.501 §6.9.2.1.1).
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Chain {
    start: Start,
    /// The key that the phone and its gNB have now.
    #[serde(with = "exposed")]
    key: KGnb,
    /// How many next hops the phone made for it, modulo 8.
    count: ChainingCount,
    hop: Option<Hop>,
}

/// The last next hop that the phone made.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Hop(#[serde(with = "exposed")] NextHop);

impl Chain {
    fn new(start: Start) -> Self {
        Self {
            key: start.key(),
            start,
            count: ChainingCount::default(),
            hop: None,
        }
    }

    /// Makes the key for the gNB of a cell (TS 33.501 §6.9.2.3.4). It comes from the next hop with
    /// this count, or from the present key if that has the same one.
    fn move_to(&mut self, cell: TargetCell, count: ChainingCount) {
        let k_amf = &self.start.k_amf;
        let is_same = self.count == count;
        while self.count != count {
            let next = match &self.hop {
                Some(Hop(last)) => last.next(k_amf),
                None => NextHop::first(k_amf, &self.start.key()),
            };
            self.count = self.count.next();
            self.hop = Some(Hop(next));
        }
        self.key = match &self.hop {
            Some(Hop(hop)) if !is_same => hop.for_target(cell),
            _ => self.key.for_target(cell),
        };
    }
}

impl RadioKeys {
    /// The phone has another key for the core, or the same one after another Security Mode Command.
    /// Its last message had this count. A gNB that serves it already goes on with the old one until
    /// it says otherwise (TS 33.501 §6.9.2.3.4).
    pub(crate) fn change(
        keys: &mut Option<Self>,
        k_amf: Option<KAmf>,
        count: NasCount,
        is_served: bool,
    ) {
        let old = keys.take();
        let Some(k_amf) = k_amf.or_else(|| Some(old.as_ref()?.latest.k_amf.clone())) else {
            return;
        };
        let chain = old.filter(|_| is_served);
        let chain = chain.map(|old| old.chain.unwrap_or_else(|| Chain::new(old.latest)));
        let count = count.into();
        *keys = Some(Self {
            latest: Start { k_amf, count },
            chain,
        });
    }

    /// The phone connects with a message that has this count.
    pub(crate) fn connect(&mut self, count: NasCount) {
        self.latest.count = count.into();
        self.chain = None;
    }

    /// The key for a second gNB, which comes from that of the first one (TS 33.501 §6.10.3.1).
    pub(crate) fn for_second_gnb(&self, counter: u16) -> KGnb {
        self.present().for_second_gnb(counter)
    }

    /// The key that the phone and its gNB have now.
    pub(crate) fn present(&self) -> KGnb {
        let chain = self.chain.as_ref();
        chain.map_or_else(|| self.latest.key(), |chain| chain.key.clone())
    }

    /// The key for the gNB of a cell, to which the phone goes. A gNB can also say it for its own
    /// cell. With `is_new`, it comes from the latest key for the core.
    pub(crate) fn move_to(
        &mut self,
        cell: TargetCell,
        count: ChainingCount,
        is_new: bool,
    ) -> &KGnb {
        let chain = self.chain.take().filter(|_| !is_new);
        let mut chain = chain.unwrap_or_else(|| Chain::new(self.latest.clone()));
        chain.move_to(cell, count);
        &self.chain.insert(chain).key
    }
}
