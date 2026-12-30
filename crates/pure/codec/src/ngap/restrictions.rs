//! Where a phone may go and be served (TS 38.413 §9.3.1.85).

use alloc::{boxed::Box, vec::Vec};

use oxirush_aper::Writer;
use rusty_core_types::{Plmn, ServiceArea, Tac, Tai};
use serde::{Deserialize, Serialize};

use super::aper::{Aper, Decoder, Read, Write, begin_sequence, write_list};

/// `maxnoofEPLMNs`, which TS 38.423 §9.3.7 gives too, like the limits that follow.
const MAX_OTHER_PLMNS: usize = 15;
/// `maxnoofEPLMNsPlusOne`.
const MAX_PLMNS: usize = 16;
/// `maxnoofForbTACs`.
const MAX_FORBIDDEN: usize = 4096;
/// `maxnoofAllowedAreas`.
const MAX_SERVICE_AREAS: usize = 16;

/// Where a phone may go and be served (TS 38.413 §9.3.1.85, TS 38.423 §9.2.3.53).
///
/// These are dropped, because a network without 4G and without partners has none: networks that count
/// as the same one, and radio technologies that the phone may not use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobilityRestrictions {
    /// The network that serves the phone.
    pub serving: Plmn,
    /// Areas that it may not enter at all, 1 to 4096 for each of up to 16 networks.
    pub forbidden: Vec<ForbiddenAreas>,
    /// Where it may be served in up to 16 networks.
    pub service: Vec<ServiceAreas>,
}

/// The areas of one network that a phone may not enter (TS 23.501 §5.3.4.1.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForbiddenAreas {
    /// The network.
    pub plmn: Plmn,
    /// The areas.
    pub areas: Vec<Tac>,
}

/// Where a phone may be served in one network (TS 23.501 §5.3.4.1.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceAreas {
    /// The network.
    pub plmn: Plmn,
    /// Only in these areas, up to 16, if there are any.
    pub allowed: Vec<Tac>,
    /// Not in these, up to 16.
    pub not_allowed: Vec<Tac>,
}

impl MobilityRestrictions {
    /// What a gNB has to know about a phone that may be served only in some areas.
    #[must_use]
    pub fn new(serving: Plmn, area: &ServiceArea) -> Self {
        let (ServiceArea::OnlyIn(areas) | ServiceArea::NotIn(areas)) = area;
        let service = areas.chunk_by(|a, b| a.plmn == b.plmn).filter_map(|areas| {
            let codes = areas.iter().map(|area| area.tac).collect();
            let (allowed, not_allowed) = match area {
                ServiceArea::OnlyIn(_) => (codes, Vec::new()),
                ServiceArea::NotIn(_) => (Vec::new(), codes),
            };
            Some(ServiceAreas {
                plmn: areas.first()?.plmn,
                allowed,
                not_allowed,
            })
        });
        Self {
            serving,
            forbidden: Vec::new(),
            service: service.collect(),
        }
    }

    /// Whether the phone may be handed over to a cell in this area.
    #[must_use]
    pub fn allows(&self, area: Tai) -> bool {
        let is_forbidden =
            (self.forbidden.iter()).any(|it| it.plmn == area.plmn && it.areas.contains(&area.tac));
        !is_forbidden
            && (self.service.iter().filter(|it| it.plmn == area.plmn)).all(|it| {
                (it.allowed.is_empty() || it.allowed.contains(&area.tac))
                    && !it.not_allowed.contains(&area.tac)
            })
    }
}

impl Aper for MobilityRestrictions {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(
            |from, [has_others, has_radio, has_forbidden, has_service]| {
                let serving = Aper::read(from)?;
                if has_others {
                    from.list::<Plmn>(MAX_OTHER_PLMNS)?;
                }
                if has_radio {
                    from.list::<RadioRestriction>(MAX_PLMNS)?;
                }
                let forbidden = has_forbidden.then(|| from.list(MAX_PLMNS)).transpose()?;
                let service = has_service.then(|| from.list(MAX_PLMNS)).transpose()?;
                Ok(Self {
                    serving,
                    forbidden: forbidden.unwrap_or_default(),
                    service: service.unwrap_or_default(),
                })
            },
        )
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let has_forbidden = !self.forbidden.is_empty();
        let has_service = !self.service.is_empty();
        begin_sequence(to, [false, false, has_forbidden, has_service]);
        self.serving.write(to)?;
        if has_forbidden {
            write_list(&self.forbidden, MAX_PLMNS, to)?;
        }
        if has_service {
            write_list(&self.service, MAX_PLMNS, to)?;
        }
        Ok(())
    }
}

/// `RATRestrictions-Item`, of which nothing is kept.
struct RadioRestriction;

impl Aper for RadioRestriction {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Plmn::read(from)?;
            // `BIT STRING (SIZE(8, ...))`
            if from.reader.bit()? {
                return Err(super::aper::Unreadable::NotUnderstood);
            }
            from.bits(8)?;
            Ok(Self)
        })
    }

    fn write(&self, _: &mut Writer<'_>) -> Write {
        Err(super::aper::Unwritable)
    }
}

impl Aper for ForbiddenAreas {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                plmn: Aper::read(from)?,
                areas: from.list(MAX_FORBIDDEN)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.plmn.write(to)?;
        write_list(&self.areas, MAX_FORBIDDEN, to)
    }
}

impl Aper for ServiceAreas {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_allowed, has_not_allowed]| {
            let plmn = Aper::read(from)?;
            let mut codes = |present: bool| {
                let list = present.then(|| from.list(MAX_SERVICE_AREAS));
                list.transpose().map(Option::unwrap_or_default)
            };
            Ok(Self {
                plmn,
                allowed: codes(has_allowed)?,
                not_allowed: codes(has_not_allowed)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let lists = [&self.allowed, &self.not_allowed];
        begin_sequence(to, lists.map(|codes| !codes.is_empty()));
        self.plmn.write(to)?;
        (lists.into_iter().filter(|codes| !codes.is_empty()))
            .try_for_each(|codes| write_list(codes, MAX_SERVICE_AREAS, to))
    }
}

/// For what most phones do not have, so that messages without it stay small.
impl Aper for Box<MobilityRestrictions> {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        Aper::read(from).map(Self::new)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        MobilityRestrictions::write(self, to)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    fn area(plmn: &str, code: u32) -> Tai {
        Tai {
            plmn: plmn.parse().unwrap(),
            tac: Tac::new(code).unwrap(),
        }
    }

    #[test]
    fn where_a_phone_may_go() {
        let [home, other] = ["999-70", "001-001"];
        let serving = home.parse().unwrap();
        let areas = vec![area(home, 1), area(home, 2)];
        let only = MobilityRestrictions::new(serving, &ServiceArea::OnlyIn(areas.clone()));
        let not = MobilityRestrictions::new(serving, &ServiceArea::NotIn(areas));
        let cases = [(home, 1, true, false), (home, 3, false, true)];
        for (plmn, code, in_only, in_not) in cases {
            assert_eq!(only.allows(area(plmn, code)), in_only);
            assert_eq!(not.allows(area(plmn, code)), in_not);
        }
        // They say nothing about another network.
        assert!(only.allows(area(other, 3)));
        assert!(not.allows(area(other, 1)));

        let forbidden = MobilityRestrictions {
            forbidden: vec![ForbiddenAreas {
                plmn: serving,
                areas: vec![Tac::new(1).unwrap()],
            }],
            ..only
        };
        assert!(!forbidden.allows(area(home, 1)));
        assert!(forbidden.allows(area(home, 2)));
        assert!(forbidden.allows(area(other, 1)));
    }
}
