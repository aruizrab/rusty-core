//! Elements with a value of their own (TS 29.244 §8.2).

mod endpoints;
mod traffic;
mod usage;

use alloc::{borrow::ToOwned, vec::Vec};
use core::time::Duration;

use serde::{Deserialize, Serialize};

pub use self::{endpoints::*, traffic::*, usage::*};
use super::{
    EncodeError,
    element::{Element, Fault, Notes},
};

/// Reads the first octets, and notes if there are more than a value has.
fn first<const N: usize>(octets: &[u8], notes: &mut Notes) -> Result<[u8; N], Fault> {
    let (value, later) = octets.split_first_chunk().ok_or(Fault::Value)?;
    if !later.is_empty() {
        notes.incomplete();
    }
    Ok(*value)
}

/// Numbers that fill their octets.
macro_rules! numbers {
    ($($type:ty,)*) => {$(
        impl Element for $type {
            fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
                first(octets, notes).map(Self::from_be_bytes)
            }

            fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
                to.extend(self.to_be_bytes());
                Ok(())
            }
        }
    )*};
}

numbers! { u8, u16, u32, }

/// Numbers with a meaning.
macro_rules! named_numbers {
    ($($(#[$doc:meta])* $name:ident($type:ty);)*) => {$(
        $(#[$doc])*
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        pub struct $name(pub $type);

        impl Element for $name {
            fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
                Element::read(octets, notes).map(Self)
            }

            fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
                self.0.write(to)
            }
        }
    )*};
}

named_numbers! {
    /// Number of a packet detection rule in its session (TS 29.244 §8.2.36).
    PdrId(u16);
    /// Number of a forwarding action rule in its session (TS 29.244 §8.2.74). The
    /// highest bit marks a rule that is predefined in the user plane function.
    FarId(u32);
    /// Number of a rule for quality of service in its session (TS 29.244 §8.2.75). The
    /// highest bit marks a predefined rule.
    QerId(u32);
    /// Number of a usage reporting rule in its session (TS 29.244 §8.2.54). The highest
    /// bit marks a predefined rule.
    UrrId(u32);
    /// Number of a buffering action rule in its session (TS 29.244 §8.2.57).
    BarId(u8);
    /// A moment in seconds since 1900, as in NTP (IETF RFC 5905 §6). The number starts
    /// again at 0 in 2036.
    Timestamp(u32);
}

impl Timestamp {
    /// The moment that is this many seconds after the start of 1970, without leap
    /// seconds.
    #[must_use]
    pub const fn from_unix(seconds: u64) -> Self {
        // The seconds from 1900 to 1970 (IETF RFC 5905, figure 4).
        #[expect(clippy::cast_possible_truncation, reason = "eras are meant to be lost")]
        Self(seconds.wrapping_add(2_208_988_800) as u32)
    }

    /// The moment this much later, in whole seconds.
    #[must_use]
    pub const fn after(self, time: Duration) -> Self {
        #[expect(clippy::cast_possible_truncation, reason = "eras are meant to be lost")]
        Self(self.0.wrapping_add(time.as_secs() as u32))
    }

    /// Whether this moment is later than the other one, if less than 68 years lie
    /// between them. So the start of a new era does not matter.
    #[must_use]
    pub const fn is_after(self, other: Self) -> bool {
        let ahead = self.0.wrapping_sub(other.0);
        ahead != 0 && ahead < 1 << 31
    }
}

/// Text or octets that the two functions have agreed on.
macro_rules! names {
    ($($(#[$doc:meta])* $name:ident;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub struct $name(pub Vec<u8>);

        impl Element for $name {
            fn read(octets: &[u8], _: &mut Notes) -> Result<Self, Fault> {
                Ok(Self(octets.to_owned()))
            }

            fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
                // An element without octets says as much as none.
                if self.0.is_empty() {
                    return Err(EncodeError::Invalid("value"));
                }
                to.extend(&self.0);
                Ok(())
            }
        }
    )*};
}

names! {
    /// A network that the user plane function is connected to (TS 29.244 §8.2.4).
    ///
    /// Compare the octets. The standard allows a domain name in its encoded form or
    /// text, and cores in the field send both.
    NetworkInstance;
    /// An application whose traffic the user plane function can detect
    /// (TS 29.244 §8.2.6).
    ApplicationId;
    /// Rules that are predefined in the user plane function (TS 29.244 §8.2.72).
    PredefinedRules;
}

