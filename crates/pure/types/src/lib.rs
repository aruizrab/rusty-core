//! Identifiers that several crates share, maps and sets in [`collections`], and [`Random`]
//! numbers that everybody draws alike.
//!
//! Each identifier has its own type, so the compiler rejects a mix-up, and a
//! value that exists is valid. Text goes in through [`FromStr`] and comes out
//! through [`Display`], in the form that 3GPP defines where there is one:
//!
//! | Type | Text | Form from |
//! |---|---|---|
//! | [`Plmn`] | `999-70` | TS 29.571 §5.4 |
//! | [`ServingNetworkName`] | `5G:mnc070.mcc999.3gppnetwork.org` | TS 24.501 §9.12.1 |
//! | [`Supi`] | `imsi-999700000000001` | TS 29.571 §5.3 |
//! | [`Suci`] | `suci-0-999-70-0-0-0-0000000001` | TS 29.571 §5.3 |
//! | [`AmfId`] | `010041` | TS 29.571 §5.3 |
//! | [`AmfSet`] | `999-70-01-001` | TS 29.531 §6.1.6.2.2 |
//! | [`Guami`] | `999-70-010041` | this crate |
//! | [`Guti`] | `5g-guti-9997001004100000001` | TS 29.518 §A.2 |
//! | [`STmsi`] | `004100000001` | this crate |
//! | [`Tac`] | `000001` | TS 29.571 §5.4 |
//! | [`Tai`] | `999-70-000001` | this crate |
//! | [`Snssai`] | `1` or `1-0000FF` | TS 29.571 §5.4 |
//! | [`PduSessionId`] | `5` | this crate |
//! | [`GnbId`] | `000001/24` | this crate |
//! | [`Teid`] | `0000002A` | this crate |
//! | [`Qfi`] | `9` | this crate |
//! | [`Dnn`] | `internet` | TS 23.003 §9A |
//!
//! Hexadecimal digits are read in either case and written in upper case.
//!
//! Serde uses the same text, except that a [`PduSessionId`] and a [`Qfi`] are
//! numbers. The structures that service-based interfaces use, and the byte layouts of
//! NAS and NGAP, belong to the codecs.
//!
//! # Privacy
//!
//! [`Debug`](core::fmt::Debug) hides the subscriber in a [`Supi`], [`Imsi`],
//! [`Msin`] and in a [`Suci`] that uses the null scheme, and the errors of
//! this crate never repeat their input. [`Display`] and Serde write the full value,
//! because messages and snapshots need it. Do not use them for logs.
//!
//! Do not log the errors of a file format as they are either. Some add an excerpt of
//! the file, and a type that contains ours can quote a value it did not expect.
//!
//! [`FromStr`]: core::str::FromStr
//! [`Display`]: core::fmt::Display

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod amf;
mod area;
pub mod collections;
mod device;
mod digits;
mod error;
mod gather;
mod network_name;
mod plmn;
mod random;
mod session;
mod slice;
mod subscriber;
#[cfg(test)]
mod tests;
mod text;
mod user_plane;

pub use amf::{AmfId, AmfSet, Guami, Guti, STmsi, Tmsi};
pub use area::{GnbId, Tac, Tai};
/// Another name for [`BTreeMap`](collections::BTreeMap), which needs little memory for few entries. This was a map of its
/// own for them.
pub use collections::BTreeMap as SmallMap;
pub use device::{Imei, Imeisv};
pub use error::InvalidIdentifier;
pub use gather::Gather;
pub use network_name::ServingNetworkName;
pub use plmn::{Mcc, Mnc, Plmn};
pub use random::{Random, below, mix, normal, unit};
pub use session::PduSessionId;
pub use slice::{Sd, Snssai};
pub use subscriber::{
    ConcealedMsin, Imsi, Msin, ProtectionScheme, RoutingIndicator, SchemeOutput, Suci, Supi,
};
pub use user_plane::{Dnn, Qfi, Teid};
