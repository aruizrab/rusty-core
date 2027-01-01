//! The information elements of the messages (TS 24.501 §9.11).

use alloc::vec::Vec;
use core::{fmt, time::Duration};

use rusty_core_types::{Guti, Imei, Imeisv, Snssai, Suci};
use serde::{Deserialize, Serialize};

/// Who a phone says it is (TS 24.501 §9.11.3.4).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MobileIdentity {
    /// Its permanent identity, concealed.
    Suci(Suci),
    /// The temporary identity that an AMF gave it.
    Guti(Guti),
    /// The identity of its device, IMEI. Only an Identity Response carries it here.
    Imei(Imei),
    /// The identity of its device with the version of its software, IMEISV. Only an Identity
    /// Response carries it here.
    Imeisv(Imeisv),
}

/// A slice that the network refused to a phone (TS 24.501 §9.11.3.46).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RefusedSlice {
    /// The slice.
    pub slice: Snssai,
    /// Why.
    pub reason: SliceRefusal,
}

/// Why a phone may not use a slice, which also says for how long (TS 24.501 §9.11.3.46 and §9.11.3.75).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SliceRefusal {
    /// It is not available to the phone in the whole network.
    NotInNetwork,
    /// It is not available where the phone is registered.
    NotInArea,
    /// The phone failed the authentication for this slice.
    NotAuthenticated,
    /// It has as many phones as it may have. Only an extended list can say so.
    TooManyPhones {
        /// How long to wait before the phone asks for it again. If this is absent, the phone chooses.
        back_off: Option<Timer>,
    },
}

/// The kind of identity that the network asks for (TS 24.501 §9.11.3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IdentityType {
    /// SUCI.
    Suci,
    /// 5G-GUTI.
    Guti,
    /// IMEI.
    Imei,
    /// 5G-S-TMSI.
    STmsi,
    /// IMEISV.
    Imeisv,
    /// MAC address.
    MacAddress,
    /// EUI-64.
    Eui64,
}

/// Names a set of keys that a phone and the network share, ngKSI
/// (TS 24.501 §9.11.3.32).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeySet {
    pub(super) id: u8,
    pub(super) mapped: bool,
}

impl KeySet {
    /// The set number `id`, from 0 to 6, that a 5G authentication made. 7 means
    /// that there is none, which is `None` here.
    #[must_use]
    pub const fn native(id: u8) -> Option<Self> {
        Self::new(id, false)
    }

    pub(super) const fn new(id: u8, mapped: bool) -> Option<Self> {
        if id > 6 {
            return None;
        }
        Some(Self { id, mapped })
    }

    /// The number, from 0 to 6.
    #[must_use]
    pub const fn id(self) -> u8 {
        self.id
    }

    /// Whether the keys were derived from those of a 4G network.
    #[must_use]
    pub const fn is_mapped(self) -> bool {
        self.mapped
    }
}

/// What a phone registers for (TS 24.501 §9.11.3.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum RegistrationKind {
    /// It was not registered.
    Initial,
    /// It moved, or something about it changed.
    MobilityUpdate,
    /// It is still there.
    PeriodicUpdate,
    /// It needs emergency services.
    Emergency,
    /// It wants to be set up for a private network.
    SnpnOnboarding,
    /// It moved, and roams because its network has a disaster.
    DisasterRoamingUpdate,
    /// It was not registered, and roams because its network has a disaster.
    DisasterRoamingInitial,
}

/// What a phone without a connection wants from the network (TS 24.501 §9.11.3.50).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum ServiceType {
    /// It has a message to send.
    Signalling,
    /// It has user data to send.
    Data,
    /// The network called it.
    MobileTerminated,
    /// It needs emergency services.
    Emergency,
    /// It needs emergency services that only another kind of network has.
    EmergencyFallback,
    /// It has priority over others.
    HighPriority,
    /// It has a message to send that it may send where others may not.
    ElevatedSignalling,
}

/// Which access a phone is registered on (TS 24.501 §9.11.3.6), or leaves
/// (§9.11.3.20).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AccessType {
    /// 3GPP access, such as NR.
    ThreeGpp,
    /// Non-3GPP access, such as Wi-Fi.
    NonThreeGpp,
    /// Both.
    Both,
}

/// An algorithm that protects NAS messages (TS 24.501 §9.11.3.34).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Algorithm {
    /// NEA0 or NIA0, which protects nothing.
    Null = 0,
    /// 128-NEA1 or 128-NIA1.
    Snow3g = 1,
    /// 128-NEA2 or 128-NIA2.
    Aes = 2,
    /// 128-NEA3 or 128-NIA3.
    Zuc = 3,
    /// 5G-EA4 or 5G-IA4. Release 17 numbers this one and the next, but does not
    /// say what they are. A phone refuses a Security Mode Command that has one.
    Number4 = 4,
    /// 5G-EA5 or 5G-IA5.
    Number5 = 5,
    /// 5G-EA6 or 5G-IA6.
    Number6 = 6,
    /// 5G-EA7 or 5G-IA7.
    Number7 = 7,
}

