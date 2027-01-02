//! The information elements of the messages (TS 38.413 §9.3).

use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::fmt;

use oxirush_aper::Writer;
use rusty_core_types::{AmfId, GnbId, Guami, Mcc, Mnc, Plmn, STmsi, Sd, Snssai, Tac, Tai, Tmsi};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::aper::{
    Aper, Decoder, MAX_REPORTED, Read, Unreadable, Unwritable, Write, begin_sequence, enumerated,
    read_id, write_bits, write_list,
};
use crate::nas;

/// `maxnoofTACs` (TS 38.413 §9.4.7).
const MAX_TRACKING_AREAS: usize = 256;
/// `maxnoofPLMNs` and `maxnoofBPLMNs`.
const MAX_PLMNS: usize = 12;
/// `maxnoofSliceItems`.
const MAX_SLICES: usize = 1024;
/// `maxnoofAllowedS-NSSAIs`.
const MAX_ALLOWED_SLICES: usize = 8;
/// `maxnoofTAIforPaging`.
const MAX_PAGING_AREAS: usize = 16;
/// `maxnoofServedGUAMIs`.
const MAX_SERVED_GUAMIS: usize = 256;

/// The value does not fit the information element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidElement {
    pub(crate) expected: &'static str,
}

impl fmt::Display for InvalidElement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "expected {}", self.expected)
    }
}

impl core::error::Error for InvalidElement {}

/// Number that the AMF gave a phone on the N2 interface, of 40 bits
/// (TS 38.413 §9.3.3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct AmfUeNgapId(u64);

impl AmfUeNgapId {
    const MAX: u64 = (1 << 40) - 1;

    /// The number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl TryFrom<u64> for AmfUeNgapId {
    type Error = InvalidElement;

    fn try_from(id: u64) -> Result<Self, Self::Error> {
        if id > Self::MAX {
            return Err(InvalidElement {
                expected: "a number of 40 bits",
            });
        }
        Ok(Self(id))
    }
}

impl From<AmfUeNgapId> for u64 {
    fn from(id: AmfUeNgapId) -> Self {
        id.0
    }
}

impl Aper for AmfUeNgapId {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(Self(from.reader.unsigned(0, Self::MAX, false)?))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.unsigned(self.0, 0, Self::MAX, false)?)
    }
}

/// Number that the gNB gave a phone on the N2 interface (TS 38.413 §9.3.3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RanUeNgapId(pub u32);

impl From<u32> for RanUeNgapId {
    fn from(id: u32) -> Self {
        Self(id)
    }
}

impl Aper for RanUeNgapId {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let id = from.reader.unsigned(0, u32::MAX.into(), false)?;
        u32::try_from(id)
            .map(Self)
            .map_err(|_| Unreadable::Malformed)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.unsigned(self.0.into(), 0, u32::MAX.into(), false)?)
    }
}

/// Which phone a release is about (TS 38.413 §9.2.2.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UeNgapIds {
    /// The numbers of both sides.
    Pair {
        /// The number the AMF gave.
        amf: AmfUeNgapId,
        /// The number the gNB gave.
        ran: RanUeNgapId,
    },
    /// Only the number the AMF gave, when it does not know the other one.
    Amf(AmfUeNgapId),
}

impl Aper for UeNgapIds {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        match from.choice(2)? {
            0 => from.sequence(|from, []| {
                Ok(Self::Pair {
                    amf: Aper::read(from)?,
                    ran: Aper::read(from)?,
                })
            }),
            _ => Aper::read(from).map(Self::Amf),
        }
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        match self {
            Self::Pair { amf, ran } => {
                to.index(0, 3, false);
                begin_sequence(to, []);
                amf.write(to)?;
                ran.write(to)
            }
            Self::Amf(amf) => {
                to.index(1, 3, false);
                amf.write(to)
            }
        }
    }
}

/// A NAS message, which NGAP carries without looking inside
/// (TS 38.413 §9.3.3.4).
///
/// `Debug` shows only the length, because nothing here knows what the octets hold.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NasPdu(pub Vec<u8>);

impl fmt::Debug for NasPdu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NasPdu({} octets)", self.0.len())
    }
}

impl From<Vec<u8>> for NasPdu {
    fn from(octets: Vec<u8>) -> Self {
        Self(octets)
    }
}

