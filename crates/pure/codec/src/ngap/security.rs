//! How the radio protects the packets of a session (TS 38.413 §9.3.1.27, §9.3.1.59 and §9.3.1.60).
//!
//! `XnAP` has the same elements with the same values (TS 38.423 §9.2.3.52 and §9.2.3.67), except for how
//! it writes the rates.

use oxirush_aper::Writer;

use super::{
    Criticality,
    aper::{Aper, Decoder, Read, Write, begin_sequence, write_extension},
};
use crate::session::{
    CheckedRate, CheckedRates, Protected, Protection, SecurityPolicy, TrafficProtection,
};

/// `id-MaximumIntegrityProtectedDataRate-DL`.
const RATE_DOWNLINK: u16 = 151;

impl Aper for Protection {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(match from.enumerated(3, 0)? {
            0 => Self::Required,
            1 => Self::Preferred,
            _ => Self::NotNeeded,
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(*self as u64, 3, true);
        Ok(())
    }
}

impl Aper for CheckedRate {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Ok(match from.enumerated(2, 0)? {
            0 => Self::Kbps64,
            _ => Self::Full,
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.index(*self as u64, 2, true);
        Ok(())
    }
}

impl CheckedRates {
    /// The rate to the phone if it has to be written, which is not needed if it is the same.
    pub(crate) fn other_downlink(self) -> Option<CheckedRate> {
        (self.downlink != self.uplink).then_some(self.downlink)
    }

    /// One rate alone is for both directions.
    pub(crate) fn read(uplink: CheckedRate, downlink: Option<CheckedRate>) -> Self {
        Self {
            uplink,
            downlink: downlink.unwrap_or(uplink),
        }
    }
}

impl Aper for SecurityPolicy {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let fields = |from: &mut Decoder<'_>, [has_rate]: [bool; 1]| {
            Ok((
                Aper::read(from)?,
                Aper::read(from)?,
                from.optional(has_rate)?,
            ))
        };
        let ((integrity, ciphering, uplink), downlink) =
            from.sequence_with_extension(RATE_DOWNLINK, fields)?;
        Ok(Self {
            wanted: TrafficProtection {
                integrity,
                ciphering,
            },
            rates: uplink.map(|uplink| CheckedRates::read(uplink, downlink)),
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let downlink = self.rates.and_then(CheckedRates::other_downlink);
        to.bit(false);
        to.bit(self.rates.is_some());
        to.bit(downlink.is_some());
        self.wanted.integrity.write(to)?;
        self.wanted.ciphering.write(to)?;
        (self.rates.iter()).try_for_each(|rates| rates.uplink.write(to))?;
        match downlink {
            Some(rate) => write_extension(RATE_DOWNLINK, Criticality::Ignore, &rate, to),
            None => Ok(()),
        }
    }
}

fn read_performed(from: &mut Decoder<'_>) -> Read<bool> {
    Ok(from.enumerated(2, 0)? == 0)
}

impl Aper for Protected {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                integrity: read_performed(from)?,
                ciphering: read_performed(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        to.index((!self.integrity).into(), 2, true);
        to.index((!self.ciphering).into(), 2, true);
        Ok(())
    }
}

/// `UserPlaneSecurityInformation`.
impl Aper for (SecurityPolicy, Protected) {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            let protected = Aper::read(from)?;
            Ok((Aper::read(from)?, protected))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let (policy, protected) = self;
        begin_sequence(to, []);
        protected.write(to)?;
        policy.write(to)
    }
}
