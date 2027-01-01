//! What gNBs tell each other when a phone uses two of them (TS 38.423 §9.1.2).
//!
//! The second gNB ends bearers of its own (TS 37.340 §4.2.2). Bearers that end at the first gNB, and
//! use the radio of the second, are not implemented and count as not understood. So are lists of
//! bearers one by one, because the simulated radio has none.

use alloc::vec::Vec;

use oxirush_aper::Writer;
use rusty_core_types::{PduSessionId, Qfi};

use super::{
    Cause, Forwarding, RefusedSession, SessionToSetUp,
    elements::{
        FailedFlow, MAX_BEARERS, PRIORITIES, Policy, read_forwarding_offer, write_forwarding_offer,
    },
};
use crate::{
    ngap::{
        KGnb, QosFlow, Transfer, Tunnel,
        aper::{Aper, Decoder, Read, Unreadable, Write, begin_sequence, enumerated, write_list},
        elements::message_list,
        session::{MAX_FLOWS, MAX_SESSIONS, read_treatment},
    },
    session::{Ambr, Protected},
};

message_list! {
    SessionToAdd, MAX_SESSIONS;
    AddedSession, MAX_SESSIONS;
}

/// Reads which of the two kinds of bearers follow, and accepts only those that end at the second gNB.
fn only_at_second([at_second, at_first]: [bool; 2]) -> Read<()> {
    if at_second && !at_first {
        Ok(())
    } else {
        Err(Unreadable::NotUnderstood)
    }
}

/// A session that the second gNB has to serve (`PDUSessionToBeAddedAddReq-Item`, with §9.2.1.5).
///
/// It says the same as for a handover, in another order. The part of the network that the UPF is in
/// is dropped here too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionToAdd(pub SessionToSetUp);

/// `QoSFlowsToBeSetup-List-Setup-SNterminated-Item`. That the first gNB would carry a part of a flow
/// is not understood.
struct FlowToAdd(QosFlow);

impl Aper for FlowToAdd {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_offer]| {
            let id = Aper::read(from)?;
            let treatment = read_treatment(from, PRIORITIES)?;
            if has_offer {
                return Err(Unreadable::NotUnderstood);
            }
            Ok(Self(treatment.of(id)))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        self.0.write_with(PRIORITIES, to)
    }
}

impl Aper for SessionToAdd {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_ambr, at_second, at_first]| {
            let session = Aper::read(from)?;
            let slice = Aper::read(from)?;
            let ambr = from.optional(has_ambr)?;
            only_at_second([at_second, at_first])?;
            from.sequence(|from, [has_instance, has_forwarding, has_security]| {
                let uplink = Aper::read(from)?;
                let session_type = Aper::read(from)?;
                if has_instance {
                    from.reader.unsigned(1, 256, true)?;
                }
                let flows = from.list(MAX_FLOWS)?.into_iter();
                let forwarding = if has_forwarding {
                    read_forwarding_offer(from)?
                } else {
                    Vec::new()
                };
                let security = from.optional(has_security)?.map(|Policy(policy)| policy);
                Ok(Self(SessionToSetUp {
                    session,
                    slice,
                    ambr,
                    uplink,
                    session_type,
                    security,
                    flows: flows.map(|FlowToAdd(flow)| flow).collect(),
                    forwarding,
                }))
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let Self(session) = self;
        begin_sequence(to, [session.ambr.is_some(), true, false]);
        session.session.write(to)?;
        session.slice.write(to)?;
        session.ambr.iter().try_for_each(|ambr| ambr.write(to))?;
        let has_security = session.security.is_some();
        begin_sequence(to, [false, !session.forwarding.is_empty(), has_security]);
        session.uplink.write(to)?;
        session.session_type.write(to)?;
        let flows: Vec<_> = session.flows.iter().copied().map(FlowToAdd).collect();
        write_list(&flows, MAX_FLOWS, to)?;
        write_forwarding_offer(&session.forwarding, to)?;
        (session.security.iter()).try_for_each(|policy| Policy(*policy).write(to))
    }
}

/// A session that the second gNB serves from now on (`PDUSessionAdmittedAddedAddReqAck-Item`, with
/// §9.2.1.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedSession {
    /// The session.
    pub session: PduSessionId,
    /// Where the second gNB wants what is for the phone.
    pub downlink: Tunnel,
    /// Which packets the first gNB forwards, and where to.
    pub forwarding: Option<Forwarding>,
    /// The flows that the second gNB does not take, and why, at most 64.
    pub failed_flows: Vec<(Qfi, Option<Cause>)>,
    /// How the second gNB protects the packets. It has to say so if something was only preferred.
    pub protected: Option<Protected>,
}

