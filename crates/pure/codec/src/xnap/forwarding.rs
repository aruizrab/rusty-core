//! Where a second gNB passes on the packets that it still gets for a phone, once it does not serve
//! their sessions any more (TS 37.340 §10.3.2, §10.4.2 and §10.5.2).
//!
//! Each message that says so has the same in another frame.

use alloc::vec::Vec;

use oxirush_aper::Writer;
use rusty_core_types::PduSessionId;

use super::Forwarding;
use crate::ngap::{
    aper::{Aper, Decoder, Read, Unreadable, Write, begin_sequence, write_list},
    session::MAX_SESSIONS,
};

/// Where the packets of a session go (`PDUSession-List-withDataForwardingFromTarget-Item`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionForwarding {
    /// The session.
    pub session: PduSessionId,
    /// Which packets, and where to.
    pub forwarding: Forwarding,
}

impl Aper for SessionForwarding {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, []| {
            Ok(Self {
                session: Aper::read(from)?,
                forwarding: Aper::read(from)?,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, []);
        self.session.write(to)?;
        self.forwarding.write(to)
    }
}

/// A session of [`AfterChange`] (`PDUSession-SNChangeConfirm-Item`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedSession {
    /// The session.
    pub session: PduSessionId,
    /// Which packets, and where to. Without it, none are passed on.
    pub forwarding: Option<Forwarding>,
}

impl Aper for ChangedSession {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [at_second, at_first]| {
            let session = Aper::read(from)?;
            // It has to be there (TS 38.423 §8.3.5.4), and the other kind of bearers does not exist
            // here.
            if !at_second || at_first {
                return Err(Unreadable::NotUnderstood);
            }
            let forwarding =
                from.sequence(|from, [has_forwarding]| from.optional(has_forwarding))?;
            Ok(Self {
                session,
                forwarding,
            })
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [true, false]);
        self.session.write(to)?;
        begin_sequence(to, [self.forwarding.is_some()]);
        self.forwarding.iter().try_for_each(|it| it.write(to))
    }
}

/// The same when another gNB takes the place of the second one, 1 to 256 of them
/// (`PDUSession-SNChangeConfirm-List`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AfterChange(pub Vec<ChangedSession>);

impl From<Vec<SessionForwarding>> for AfterChange {
    fn from(sessions: Vec<SessionForwarding>) -> Self {
        let sessions = sessions.into_iter().map(|it| ChangedSession {
            session: it.session,
            forwarding: Some(it.forwarding),
        });
        Self(sessions.collect())
    }
}

impl Aper for AfterChange {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.list(MAX_SESSIONS).map(Self)
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        write_list(&self.0, MAX_SESSIONS, to)
    }
}

/// The same for sessions that the second gNB gives back, 1 to 256 of them
/// (`PDUSessionReleasedSNModConfirm`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AfterModification(pub Vec<SessionForwarding>);

impl Aper for AfterModification {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [at_second, at_first]| {
            if !at_second || at_first {
                return Err(Unreadable::NotUnderstood);
            }
            from.list(MAX_SESSIONS).map(Self)
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [true, false]);
        write_list(&self.0, MAX_SESSIONS, to)
    }
}

/// The same when the second gNB stops, 1 to 256 of them (`PDUSessionReleasedList-RelConf`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AfterRelease(pub Vec<SessionForwarding>);

impl Aper for AfterRelease {
    fn read(from: &mut Decoder<'_>) -> Read<Self> {
        from.sequence(|from, [has_list]| {
            if !has_list {
                return Err(Unreadable::NotUnderstood);
            }
            from.list(MAX_SESSIONS).map(Self)
        })
    }

    fn write(&self, to: &mut Writer<'_>) -> Write {
        begin_sequence(to, [true]);
        write_list(&self.0, MAX_SESSIONS, to)
    }
}