/// Values that have a number in some bits of one octet.
macro_rules! choices {
    ($(
        $(#[$doc:meta])*
        $name:ident & $mask:literal {
            $($(#[$choice_doc:meta])* $choice:ident = $code:literal,)*
        }
    )*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$choice_doc])* $choice = $code,)*
        }

        impl $name {
            /// Every value.
            pub const ALL: &[Self] = &[$(Self::$choice,)*];
        }

        impl Element for $name {
            fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
                let [octet] = first(octets, notes)?;
                if octet & !$mask != 0 {
                    notes.incomplete();
                }
                match octet & $mask {
                    $($code => Ok(Self::$choice),)*
                    _ => Err(Fault::Value),
                }
            }

            fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
                to.push(*self as u8);
                Ok(())
            }
        }
    )*};
}

choices! {
    /// Where packets come from (TS 29.244 §8.2.2).
    SourceInterface & 0x0F {
        /// The side of the phone.
        Access = 0,
        /// The side of the data network, or another user plane function there.
        Core = 1,
        /// A local network of the operator (N6-LAN).
        N6Lan = 2,
        /// The control plane function.
        CpFunction = 3,
        /// A virtual network inside the core.
        VnInternal = 4,
    }

    /// Where packets go to (TS 29.244 §8.2.24). A local network of the operator needs
    /// forwarding policies, which are not supported.
    DestinationInterface & 0x0F {
        /// The side of the phone.
        Access = 0,
        /// The side of the data network, or another user plane function there.
        Core = 1,
        /// The control plane function.
        CpFunction = 3,
        /// The function for lawful interception.
        LiFunction = 4,
        /// A virtual network inside the core.
        VnInternal = 5,
    }

    /// Which outer headers to take away from a packet (TS 29.244 §8.2.64).
    OuterHeaderRemoval & 0xFF {
        /// A tunnel over IPv4.
        GtpUdpIpv4 = 0,
        /// A tunnel over IPv6.
        GtpUdpIpv6 = 1,
        /// UDP and IPv4.
        UdpIpv4 = 2,
        /// UDP and IPv6.
        UdpIpv6 = 3,
        /// IPv4.
        Ipv4 = 4,
        /// IPv6.
        Ipv6 = 5,
        /// A tunnel over either version of IP.
        GtpUdpIp = 6,
        /// One VLAN tag.
        VlanTag = 7,
        /// Two VLAN tags.
        VlanTags = 8,
    }

    /// Kind of a data session (TS 29.244 §8.2.79).
    PdnType & 0x07 {
        /// IPv4.
        Ipv4 = 1,
        /// IPv6.
        Ipv6 = 2,
        /// Both versions of IP.
        Ipv4v6 = 3,
        /// Data without a structure.
        NonIp = 4,
        /// Ethernet.
        Ethernet = 5,
    }
}

/// The rule that could not be stored or applied (TS 29.244 §8.2.80).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FailedRuleId {
    /// A packet detection rule.
    Pdr(PdrId),
    /// A forwarding action rule.
    Far(FarId),
    /// A rule for quality of service.
    Qer(QerId),
    /// A usage reporting rule.
    Urr(UrrId),
    /// A buffering action rule.
    Bar(BarId),
}

impl Element for FailedRuleId {
    fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
        let (kind, id) = octets.split_first().ok_or(Fault::Value)?;
        if kind & 0xE0 != 0 {
            notes.incomplete();
        }
        Ok(match kind & 0x1F {
            0 => Self::Pdr(Element::read(id, notes)?),
            2 => Self::Qer(Element::read(id, notes)?),
            3 => Self::Urr(Element::read(id, notes)?),
            4 => Self::Bar(Element::read(id, notes)?),
            1 => Self::Far(Element::read(id, notes)?),
            // Rules for access through several networks (MAR) and for reports on a session
            // (SRR), which we do not have.
            5 | 6 => return Err(Fault::Value),
            // A receiver reads the types for future use as type 1.
            _ => {
                notes.incomplete();
                Self::Far(Element::read(id, notes)?)
            }
        })
    }

    fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
        let kind = match self {
            Self::Pdr(_) => 0,
            Self::Far(_) => 1,
            Self::Qer(_) => 2,
            Self::Urr(_) => 3,
            Self::Bar(_) => 4,
        };
        to.push(kind);
        match self {
            Self::Pdr(id) => id.write(to),
            Self::Far(id) => id.write(to),
            Self::Qer(id) => id.write(to),
            Self::Urr(id) => id.write(to),
            Self::Bar(id) => id.write(to),
        }
    }
}