impl Aper for NasPdu {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let octets = from
            .reader
            .octet_string(0, oxirush_aper::UNBOUNDED, false)?;
        Ok(Self(octets.into_vec()))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.octet_string(&self.0, 0, oxirush_aper::UNBOUNDED, false)?)
    }
}

/// Name of an AMF or a gNB that people can read: 1 to 150 characters out of
/// letters, digits, spaces and `'()+,-./:=?` (TS 38.413 §9.3.3.21).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NodeName(String);

impl NodeName {
    const MAX_LEN: usize = 150;

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<&str> for NodeName {
    type Error = InvalidElement;

    fn try_from(name: &str) -> Result<Self, Self::Error> {
        let printable = |b: u8| b.is_ascii_alphanumeric() || b" '()+,-./:=?".contains(&b);
        if name.is_empty() || name.len() > Self::MAX_LEN || !name.bytes().all(printable) {
            return Err(InvalidElement {
                expected: "1 to 150 letters, digits, spaces and '()+,-./:=?",
            });
        }
        Ok(Self(name.to_string()))
    }
}

impl TryFrom<String> for NodeName {
    type Error = InvalidElement;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::try_from(name.as_str())
    }
}

impl From<NodeName> for String {
    fn from(name: NodeName) -> Self {
        name.0
    }
}

impl Aper for NodeName {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let name = from.reader.printable_string(1, Self::MAX_LEN, true)?;
        // Another length is allowed by the extension marker only.
        Self::try_from(&*name).map_err(|_| Unreadable::NotUnderstood)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.printable_string(&self.0, 1, Self::MAX_LEN, true)?)
    }
}

impl Aper for Plmn {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let octets = from.reader.octet_array::<3>()?;
        let [first, second, third] = octets.map(|octet| [octet & 0x0F, octet >> 4]);
        // A filler of 1111 takes the place of the first MNC digit if there are
        // only two (TS 38.413 §9.3.3.5).
        let mnc = if second[1] == 0x0F {
            Mnc::from_digits(third)
        } else {
            Mnc::from_digits([second[1], third[0], third[1]])
        };
        match (Mcc::from_digits([first[0], first[1], second[0]]), mnc) {
            (Ok(mcc), Ok(mnc)) => Ok(Self { mcc, mnc }),
            _ => Err(Unreadable::NotUnderstood),
        }
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let mut digits = [0x0F; 6];
        let filler = (self.mnc.digits().count() == 2).then_some(0x0F);
        let all = self.mcc.digits().chain(filler).chain(self.mnc.digits());
        digits
            .iter_mut()
            .zip(all)
            .for_each(|(to, digit)| *to = digit);
        let [d1, d2, d3, d4, d5, d6] = digits;
        to.octet_array(&[d2 << 4 | d1, d4 << 4 | d3, d6 << 4 | d5]);
        Ok(())
    }
}

impl Aper for Tac {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let [a, b, c] = from.reader.octet_array()?;
        Self::new(u32::from_be_bytes([0, a, b, c])).map_err(|_| Unreadable::Malformed)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let [_, code @ ..] = self.get().to_be_bytes();
        to.octet_array::<3>(&code);
        Ok(())
    }
}

impl Aper for Tai {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                plmn: Aper::read(from)?,
                tac: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.plmn.write(to)?;
        self.tac.write(to)
    }
}

impl Aper for Snssai {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_sd]| {
            let [sst] = from.reader.octet_array()?;
            let sd = if has_sd {
                let [a, b, c] = from.reader.octet_array()?;
                let sd = Sd::new(u32::from_be_bytes([0, a, b, c]));
                Some(sd.map_err(|_| Unreadable::Malformed)?)
            } else {
                None
            };
            Ok(Self::new(sst, sd))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.sd().is_some()]);
        to.octet_array(&[self.sst()]);
        if let Some(sd) = self.sd() {
            let [_, sd @ ..] = sd.get().to_be_bytes();
            to.octet_array::<3>(&sd);
        }
        Ok(())
    }
}

/// An item that wraps a slice, as `SliceSupportItem` and `AllowedNSSAI-Item` do.
struct SliceItem(Snssai);

impl Aper for SliceItem {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| Aper::read(from).map(Self))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.write(to)
    }
}

fn read_slices(from: &mut Decoder<'_>, max: usize) -> Read<Vec<Snssai>> {
    let items = from.list::<SliceItem>(max)?;
    Ok(items.into_iter().map(|item| item.0).collect())
}