impl Algorithm {
    /// Every algorithm, in the order of the numbers.
    pub const ALL: [Self; 8] = [
        Self::Null,
        Self::Snow3g,
        Self::Aes,
        Self::Zuc,
        Self::Number4,
        Self::Number5,
        Self::Number6,
        Self::Number7,
    ];

    pub(super) fn from_number(number: u8) -> Option<Self> {
        Self::ALL.get(usize::from(number)).copied()
    }
}

/// The security algorithms that a phone supports (TS 24.501 §9.11.3.54).
///
/// The highest bit of each octet stands for algorithm 0, such as NEA0, the next
/// one for algorithm 1, and so on.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UeSecurityCapability {
    /// Ciphering on NR and of NAS.
    pub nr_encryption: u8,
    /// Integrity on NR and of NAS.
    pub nr_integrity: u8,
    /// Octets 5 to 10 as they arrived. The network has to send them back even
    /// where they are spare.
    pub(super) rest: Vec<u8>,
}

impl UeSecurityCapability {
    /// The capabilities of a phone without E-UTRA.
    #[must_use]
    pub const fn nr(encryption: u8, integrity: u8) -> Self {
        Self {
            nr_encryption: encryption,
            nr_integrity: integrity,
            rest: Vec::new(),
        }
    }

    /// The same capabilities, with those on E-UTRA.
    #[must_use]
    pub fn with_eutra(mut self, encryption: u8, integrity: u8) -> Self {
        self.rest = [encryption, integrity].to_vec();
        self
    }

    /// Ciphering on E-UTRA, 0 if the phone has none.
    #[must_use]
    pub fn eutra_encryption(&self) -> u8 {
        self.rest.first().copied().unwrap_or(0)
    }

    /// Integrity on E-UTRA, 0 if the phone has none.
    #[must_use]
    pub fn eutra_integrity(&self) -> u8 {
        self.rest.get(1).copied().unwrap_or(0)
    }

    /// Whether the phone supports an algorithm for ciphering NAS messages.
    #[must_use]
    pub const fn supports_encryption(&self, algorithm: Algorithm) -> bool {
        self.nr_encryption & (0x80 >> algorithm as u8) != 0
    }

    /// Whether the phone supports an algorithm for the integrity of NAS messages.
    #[must_use]
    pub const fn supports_integrity(&self, algorithm: Algorithm) -> bool {
        self.nr_integrity & (0x80 >> algorithm as u8) != 0
    }
}

/// How long a timer runs.
///
/// The network can only send some lengths, which are multiples of 2 seconds up to
/// 62, of 30 seconds up to 930, of a minute up to 31 and so on
/// (TS 24.008 §10.5.7.4a).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Timer {
    /// It never expires.
    Deactivated,
    /// It runs for this many seconds. Only a time to wait can be 0.
    Seconds(u64),
}

impl Timer {
    /// The seconds that a phone can be told to wait before it asks for a data session again, from half of this on, each
    /// once (T3396, TS 24.008 table 10.5.163a).
    pub fn waits(most: Duration) -> impl Iterator<Item = u64> {
        let two_seconds = (1..=31).map(|count| count * 2);
        let half_minutes = (3..=31).map(|count| count * 30);
        let minutes = (16..=31).map(|count| count * 60);
        let ten_minutes = (4..=31).map(|count| count * 600);
        let hours = (6..=31).map(|count| count * 3600);
        let short = two_seconds.chain(half_minutes).chain(minutes);
        let all = short.chain(ten_minutes).chain(hours);
        all.filter(move |&seconds| {
            let time = Duration::from_secs(seconds);
            time <= most && time * 2 >= most
        })
    }

    /// Whether the network can tell a phone to update its registration this often.
    #[must_use]
    pub fn fits_periodic_updates(self) -> bool {
        super::convert::timer_to_wire(self).is_ok()
    }
}

/// What a phone wants with the session of a message that it sends
/// (TS 24.501 §9.11.3.47).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RequestType {
    /// A new session.
    Initial,
    /// To move a session here from another access or from 4G.
    Existing,
    /// A new session for an emergency.
    InitialEmergency,
    /// To move a session for an emergency.
    ExistingEmergency,
    /// To change a session.
    Modification,
    /// A session over several accesses at once.
    MultiAccess,
}

/// A whole NAS message inside another one, of 1 to 65,535 octets
/// (TS 24.501 §9.11.3.33, §9.11.3.39).
///
/// `Debug` shows only the length, because nothing here knows what the octets hold.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NasContainer(pub Vec<u8>);

impl fmt::Debug for NasContainer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NasContainer({} octets)", self.0.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phones_wait_from_half_to_all_of_it() {
        let told = |most: u64| -> Vec<u64> { Timer::waits(Duration::from_secs(most)).collect() };
        assert_eq!(told(1), [0; 0]);
        assert_eq!(told(2), [2]);
        assert_eq!(told(10), [6, 8, 10]);
        assert_eq!(told(150), [90, 120, 150]);
        let usual = told(1800);
        assert_eq!((usual.first(), usual.last()), (Some(&900), Some(&1800)));
        for most in 2..=31 * 3600 {
            let told = told(most);
            assert!(!told.is_empty(), "{most}");
            assert!(
                told.is_sorted_by(|one, next| one < next),
                "{most}: {told:?}"
            );
        }
    }
}