impl Aper for AddedSession {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, kinds| {
            let session = Aper::read(from)?;
            only_at_second(kinds)?;
            from.sequence(
                |from, [has_bearers, has_forwarding, has_failed, is_protected]| {
                    let downlink = Aper::read(from)?;
                    if has_bearers {
                        return Err(Unreadable::NotUnderstood);
                    }
                    let forwarding = from.optional(has_forwarding)?;
                    let failed = if has_failed {
                        from.list(MAX_FLOWS)?
                    } else {
                        Vec::new()
                    };
                    let failed = failed.into_iter();
                    Ok(Self {
                        session,
                        downlink,
                        forwarding,
                        failed_flows: failed
                            .map(|FailedFlow(flow, cause)| (flow, cause))
                            .collect(),
                        protected: from.optional(is_protected)?,
                    })
                },
            )
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [true, false]);
        self.session.write(to)?;
        let has_failed = !self.failed_flows.is_empty();
        let is_protected = self.protected.is_some();
        begin_sequence(
            to,
            [false, self.forwarding.is_some(), has_failed, is_protected],
        );
        self.downlink.write(to)?;
        (self.forwarding.iter()).try_for_each(|forwarding| forwarding.write(to))?;
        if has_failed {
            let failed = self.failed_flows.iter();
            let failed: Vec<_> = (failed.map(|(flow, cause)| FailedFlow(*flow, *cause))).collect();
            write_list(&failed, MAX_FLOWS, to)?;
        }
        (self.protected.iter()).try_for_each(|protected| protected.write(to))
    }
}

/// The sessions that the second gNB does not take, 1 to 256 (`PDUSessionNotAdmittedAddReqAck`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotAdded(pub Vec<RefusedSession>);

impl Aper for NotAdded {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, kinds| {
            only_at_second(kinds)?;
            Aper::read(from).map(Self)
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [true, false]);
        self.0.write(to)
    }
}

/// Numbers of bearers that the second gNB may use, 1 to 32 of them (`DRB-List`). The first gNB has
/// to give it some.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bearers(pub Vec<u8>);

/// `DRB-ID`.
struct Bearer(u8);

impl Aper for Bearer {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let number = from.reader.unsigned(1, 32, true)?;
        (u8::try_from(number).ok().filter(|number| *number <= 32))
            .map(Self)
            .ok_or(Unreadable::NotUnderstood)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        to.unsigned(self.0.into(), 1, 32, true)?;
        Ok(())
    }
}

impl Aper for Bearers {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        let bearers = from.list(MAX_BEARERS)?.into_iter();
        Ok(Self(bearers.map(|Bearer(number)| number).collect()))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let bearers: Vec<_> = self.0.iter().copied().map(Bearer).collect();
        write_list(&bearers, MAX_BEARERS, to)
    }
}

/// Whether the phone has done what the second gNB wanted (`ResponseInfo-ReconfCompl`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It has. The answer of the phone is an `RRCReconfigurationComplete` (TS 38.331 §6.2.2).
    Applied(Option<Transfer>),
    /// The first gNB did not want it. It drops the message that may say more.
    Rejected(Cause),
}

impl Aper for Outcome {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| match from.choice(2)? {
            0 => from
                .sequence(|from, [has_container]| from.optional(has_container).map(Self::Applied)),
            _ => from.sequence(|from, [has_container]| {
                let cause = Aper::read(from)?;
                from.optional::<Transfer>(has_container)?;
                Ok(Self::Rejected(cause))
            }),
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        match self {
            Self::Applied(container) => {
                to.index(0, 3, false);
                begin_sequence(to, [container.is_some()]);
                container.iter().try_for_each(|octets| octets.write(to))
            }
            Self::Rejected(cause) => {
                to.index(1, 3, false);
                begin_sequence(to, [false]);
                cause.write(to)
            }
        }
    }
}

/// What the first gNB changes about a phone at the second one (`UEContextInfo-SNModRequest`).
///
/// Other algorithms count as not understood. A priority for choosing a radio frequency, and whether
/// the first gNB hears the phone, are dropped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhoneChange {
    /// A new key.
    pub key: Option<KGnb>,
    /// The most that all sessions there may use together.
    pub ambr: Option<Ambr>,
    /// Sessions to serve too, at most 256.
    pub to_add: Vec<SessionToAdd>,
    /// Sessions that change, at most 256.
    pub to_change: Vec<SessionToChange>,
    /// Sessions to serve no longer, and why, at most 256.
    pub to_release: Vec<RefusedSession>,
}