fn write_slices(slices: &[Snssai], max: usize, to: &mut Writer<'_>) -> Write {
    let items: Vec<_> = slices.iter().copied().map(SliceItem).collect();
    write_list(&items, max, to)
}

/// The slices a phone may use, `AllowedNSSAI`.
impl Aper for Vec<Snssai> {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        read_slices(from, MAX_ALLOWED_SLICES)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        write_slices(self, MAX_ALLOWED_SLICES, to)
    }
}

/// Identity of a gNB in the world (TS 38.413 §9.3.1.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct GlobalGnbId {
    /// The network of the gNB.
    pub plmn: Plmn,
    /// The gNB within the network.
    pub gnb: GnbId,
}

impl GlobalGnbId {
    /// Reads a `GlobalgNB-ID`, which is the first of so many kinds of node.
    pub(crate) fn read_among(from: &mut Decoder<'_>, kinds: u64) -> Read<Self> {
        if from.choice(kinds)? != 0 {
            return Err(Unreadable::NotUnderstood);
        }
        from.sequence(|from, []| {
            let plmn = Aper::read(from)?;
            from.choice(1)?;
            let bits = from.reader.bits_sized(22, 32)?;
            let gnb = (u32::try_from(bits.value()).ok())
                .zip(u8::try_from(bits.len()).ok())
                .and_then(|(value, len)| GnbId::new(value, len).ok())
                .ok_or(Unreadable::Malformed)?;
            Ok(Self { plmn, gnb })
        })
    }

    pub(crate) fn write_among(&self, to: &mut Writer<'_>, kinds: u64) -> Write {
        to.index(0, kinds + 1, false);
        begin_sequence(to, []);
        self.plmn.write(to)?;
        to.index(0, 2, false);
        let bits = oxirush_aper::Bits::new(self.gnb.value().into(), self.gnb.bits().into())?;
        Ok(to.bits_sized(bits, 22, 32)?)
    }
}

/// Encoded as `GlobalRANNodeID`, of which only the gNB is implemented.
impl Aper for GlobalGnbId {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Self::read_among(from, 3)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        self.write_among(to, 3)
    }
}

/// A tracking area that a gNB serves.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SupportedTa {
    /// The code of the area.
    pub tac: Tac,
    /// The networks in it, 1 to 12.
    pub plmns: Vec<PlmnSupport>,
}

impl Aper for SupportedTa {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                tac: Aper::read(from)?,
                plmns: from.list(MAX_PLMNS)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.tac.write(to)?;
        write_list(&self.plmns, MAX_PLMNS, to)
    }
}

/// A network that an AMF or a gNB serves, and its slices there.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PlmnSupport {
    /// The network.
    pub plmn: Plmn,
    /// Its slices, 1 to 1024.
    pub slices: Vec<Snssai>,
}

impl Aper for PlmnSupport {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                plmn: Aper::read(from)?,
                slices: read_slices(from, MAX_SLICES)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.plmn.write(to)?;
        write_slices(&self.slices, MAX_SLICES, to)
    }
}

impl Aper for Guami {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let plmn = Aper::read(from)?;
            let [region, _] = low_octets(from.bits(8)?);
            let set = from.bits(10)?;
            let [pointer, _] = low_octets(from.bits(6)?);
            let set = u16::try_from(set).map_err(|_| Unreadable::Malformed)?;
            let amf = AmfId::new(region, set, pointer).map_err(|_| Unreadable::Malformed)?;
            Ok(Self { plmn, amf })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.plmn.write(to)?;
        write_bits(self.amf.region().into(), 8, to)?;
        write_bits(self.amf.set().into(), 10, to)?;
        write_bits(self.amf.pointer().into(), 6, to)
    }
}

/// The lowest octet of a number, and the one above it.
fn low_octets(value: u64) -> [u8; 2] {
    let [low, high, ..] = value.to_le_bytes();
    [low, high]
}

/// An identity that an AMF serves.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ServedGuami {
    /// The identity.
    pub guami: Guami,
    /// The AMF that takes over if this one fails.
    pub backup_amf: Option<NodeName>,
}

impl Aper for ServedGuami {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_backup]| {
            Ok(Self {
                guami: Aper::read(from)?,
                backup_amf: from.optional(has_backup)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.backup_amf.is_some()]);
        self.guami.write(to)?;
        self.backup_amf.iter().try_for_each(|name| name.write(to))
    }
}

