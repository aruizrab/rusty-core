//! What the charging function (CHF) is asked by the SMF about the money for a data session, with
//! `Nchf_ConvergedCharging` (TS 32.290 §6.2 and TS 32.291 §6.1), and what it tells.
//!
//! All traffic of a session is one rating group here.

use core::time::Duration;

use rusty_core_node::HideKeys;
use rusty_core_types::{Dnn, PduSessionId, Snssai, Supi};
use serde::{Deserialize, Serialize};

use super::{Operation, RecoveryTime, Request, Response, ResponseTo, nsmf::SmContextRef};

/// A message of this service, in either direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// Begins to charge for a session.
    Create(Request<Create>),
    /// Answers [`Message::Create`].
    CreateResponse(ResponseTo<Create>),
    /// Says what was used, and asks for more.
    Update(Request<Update>),
    /// Answers [`Message::Update`].
    UpdateResponse(ResponseTo<Update>),
    /// Says that the session is gone, and what it used in the end.
    Release(Request<Release>),
    /// Answers [`Message::Release`].
    ReleaseResponse(ResponseTo<Release>),
    /// Has the SMF ask again.
    Notify(Request<Notify>),
    /// Answers [`Message::Notify`].
    NotifyResponse(ResponseTo<Notify>),
}

impl HideKeys for Message {
    /// These messages carry no keys.
    fn without_keys(&self) -> Self {
        // Without `..`, so that a new field has to be considered here.
        match self {
            Self::Create(Request {
                id: _,
                operation:
                    Create {
                        supi: _,
                        session: _,
                        slice: _,
                        dnn: _,
                        notify: _,
                        originated: _,
                        recovery_time: _,
                    },
            })
            | Self::CreateResponse(Response {
                id: _,
                result:
                    Ok(Created {
                        reference: _,
                        granted: _,
                    })
                    | Err(_),
            })
            | Self::Update(Request {
                id: _,
                operation:
                    Update {
                        charging: _,
                        used: _,
                    },
            })
            | Self::UpdateResponse(Response {
                id: _,
                result: Ok(_) | Err(_),
            })
            | Self::Release(Request {
                id: _,
                operation:
                    Release {
                        charging: _,
                        used: _,
                    },
            })
            | Self::ReleaseResponse(Response {
                id: _,
                result: Ok(()) | Err(_),
            })
            | Self::Notify(Request {
                id: _,
                operation:
                    Notify {
                        charging: _,
                        context: _,
                    },
            })
            | Self::NotifyResponse(Response {
                id: _,
                result: Ok(()) | Err(_),
            }) => self.clone(),
        }
    }
}

/// Names what the CHF knows about one session, the `{ChargingDataRef}` in its URI (TS 32.291
/// §6.1.3.3.2). The CHF chooses it, and to the SMF it means nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChargingRef {
    /// The phone.
    pub supi: Supi,
    /// Tells its sessions apart, also from those of before.
    pub number: u64,
}

/// How many octets a session used since the last report, a `UsedUnitContainer` (TS 32.291
/// §6.1.6.2.1.10).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsedUnits {
    /// `uplinkVolume`: from the phone.
    pub uplink: u64,
    /// `downlinkVolume`: to the phone.
    pub downlink: u64,
}

impl UsedUnits {
    /// `totalVolume`: both directions together. It stops at the highest number.
    #[must_use]
    pub const fn total(self) -> u64 {
        self.uplink.saturating_add(self.downlink)
    }

    /// Both together.
    #[must_use]
    pub const fn plus(self, other: Self) -> Self {
        Self {
            uplink: self.uplink.saturating_add(other.uplink),
            downlink: self.downlink.saturating_add(other.downlink),
        }
    }
}

/// What a session may use before the SMF asks again, a `MultipleUnitInformation` (TS 32.291
/// §6.1.6.2.1.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Granted {
    /// `grantedUnit`: so much, and no more. The SMF asks again before that is used up.
    Portion {
        /// `totalVolume`: how many octets, in both directions together.
        octets: u64,
        /// `volumeQuotaThreshold`: with so many octets left, the SMF asks for more.
        threshold: u64,
    },
    /// `finalUnitIndication` with the action `TERMINATE` (TS 32.291 §6.1.6.3.7): the same, but there is
    /// no more for now, and nothing passes after that. The data session stays. The SMF asks once it is
    /// used up, and when the CHF says that there may be more.
    Last {
        /// `totalVolume`. With 0, nothing passes at once.
        octets: u64,
    },
    /// `QUOTA_MANAGEMENT_SUSPENDED`: the session goes on without a quota (TS 32.290 §5.4.6).
    Suspended {
        /// `volumeLimit64` of the trigger "Expiry of data volume limit": the SMF says each time when so
        /// many octets were used.
        report_every: u64,
    },
}

/// Begins to charge for a session: `POST /chargingdata` (TS 32.290 §6.2.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Create {
    /// `subscriberIdentifier`: the phone.
    pub supi: Supi,
    /// `pduSessionID`: its session.
    pub session: PduSessionId,
    /// `networkSlicingInfo`: its slice.
    pub slice: Snssai,
    /// `dnnId`: its data network.
    pub dnn: Dnn,
    /// `notifyUri`: how the SMF wants the session to be named in a [`Notify`].
    pub notify: SmContextRef,
    /// `invocationTimeStamp`: when it asked, counted from the start of the run.
    pub originated: Duration,
    /// When the SMF started. The specification has it in the header `3gpp-Sbi-Binding`.
    pub recovery_time: RecoveryTime,
}

impl Operation for Create {
    type Output = Created;
    type Error = Error;
}

/// The answer to a [`Create`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    /// Its name from now on.
    pub reference: ChargingRef,
    /// What the session may use first.
    pub granted: Granted,
}

/// Says what a session used, and asks for more: `POST /chargingdata/{ChargingDataRef}/update`
/// (TS 32.290 §6.2.3).
///
/// [`Request::id`] is its `invocationSequenceNumber`: a copy has the same number (§5.5.2), and a later
/// request a higher one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    /// What this is about.
    pub charging: ChargingRef,
    /// `usedUnitContainer`: since the last report.
    pub used: UsedUnits,
}

impl Operation for Update {
    /// This replaces what is left of the portion before.
    type Output = Granted;
    type Error = Error;
}

/// Says that a session is gone: `POST /chargingdata/{ChargingDataRef}/release` (TS 32.290 §6.2.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// What the CHF can close.
    pub charging: ChargingRef,
    /// `usedUnitContainer`: since the last report.
    pub used: UsedUnits,
}

impl Operation for Release {
    type Output = ();
    type Error = Error;
}

/// Has the SMF say what was used until now, and ask again: `POST {notifyUri}` with the type
/// `REAUTHORIZATION` (TS 32.290 §5.4.1 and §6.2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notify {
    /// What this is about.
    pub charging: ChargingRef,
    /// The name that the SMF gave the session.
    pub context: SmContextRef,
}

impl Operation for Notify {
    type Output = ();
    type Error = Error;
}

/// Why the CHF or, for a [`Notify`], the SMF refuses, from TS 32.291 §6.1.7.3 and TS 29.500 §5.2.7.2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Error {
    /// `USER_UNKNOWN`: nobody charges for this phone.
    UserUnknown,
    /// `CHARGING_FAILED`: the request is older than what the CHF knows.
    ChargingFailed,
    /// `RESOURCE_URI_STRUCTURE_NOT_FOUND`: there is no such charging session, or not any more.
    NotFound,
}