/// Reads a list that may be absent, which is the same as one without items.
fn read_list<T: Aper>(from: &mut Decoder<'_>, present: bool) -> Read<Vec<T>> {
    if present {
        from.list(MAX_SESSIONS)
    } else {
        Ok(Vec::new())
    }
}

/// Writes what [`read_list`] reads.
fn write_sessions<T: Aper>(items: &[T], to: &mut Writer<'_>) -> Write {
    if items.is_empty() {
        return Ok(());
    }
    write_list(items, MAX_SESSIONS, to)
}

impl Aper for PhoneChange {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(
            |from,
             [
                has_algorithms,
                has_key,
                has_ambr,
                has_frequency,
                has_presence,
                has_added,
                has_changed,
                has_released,
            ]| {
                if has_algorithms {
                    return Err(Unreadable::NotUnderstood);
                }
                let key = from.optional(has_key)?;
                let ambr = from.optional(has_ambr)?;
                if has_frequency {
                    from.reader.unsigned(1, 256, false)?;
                }
                if has_presence {
                    from.enumerated(2, 2)?;
                }
                Ok(Self {
                    key,
                    ambr,
                    to_add: read_list(from, has_added)?,
                    to_change: read_list(from, has_changed)?,
                    to_release: if has_released {
                        from.sequence(|from, [has_list]| read_list(from, has_list))?
                    } else {
                        Vec::new()
                    },
                })
            },
        )
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let has_released = !self.to_release.is_empty();
        begin_sequence(
            to,
            [
                false,
                self.key.is_some(),
                self.ambr.is_some(),
                false,
                false,
                !self.to_add.is_empty(),
                !self.to_change.is_empty(),
                has_released,
            ],
        );
        self.key.iter().try_for_each(|key| key.write(to))?;
        self.ambr.iter().try_for_each(|ambr| ambr.write(to))?;
        write_sessions(&self.to_add, to)?;
        write_sessions(&self.to_change, to)?;
        if has_released {
            begin_sequence(to, [true]);
            self.to_release.write(to)?;
        }
        Ok(())
    }
}

/// How a session changes at the second gNB (`PDUSessionsToBeModified-SNModRequest-Item`, with
/// §9.2.1.9).
///
/// New flows count as not understood: a session that gets one goes back to the first gNB. The part of the network that the UPF is in is dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionToChange {
    /// The session.
    pub session: PduSessionId,
    /// The most that its flows may use together from now on.
    pub ambr: Option<Ambr>,
    /// Where the gNB sends from now on what the phone sends.
    pub uplink: Option<Tunnel>,
    /// Flows that are treated in another way, at most 64.
    pub flows: Vec<QosFlow>,
    /// Flows that end, at most 64. Why is dropped.
    pub released: Vec<Qfi>,
}

/// `QoSFlowsToBeSetup-List-Modified-SNterminated-Item`.
struct FlowToChange(QosFlow);

impl Aper for FlowToChange {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_treatment, has_offer, has_mapping]| {
            let id = Aper::read(from)?;
            if !has_treatment || has_offer || has_mapping {
                return Err(Unreadable::NotUnderstood);
            }
            let treatment = read_treatment(from, PRIORITIES)?;
            Ok(Self(treatment.of(id)))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [true, false, false]);
        self.0.write_fields(PRIORITIES, to)
    }
}

impl Aper for SessionToChange {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_ambr, at_second, at_first]| {
            let session = Aper::read(from)?;
            let ambr = from.optional(has_ambr)?;
            only_at_second([at_second, at_first])?;
            from.sequence(
                |from,
                 [
                    has_uplink,
                    has_instance,
                    has_new,
                    has_offer,
                    has_changed,
                    has_released,
                    has_changed_bearers,
                    has_released_bearers,
                ]| {
                    let uplink = from.optional(has_uplink)?;
                    if has_instance {
                        from.reader.unsigned(1, 256, true)?;
                    }
                    let others = [
                        has_new,
                        has_offer,
                        has_changed_bearers,
                        has_released_bearers,
                    ];
                    if others.contains(&true) {
                        return Err(Unreadable::NotUnderstood);
                    }
                    let flows = if has_changed {
                        from.list(MAX_FLOWS)?
                    } else {
                        Vec::new()
                    };
                    let flows = flows.into_iter();
                    let released = if has_released {
                        from.list(MAX_FLOWS)?
                    } else {
                        Vec::new()
                    };
                    let released = released.into_iter();
                    Ok(Self {
                        session,
                        ambr,
                        uplink,
                        flows: flows.map(|FlowToChange(flow)| flow).collect(),
                        released: released.map(|FailedFlow(flow, _)| flow).collect(),
                    })
                },
            )
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [self.ambr.is_some(), true, false]);
        self.session.write(to)?;
        self.ambr.iter().try_for_each(|ambr| ambr.write(to))?;
        let has_changed = !self.flows.is_empty();
        let has_released = !self.released.is_empty();
        let has_uplink = self.uplink.is_some();
        begin_sequence(
            to,
            [
                has_uplink,
                false,
                false,
                false,
                has_changed,
                has_released,
                false,
                false,
            ],
        );
        self.uplink.iter().try_for_each(|tunnel| tunnel.write(to))?;
        if has_changed {
            let flows: Vec<_> = self.flows.iter().copied().map(FlowToChange).collect();
            write_list(&flows, MAX_FLOWS, to)?;
        }
        if has_released {
            let released = self.released.iter();
            let released: Vec<_> = released.map(|flow| FailedFlow(*flow, None)).collect();
            write_list(&released, MAX_FLOWS, to)?;
        }
        Ok(())
    }
}