macro_rules! message_list {
    ($($item:ty, $max:expr;)*) => {$(
        impl Aper for Vec<$item> {
            fn read(from: &mut Decoder<'_>) -> Read<Self> {
                from.list($max)
            }

            fn write(&self, to: &mut Writer<'_>) -> Write {
                write_list(self, $max, to)
            }
        }
    )*};
}
pub(crate) use message_list;

message_list! {
    SupportedTa, MAX_TRACKING_AREAS;
    ServedGuami, MAX_SERVED_GUAMIS;
    PlmnSupport, MAX_PLMNS;
}

/// Weight of an AMF among those of its set (TS 38.413 §9.3.1.32).
impl Aper for u8 {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let [value, _] = low_octets(from.reader.unsigned(0, 255, false)?);
        Ok(value)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.unsigned((*self).into(), 0, 255, false)?)
    }
}

impl Aper for STmsi {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let set = u16::try_from(from.bits(10)?).map_err(|_| Unreadable::Malformed)?;
            let [pointer, _] = low_octets(from.bits(6)?);
            let tmsi = Tmsi(u32::from_be_bytes(from.reader.octet_array()?));
            Self::new(set, pointer, tmsi).map_err(|_| Unreadable::Malformed)
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        write_bits(self.set().into(), 10, to)?;
        write_bits(self.pointer().into(), 6, to)?;
        to.octet_array(&self.tmsi().0.to_be_bytes());
        Ok(())
    }
}

/// Whom the AMF looks for (TS 38.413 §9.3.3.18).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagingIdentity(pub STmsi);

impl Aper for PagingIdentity {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.choice(1)?;
        Aper::read(from).map(Self)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 2, false);
        self.0.write(to)
    }
}

/// Where the AMF looks for a phone: 1 to 16 tracking areas (TS 38.413 §9.2.4.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PagingAreas(pub Vec<Tai>);

impl Aper for PagingAreas {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let areas = from.list::<PagingArea>(MAX_PAGING_AREAS)?;
        Ok(Self(areas.into_iter().map(|PagingArea(tai)| tai).collect()))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let areas: Vec<_> = self.0.iter().copied().map(PagingArea).collect();
        write_list(&areas, MAX_PAGING_AREAS, to)
    }
}

/// An item of the list, which has a sequence of its own around the area.
struct PagingArea(Tai);

impl Aper for PagingArea {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| Aper::read(from).map(Self))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.0.write(to)
    }
}

enumerated! {
    /// How often a phone listens for paging, in radio frames (TS 38.413 §9.3.1.90).
    #[derive(Serialize, Deserialize)]
    pub PagingDrx {
        /// Every 32 frames.
        V32,
        /// Every 64 frames.
        V64,
        /// Every 128 frames.
        V128,
        /// Every 256 frames.
        V256,
        ...
    }
}

enumerated! {
    /// How long a gNB waits before it tries again (TS 38.413 §9.3.1.56).
    pub TimeToWait {
        /// 1 second.
        Seconds1,
        /// 2 seconds.
        Seconds2,
        /// 5 seconds.
        Seconds5,
        /// 10 seconds.
        Seconds10,
        /// 20 seconds.
        Seconds20,
        /// 60 seconds.
        Seconds60,
        ...
    }
}

enumerated! {
    /// Which phones a gNB turns away while the AMF has too much to do, by their reason to connect (TS 38.413
    /// §9.3.1.105, §8.7.7.2).
    #[derive(Serialize, Deserialize)]
    pub OverloadAction {
        /// Those that want to send data, except for emergencies.
        RejectMoData,
        /// The same, and those that only want to send signaling.
        RejectSignalling,
        /// All but emergencies and answers to a page.
        PermitEmergencyAndMt,
        /// All but those with a high priority and answers to a page.
        PermitHighPriorityAndMt,
        ...
    }
}

