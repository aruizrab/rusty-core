use core::{fmt, str::FromStr};

use crate::{
    InvalidIdentifier, Mcc, Mnc, Plmn,
    text::{hex, serde_as_text},
};

/// Identity of an AMF within its network: region, set and pointer
/// (TS 23.003 §2.10.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AmfId {
    region: u8,
    set: u16,
    pointer: u8,
}

impl AmfId {
    /// Creates an identity from a region of 8 bits, a set of 10 and a pointer of 6.
    ///
    /// # Errors
    ///
    /// If the set or the pointer has more bits than that.
    pub const fn new(region: u8, set: u16, pointer: u8) -> Result<Self, InvalidIdentifier> {
        if set >= 1 << 10 || pointer >= 1 << 6 {
            return Err(InvalidIdentifier::new(
                "AMF identifier",
                "a set below 1024 and a pointer below 64",
            ));
        }
        Ok(Self {
            region,
            set,
            pointer,
        })
    }

    /// The region.
    #[must_use]
    pub const fn region(self) -> u8 {
        self.region
    }

    /// The set within the region.
    #[must_use]
    pub const fn set(self) -> u16 {
        self.set
    }

    /// The pointer within the set.
    #[must_use]
    pub const fn pointer(self) -> u8 {
        self.pointer
    }
}

impl FromStr for AmfId {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let [_, region, high, low] = hex(text, 6)?.to_be_bytes();
            let rest = u16::from_be_bytes([high, low]);
            Self::new(region, rest >> 6, low & 0x3F).ok()
        };
        parse().ok_or(InvalidIdentifier::new(
            "AMF identifier",
            "6 hexadecimal digits",
        ))
    }
}

impl fmt::Display for AmfId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rest = self.set << 6 | u16::from(self.pointer);
        write!(f, "{:02X}{rest:04X}", self.region)
    }
}

/// A set of AMFs that serve the same areas and slices, in its network and region
/// (TS 23.501 §5.21.2.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AmfSet {
    plmn: Plmn,
    region: u8,
    set: u16,
}

impl From<Guami> for AmfSet {
    fn from(Guami { plmn, amf }: Guami) -> Self {
        Self {
            plmn,
            region: amf.region,
            set: amf.set,
        }
    }
}

impl FromStr for AmfSet {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (rest, set) = text.rsplit_once('-')?;
            let (plmn, region) = rest.rsplit_once('-')?;
            let set = u16::try_from(hex(set, 3)?).ok()?;
            Some(Self {
                plmn: plmn.parse().ok()?,
                region: u8::try_from(hex(region, 2)?).ok()?,
                set: (set < 1 << 10).then_some(set)?,
            })
        };
        parse().ok_or(InvalidIdentifier::new(
            "AMF set",
            "MCC-MNC-region-set, such as 999-70-01-001",
        ))
    }
}

impl fmt::Display for AmfSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{:02X}-{:03X}", self.plmn, self.region, self.set)
    }
}

/// Globally unique AMF identifier (TS 23.003 §2.10.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Guami {
    /// Network of the AMF.
    pub plmn: Plmn,
    /// The AMF within the network.
    pub amf: AmfId,
}

impl FromStr for Guami {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (plmn, amf) = text.rsplit_once('-')?;
            Some(Self {
                plmn: plmn.parse().ok()?,
                amf: amf.parse().ok()?,
            })
        };
        parse().ok_or(InvalidIdentifier::new(
            "GUAMI",
            "MCC-MNC-AMF identifier, such as 999-70-010041",
        ))
    }
}

impl fmt::Display for Guami {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.plmn, self.amf)
    }
}

/// 5G-TMSI, the temporary number of a phone within the AMF that assigned it
/// (TS 23.003 §2.10.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tmsi(pub u32);

impl FromStr for Tmsi {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        hex(text, 8)
            .map(Self)
            .ok_or(InvalidIdentifier::new("5G-TMSI", "8 hexadecimal digits"))
    }
}

impl fmt::Display for Tmsi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08X}", self.0)
    }
}

/// 5G-GUTI, the globally unique temporary identity of a phone
/// (TS 23.003 §2.10.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Guti {
    /// The AMF that assigned the identity.
    pub guami: Guami,
    /// The phone within that AMF.
    pub tmsi: Tmsi,
}

impl Guti {
    /// The short form for use on the radio.
    #[must_use]
    pub const fn s_tmsi(self) -> STmsi {
        STmsi {
            set: self.guami.amf.set,
            pointer: self.guami.amf.pointer,
            tmsi: self.tmsi,
        }
    }
}

impl FromStr for Guti {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            // The last 14 digits have a fixed size, so what is left tells
            // whether the network code has two or three.
            let text = text.strip_prefix("5g-guti-")?;
            let (plmn, rest) = text.split_at_checked(text.len().checked_sub(14)?)?;
            let (mcc, mnc) = plmn.split_at_checked(3)?;
            let (amf, tmsi) = rest.split_at_checked(6)?;
            Some(Self {
                guami: Guami {
                    plmn: Plmn {
                        mcc: mcc.parse::<Mcc>().ok()?,
                        mnc: mnc.parse::<Mnc>().ok()?,
                    },
                    amf: amf.parse().ok()?,
                },
                tmsi: tmsi.parse().ok()?,
            })
        };
        parse().ok_or(InvalidIdentifier::new(
            "5G-GUTI",
            "5g-guti-, MCC, MNC and 14 hexadecimal digits",
        ))
    }
}

impl fmt::Display for Guti {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Guami { plmn, amf } = self.guami;
        write!(f, "5g-guti-{}{}{amf}{}", plmn.mcc, plmn.mnc, self.tmsi)
    }
}

/// 5G-S-TMSI, the short form of a [`Guti`] for paging and service requests
/// (TS 23.003 §2.10.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct STmsi {
    set: u16,
    pointer: u8,
    tmsi: Tmsi,
}

impl STmsi {
    /// Creates the short form from an AMF set of 10 bits, a pointer of 6 and the
    /// number of the phone.
    ///
    /// # Errors
    ///
    /// If the set or the pointer has more bits than that.
    pub fn new(set: u16, pointer: u8, tmsi: Tmsi) -> Result<Self, InvalidIdentifier> {
        AmfId::new(0, set, pointer)?;
        Ok(Self { set, pointer, tmsi })
    }

    /// The AMF set.
    #[must_use]
    pub const fn set(self) -> u16 {
        self.set
    }

    /// The AMF pointer within the set.
    #[must_use]
    pub const fn pointer(self) -> u8 {
        self.pointer
    }

    /// The number of the phone within the AMF.
    #[must_use]
    pub const fn tmsi(self) -> Tmsi {
        self.tmsi
    }
}

impl FromStr for STmsi {
    type Err = InvalidIdentifier;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (amf, tmsi) = text.split_at_checked(4)?;
            let amf = u16::try_from(hex(amf, 4)?).ok()?;
            let [_, low] = amf.to_be_bytes();
            Self::new(amf >> 6, low & 0x3F, tmsi.parse().ok()?).ok()
        };
        parse().ok_or(InvalidIdentifier::new("5G-S-TMSI", "12 hexadecimal digits"))
    }
}

impl fmt::Display for STmsi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let amf = self.set << 6 | u16::from(self.pointer);
        write!(f, "{amf:04X}{}", self.tmsi)
    }
}

serde_as_text!(AmfId, AmfSet, Guami, Tmsi, Guti, STmsi);
