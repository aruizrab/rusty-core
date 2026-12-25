//! What the phone sends instead of its permanent identity (TS 33.501 §6.12.2).

use core::{fmt, num::NonZeroU8, time::Duration};

use rusty_core_crypto::{HomeNetworkPublicKey, Profile};
use rusty_core_node::TimerId;
use rusty_core_types::{
    ConcealedMsin, Msin, Plmn, ProtectionScheme, RoutingIndicator, SchemeOutput, Suci, Supi,
};
use serde::{Deserialize, Serialize};

use crate::{Ctx, Timer};

/// How long T3519 runs (TS 24.501 §10.2).
const LIFETIME: Duration = Duration::from_mins(1);

/// What the SIM has to conceal the identity of the phone: the public key of its home
/// network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Unchecked")]
pub struct ConcealmentKey {
    id: NonZeroU8,
    key: HomeNetworkPublicKey,
}

#[derive(Deserialize)]
struct Unchecked {
    id: NonZeroU8,
    key: HomeNetworkPublicKey,
}

impl TryFrom<Unchecked> for ConcealmentKey {
    type Error = ReservedKeyId;

    fn try_from(Unchecked { id, key }: Unchecked) -> Result<Self, Self::Error> {
        Self::new(id, key)
    }
}

/// The number 255 cannot stand for a key of the home network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReservedKeyId;

impl fmt::Display for ReservedKeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("255 is reserved and cannot stand for a key of the home network")
    }
}

impl core::error::Error for ReservedKeyId {}

impl ConcealmentKey {
    /// `id` tells the home network which of its keys this is.
    ///
    /// # Errors
    ///
    /// If `id` is 255, which cannot be sent (TS 24.501 §9.11.3.4).
    pub fn new(id: NonZeroU8, key: HomeNetworkPublicKey) -> Result<Self, ReservedKeyId> {
        if id == NonZeroU8::MAX {
            return Err(ReservedKeyId);
        }
        Ok(Self { id, key })
    }
}

/// The permanent identity of a phone.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Identity {
    network: Plmn,
    msin: Msin,
    /// Without one, the phone uses the null scheme.
    key: Option<ConcealmentKey>,
    /// The last concealed identity, while T3519 runs.
    stored: Option<Stored>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Stored {
    suci: Suci,
    lifetime: TimerId,
}

impl Identity {
    /// `None` if the identity is of another network.
    pub(crate) fn new(supi: Supi, network: Plmn, key: Option<ConcealmentKey>) -> Option<Self> {
        let Supi::Imsi(imsi) = supi else { return None };
        Some(Self {
            network,
            msin: imsi.msin(network)?,
            key,
            stored: None,
        })
    }

    /// The SUCI to send now. It is a new one, unless the phone sent one within the last
    /// minute that has done nothing for it yet (TS 24.501 §5.5.1.2.2, §5.4.3.3 and
    /// §5.5.2.2.1).
    ///
    /// Under the null scheme all are the same (TS 33.501 §C.2), so there is no timer.
    pub(crate) fn suci(&mut self, ctx: &mut Ctx<'_>) -> Suci {
        let Some(ConcealmentKey { id, key }) = &self.key else {
            return self.suci_with(SchemeOutput::Null(self.msin));
        };
        if let Some(stored) = &self.stored {
            return stored.suci.clone();
        }
        let scheme = match key.profile() {
            Profile::A => ProtectionScheme::PROFILE_A,
            Profile::B => ProtectionScheme::PROFILE_B,
        };
        let output = key.conceal(&self.msin.to_packed(), |octets| ctx.fill_random(octets));
        let concealed = ConcealedMsin::new(scheme, *id, output)
            .expect("the output of a profile is never empty");
        let suci = self.suci_with(SchemeOutput::Concealed(concealed));
        self.stored = Some(Stored {
            suci: suci.clone(),
            lifetime: ctx.set_timer(LIFETIME, Timer::SuciLifetime),
        });
        suci
    }

    /// The routing indicator is 0, which means that none is configured
    /// (TS 23.003 §2.2B).
    fn suci_with(&self, output: SchemeOutput) -> Suci {
        let routing_indicator = RoutingIndicator::from_digits([0]).expect("0 is a valid one");
        Suci::new(self.network, routing_indicator, output)
            .expect("an identity is not longer than the one that it came from")
    }

    /// The phone conceals its identity anew the next time.
    pub(crate) fn forget_suci(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(stored) = self.stored.take() {
            ctx.cancel_timer(stored.lifetime);
        }
    }
}