impl OverloadAction {
    /// Whether it is about phones that connect for this reason (TS 38.413 §8.7.7.2).
    #[must_use]
    pub const fn is_about(self, cause: RrcEstablishmentCause) -> bool {
        use RrcEstablishmentCause as Why;
        let is_data = matches!(
            cause,
            Why::MoData | Why::MoSms | Why::MoVideoCall | Why::MoVoiceCall
        );
        match self {
            Self::RejectMoData => is_data,
            Self::RejectSignalling => is_data || matches!(cause, Why::MoSignalling),
            Self::PermitEmergencyAndMt => !matches!(cause, Why::Emergency | Why::MtAccess),
            Self::PermitHighPriorityAndMt => !matches!(
                cause,
                Why::HighPriorityAccess
                    | Why::MpsPriorityAccess
                    | Why::McsPriorityAccess
                    | Why::MoExceptionData
                    | Why::MtAccess
            ),
        }
    }
}

/// What a gNB has to do while the AMF has too much to do (TS 38.413 §9.3.1.104).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverloadResponse(pub OverloadAction);

impl Aper for OverloadResponse {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.choice(1)?;
        Aper::read(from).map(Self)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(0, 2, false);
        self.0.write(to)
    }
}

/// How many percent of some phones a gNB turns away, 1 to 99 (TS 38.413 §9.3.1.106).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct LoadReduction(u8);

impl LoadReduction {
    /// `None` if it is not from 1 to 99.
    #[must_use]
    pub const fn new(percent: u8) -> Option<Self> {
        if percent == 0 || percent > 99 {
            return None;
        }
        Some(Self(percent))
    }

    /// The number of percent.
    #[must_use]
    pub const fn percent(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for LoadReduction {
    type Error = InvalidElement;

    fn try_from(percent: u8) -> Result<Self, InvalidElement> {
        Self::new(percent).ok_or(InvalidElement {
            expected: "1 to 99 percent",
        })
    }
}

impl From<LoadReduction> for u8 {
    fn from(reduction: LoadReduction) -> Self {
        reduction.0
    }
}

impl Aper for LoadReduction {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let percent = from.reader.unsigned(1, 99, false)?;
        let percent = u8::try_from(percent).ok().and_then(Self::new);
        percent.ok_or(Unreadable::Malformed)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        Ok(to.unsigned(self.0.into(), 1, 99, false)?)
    }
}

enumerated! {
    /// Why a phone connected (TS 38.413 §9.3.1.111).
    #[derive(Serialize, Deserialize)]
    pub RrcEstablishmentCause {
        /// Emergency.
        Emergency,
        /// High priority access.
        HighPriorityAccess,
        /// Answer to a page.
        MtAccess,
        /// Signaling that the phone starts.
        MoSignalling,
        /// Data that the phone sends.
        MoData,
        /// Voice call that the phone starts.
        MoVoiceCall,
        /// Video call that the phone starts.
        MoVideoCall,
        /// Text message that the phone sends.
        MoSms,
        /// Multimedia priority service.
        MpsPriorityAccess,
        /// Mission critical service.
        McsPriorityAccess,
        ...,
        /// The gNB cannot tell.
        NotAvailable,
        /// Exceptional data of a narrowband device.
        MoExceptionData
    }
}

enumerated! {
    /// The value of an element that says something by being there, such as
    /// `UEContextRequest` (TS 38.413 §9.2.5.1).
    pub(super) Requested {
        /// The only value.
        Requested,
        ...
    }
}

/// Identity of a cell within its network, of 36 bits. It starts with the
/// identity of the gNB (TS 38.413 §9.3.1.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct CellIdentity(u64);

impl CellIdentity {
    const BITS: u8 = 36;

    /// Creates the identity of cell number `cell` of a gNB.
    ///
    /// # Errors
    ///
    /// If the number does not fit in the bits that the gNB identity leaves.
    pub fn new(gnb: GnbId, cell: u16) -> Result<Self, InvalidElement> {
        let bits = Self::BITS - gnb.bits();
        if u32::from(cell) >= 1 << bits {
            return Err(InvalidElement {
                expected: "a cell number that fits in 36 bits together with the gNB identity",
            });
        }
        Ok(Self(u64::from(gnb.value()) << bits | u64::from(cell)))
    }

    /// The 36 bits as a number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl TryFrom<u64> for CellIdentity {
    type Error = InvalidElement;

    fn try_from(identity: u64) -> Result<Self, Self::Error> {
        if identity >> Self::BITS == 0 {
            Ok(Self(identity))
        } else {
            Err(InvalidElement {
                expected: "a cell identity of 36 bits",
            })
        }
    }
}

impl From<CellIdentity> for u64 {
    fn from(identity: CellIdentity) -> Self {
        identity.0
    }
}

impl Aper for CellIdentity {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.bits(Self::BITS.into()).map(Self)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        write_bits(self.0, Self::BITS.into(), to)
    }
}