/// What the second gNB did of a [`PhoneChange`] (`PDUSessionAdmitted-SNModResponse`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// Sessions that it serves too, at most 256.
    pub added: Vec<AddedSession>,
    /// Sessions that it has changed, at most 256.
    pub changed: Vec<PduSessionId>,
    /// Sessions that it no longer serves, at most 256.
    pub released: Vec<PduSessionId>,
}

/// `PDUSessionAdmittedToBeModifiedSNModResponse-Item`, with §9.2.1.10. It has nothing to say about a
/// [`SessionToChange`]. What answers something else counts as not understood.
struct ChangedSession(PduSessionId);

impl Aper for ChangedSession {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, kinds| {
            let session = Aper::read(from)?;
            only_at_second(kinds)?;
            from.sequence(|_, others: [bool; 8]| {
                if others.contains(&true) {
                    return Err(Unreadable::NotUnderstood);
                }
                Ok(Self(session))
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [true, false]);
        self.0.write(to)?;
        begin_sequence(to, [false; 8]);
        Ok(())
    }
}

impl Aper for Changed {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_added, has_changed, has_released]| {
            let added = read_list(from, has_added)?;
            let changed = read_list(from, has_changed)?.into_iter();
            Ok(Self {
                added,
                changed: changed.map(|ChangedSession(session)| session).collect(),
                released: if has_released {
                    ReleasedSessions::read(from)?.0
                } else {
                    Vec::new()
                },
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        let has_released = !self.released.is_empty();
        let changed = self.changed.iter().copied().map(ChangedSession);
        let changed: Vec<_> = changed.collect();
        begin_sequence(
            to,
            [!self.added.is_empty(), !changed.is_empty(), has_released],
        );
        write_sessions(&self.added, to)?;
        write_sessions(&changed, to)?;
        if has_released {
            ReleasedSessions(self.released.clone()).write(to)?;
        }
        Ok(())
    }
}

/// The sessions of a [`PhoneChange`] that the second gNB did not add or change, at most
/// 256 (`PDUSessionNotAdmitted-SNModResponse`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotChanged(pub Vec<PduSessionId>);

impl Aper for NotChanged {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_list]| read_list(from, has_list).map(Self))
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [!self.0.is_empty()]);
        write_sessions(&self.0, to)
    }
}

/// Sessions that the second gNB no longer serves, or no longer wants to, 1 to 256
/// (`PDUSessionToBeReleasedSNModRequired`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasedSessions(pub Vec<PduSessionId>);

/// `PDUSession-List-withDataForwardingRequest-Item`.
struct ReleasedSession(PduSessionId);

impl Aper for ReleasedSession {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_offer, has_bearers]| {
            let session = Aper::read(from)?;
            if has_offer {
                read_forwarding_offer(from)?;
            }
            if has_bearers {
                return Err(Unreadable::NotUnderstood);
            }
            Ok(Self(session))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [false; 2]);
        self.0.write(to)
    }
}

impl Aper for ReleasedSessions {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, kinds| {
            only_at_second(kinds)?;
            let sessions = from.list(MAX_SESSIONS)?.into_iter();
            Ok(Self(
                sessions.map(|ReleasedSession(session)| session).collect(),
            ))
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [true, false]);
        let sessions: Vec<_> = self.0.iter().copied().map(ReleasedSession).collect();
        write_list(&sessions, MAX_SESSIONS, to)
    }
}

enumerated! {
    /// Whether a phone sends or gets packets at its second gNB (`UserPlaneTrafficActivityReport`,
    /// §9.2.3.59).
    pub Activity {
        /// It has not for a while.
        Inactive,
        /// It does again.
        Reactivated,
        ...
    }
}
