//! How many phones a cell takes ([ADR 22](https://github.com/aruizrab/rusty-core/blob/main/docs/adr/0022-limits-and-congestion.md)).

use rusty_core_codec::ngap::{Cause, CauseRadioNetwork, RrcEstablishmentCause};
use rusty_core_node::NodeId;

use crate::{Ctx, Downlink, Event, Gnb, Message};

/// The longest time to wait that a gNB can give, in seconds (TS 38.331 §6.3.2, `RejectWaitTime`).
const LONGEST_WAIT: u64 = 16;

/// What to tell the AMF if a phone that wants to come finds no room here (TS 38.413 §9.3.1.2).
pub(crate) const NO_ROOM: Cause =
    Cause::RadioNetwork(CauseRadioNetwork::NoRadioResourcesAvailableInTargetCell);

/// Whether a phone gets in although the cell is full. The specification leaves that to the gNB.
const fn goes_first(cause: RrcEstablishmentCause) -> bool {
    matches!(
        cause,
        RrcEstablishmentCause::Emergency
            | RrcEstablishmentCause::HighPriorityAccess
            | RrcEstablishmentCause::MpsPriorityAccess
            | RrcEstablishmentCause::McsPriorityAccess
            | RrcEstablishmentCause::MtAccess
    )
}

impl Gnb {
    /// Changes how many phones can be connected. If there are more, they stay.
    pub const fn set_most_phones(&mut self, most: Option<u32>) {
        self.config.most_phones = most;
    }

    /// Phones that are on their way count too, because they have a place already, and so do those for which
    /// this is the second gNB.
    fn has_room(&self) -> bool {
        let Some(most) = self.config.most_phones else {
            return true;
        };
        let coming = self.handovers.coming() + self.rests.fetches.len();
        let phones = self.connections.phones() + coming + self.guests.here();
        phones < usize::try_from(most).unwrap_or(usize::MAX)
    }

    /// Whether another phone can connect. If not, the cell counts as full from now on.
    pub(crate) fn admits(&mut self, cause: RrcEstablishmentCause, ctx: &mut Ctx<'_>) -> bool {
        goes_first(cause) || self.finds_room(ctx)
    }

    /// The same for a phone that another gNB wants to send here.
    pub(crate) fn finds_room(&mut self, ctx: &mut Ctx<'_>) -> bool {
        if self.has_room() {
            return true;
        }
        if !self.is_full {
            self.is_full = true;
            ctx.emit(|| Event::Full);
        }
        ctx.emit(|| Event::Refused);
        false
    }

    /// Says that a cell that was full has room again.
    pub(crate) fn check_room(&mut self, ctx: &mut Ctx<'_>) {
        if self.is_full && self.has_room() {
            self.is_full = false;
            ctx.emit(|| Event::Free);
        }
    }
}

/// Turns a phone away because the cell is full. It may try again after a while, which is random so that not
/// all come back at once.
pub(crate) fn turn_away(phone: NodeId, ctx: &mut Ctx<'_>) {
    let wait = u8::try_from(1 + ctx.random_below(LONGEST_WAIT)).unwrap_or(u8::MAX);
    let reject = Downlink::Reject { wait: Some(wait) };
    ctx.send(phone, Message::Downlink(reject));
    ctx.emit(|| Event::PhoneRejected {
        phone,
        wait: Some(wait),
    });
}