/// Where a phone is (TS 38.413 §9.3.1.16).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UserLocation {
    /// The network of the cell.
    pub cell_plmn: Plmn,
    /// The cell.
    pub cell: CellIdentity,
    /// The tracking area of the cell.
    pub tai: Tai,
    /// When this was known, in seconds since the start of 1900.
    pub time_stamp: Option<u32>,
}

impl Aper for UserLocation {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        // Only the location in an NR cell is implemented.
        if from.choice(3)? != 1 {
            return Err(Unreadable::NotUnderstood);
        }
        from.sequence(|from, [has_time]| {
            let (cell_plmn, cell) =
                from.sequence(|from, []| Ok((Aper::read(from)?, Aper::read(from)?)))?;
            let tai = Aper::read(from)?;
            let time_stamp = if has_time {
                Some(u32::from_be_bytes(from.reader.octet_array()?))
            } else {
                None
            };
            Ok(Self {
                cell_plmn,
                cell,
                tai,
                time_stamp,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(1, 4, false);
        begin_sequence(to, [self.time_stamp.is_some()]);
        begin_sequence(to, []);
        self.cell_plmn.write(to)?;
        write_bits(self.cell.0, CellIdentity::BITS.into(), to)?;
        self.tai.write(to)?;
        if let Some(time) = self.time_stamp {
            to.octet_array(&time.to_be_bytes());
        }
        Ok(())
    }
}

/// The security algorithms that a phone supports (TS 38.413 §9.3.1.86).
///
/// The highest bit of each number stands for algorithm 1, such as 128-NEA1, the
/// next one for algorithm 2, and so on. Algorithm 0 has no bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UeSecurityCapabilities {
    /// Ciphering on NR.
    pub nr_encryption: u16,
    /// Integrity on NR.
    pub nr_integrity: u16,
    /// Ciphering on E-UTRA.
    pub eutra_encryption: u16,
    /// Integrity on E-UTRA.
    pub eutra_integrity: u16,
}

impl From<&nas::UeSecurityCapability> for UeSecurityCapabilities {
    /// NAS has one octet for each, whose highest bit stands for algorithm 0.
    fn from(nas: &nas::UeSecurityCapability) -> Self {
        let without_algorithm_0 = |octet: u8| u16::from(octet) << 9;
        Self {
            nr_encryption: without_algorithm_0(nas.nr_encryption),
            nr_integrity: without_algorithm_0(nas.nr_integrity),
            eutra_encryption: without_algorithm_0(nas.eutra_encryption()),
            eutra_integrity: without_algorithm_0(nas.eutra_integrity()),
        }
    }
}

impl Aper for UeSecurityCapabilities {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let mut algorithms = || {
                // The extension marker allows other sizes, in a later release.
                if from.reader.bit()? {
                    return Err(Unreadable::NotUnderstood);
                }
                u16::try_from(from.bits(16)?).map_err(|_| Unreadable::Malformed)
            };
            Ok(Self {
                nr_encryption: algorithms()?,
                nr_integrity: algorithms()?,
                eutra_encryption: algorithms()?,
                eutra_integrity: algorithms()?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        [
            self.nr_encryption,
            self.nr_integrity,
            self.eutra_encryption,
            self.eutra_integrity,
        ]
        .into_iter()
        .try_for_each(|algorithms| {
            to.bit(false);
            write_bits(algorithms.into(), 16, to)
        })
    }
}

/// The key that the AMF hands to the gNB, `K_gNB` (TS 38.413 §9.3.1.87).
///
/// It is overwritten with zeros when dropped, and `Debug` does not show it.
#[derive(Clone, PartialEq, Eq)]
pub struct KGnb(Zeroizing<[u8; 32]>);

impl KGnb {
    /// Takes the octets as they are.
    #[must_use]
    pub fn from_bytes(key: [u8; 32]) -> Self {
        Self(Zeroizing::new(key))
    }

    /// The secret itself. Do not log it.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for KGnb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KGnb(..)")
    }
}

impl Aper for KGnb {
    // A BIT STRING of one size above 16 bits is encoded like an OCTET STRING of
    // the same length: aligned and without a length (X.691 §16.10, §17.7).
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(Self::from_bytes(from.reader.octet_array()?))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.octet_array(&self.0);
        Ok(())
    }
}

/// What a receiver does with an information element that it does not understand
/// or that is missing (TS 38.413 §10.3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Criticality {
    /// Reject the procedure.
    Reject,
    /// Carry on without it.
    Ignore,
    /// Carry on without it, and tell the sender.
    Notify,
}

impl Aper for Criticality {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(match from.reader.index(3, 0, false)? {
            0 => Self::Reject,
            1 => Self::Ignore,
            _ => Self::Notify,
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(*self as u64, 3, false);
        Ok(())
    }
}

/// The part that a message plays in its procedure (TS 38.413 §9.3.1.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TriggeringMessage {
    /// It starts the procedure.
    Initiating,
    /// It answers that the procedure succeeded.
    SuccessfulOutcome,
    /// It answers that the procedure failed.
    UnsuccessfulOutcome,
}

impl Aper for TriggeringMessage {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(match from.reader.index(3, 0, false)? {
            0 => Self::Initiating,
            1 => Self::SuccessfulOutcome,
            _ => Self::UnsuccessfulOutcome,
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(*self as u64, 3, false);
        Ok(())
    }
}

enumerated! {
    /// What was wrong with an information element (TS 38.413 §9.3.1.3).
    #[derive(Serialize, Deserialize)]
    pub IeError {
        /// It is unknown, not implemented, or has such a value.
        NotUnderstood,
        /// It should be there and is not.
        Missing,
        ...
    }
}

/// An information element that a receiver had trouble with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct IeDiagnostics {
    /// The criticality that the receiver applied.
    pub criticality: Criticality,
    /// The identifier of the element (TS 38.413 §9.4.7).
    pub id: u16,
    /// What was wrong.
    pub error: IeError,
}

impl fmt::Display for IeDiagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fault = match self.error {
            IeError::NotUnderstood => "is not understood",
            IeError::Missing => "is missing",
        };
        write!(f, "element {} {fault}", self.id)
    }
}

impl Aper for IeDiagnostics {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                criticality: Aper::read(from)?,
                id: read_id(&mut from.reader)?,
                error: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.criticality.write(to)?;
        to.unsigned(self.id.into(), 0, u16::MAX.into(), false)?;
        self.error.write(to)
    }
}

/// Tells a sender what a receiver did not understand or missed
/// (TS 38.413 §9.3.1.3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CriticalityDiagnostics {
    /// The procedure of the message.
    pub procedure_code: Option<u8>,
    /// The part of the message in that procedure.
    pub triggering_message: Option<TriggeringMessage>,
    /// The criticality of the procedure.
    pub procedure_criticality: Option<Criticality>,
    /// The elements, at most 256.
    pub elements: Vec<IeDiagnostics>,
}

impl Aper for CriticalityDiagnostics {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [code, message, criticality, elements]| {
            Ok(Self {
                procedure_code: from.optional(code)?,
                triggering_message: from.optional(message)?,
                procedure_criticality: from.optional(criticality)?,
                elements: if elements {
                    from.list(MAX_REPORTED)?
                } else {
                    Vec::new()
                },
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let Self {
            procedure_code: code,
            triggering_message: message,
            procedure_criticality: criticality,
            elements,
        } = self;
        begin_sequence(
            to,
            [
                code.is_some(),
                message.is_some(),
                criticality.is_some(),
                !elements.is_empty(),
            ],
        );
        code.iter().try_for_each(|code| code.write(to))?;
        message.iter().try_for_each(|message| message.write(to))?;
        criticality.iter().try_for_each(|value| value.write(to))?;
        if elements.is_empty() {
            return Ok(());
        }
        write_list(elements, MAX_REPORTED, to)
    }
}

/// Encodes one value on its own, as an open type holds it.
pub(crate) fn encode<T: Aper>(value: &T) -> Result<Vec<u8>, Unwritable> {
    let mut octets = Vec::new();
    value.write(&mut Writer::new(&mut octets))?;
    if octets.is_empty() {
        octets.push(0);
    }
    Ok(octets)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TS 38.413 §9.3.1.106.
    #[test]
    fn a_reduction_is_1_to_99_percent() {
        for (percent, fits) in [(0, false), (1, true), (99, true), (100, false)] {
            assert_eq!(LoadReduction::new(percent).is_some(), fits, "{percent}");
        }
    }
}
