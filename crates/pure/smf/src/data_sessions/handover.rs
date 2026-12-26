//! Moves the tunnel of a session to another gNB when its phone moves over N2 (TS 23.502
//! §4.9.1.3, TS 29.502 §5.2.2.3.4). Packets go to the old gNB until the phone is at the new one.

use alloc::boxed::Box;

use rusty_core_codec::{
    nas::NasContainer,
    ngap::{
        Cause, CauseRadioNetwork, HandoverAcceptedTransfer, HandoverCommandTransfer,
        HandoverRefusedTransfer, HandoverRequiredTransfer, Transfer,
    },
    pfcp::Tunnel,
    sbi::nsmf::{Error, FromGnb, HandoverState, SmContextRef, ToGnb, UpdateError, Updated},
};
use rusty_core_node::Ctx;
use serde::{Deserialize, Serialize};

use super::{Asker, Stage, answer_update, update_error};
use crate::{Smf, rules};

/// A handover that is under way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Handover {
    /// The new gNB was asked to take the session.
    Preparing,
    /// The new gNB has this tunnel for packets to the phone.
    Prepared(Tunnel),
}

impl Smf {
    /// The AMF says how far a handover is. If the answer is an error, there is none any more
    /// (TS 29.502 §5.2.2.3.4.2, steps 2b and 4b).
    pub(super) fn hand_over(
        &mut self,
        id: SmContextRef,
        update: Asker,
        state: HandoverState,
        (nas, gnb): (Option<&NasContainer>, Option<&FromGnb>),
        ctx: &mut Ctx<'_, Self>,
    ) {
        let result = match (state, nas, gnb) {
            (HandoverState::Preparing, None, Some(FromGnb::HandoverRequired(transfer))) => {
                self.prepare_handover(id, transfer)
            }
            (HandoverState::Prepared, None, Some(FromGnb::HandoverAccepted(transfer))) => {
                self.handover_accepted(id, transfer)
            }
            // The phone can still move without this session. Then the AMF has it suspended.
            (HandoverState::Prepared, None, Some(FromGnb::HandoverRefused(_))) => {
                Err(refused(Error::HandoverRefused))
            }
            (HandoverState::Completed, None, None) => {
                return self.complete_handover(id, update, ctx);
            }
            (HandoverState::Cancelled, None, None) => {
                self.set_handover(id, None);
                Ok(Updated::default())
            }
            // Also with a message of the phone, which the AMF does not join with this.
            _ => Err(update_error(Error::N2SmError)),
        };
        if result.is_err() {
            self.set_handover(id, None);
        }
        answer_update(update, result, ctx);
    }

    fn set_handover(&mut self, id: SmContextRef, handover: Option<Handover>) {
        if let Some(session) = self.data_sessions.contexts.get_mut(&id) {
            session.handover = handover.map(Box::new);
        }
    }

    /// Preparation, step 7: the new gNB needs the same as the old one did. A UPF that checks who
    /// sends (`Config::checks_senders`) takes no packets from there before the handover is
    /// completed (issue #433).
    fn prepare_handover(
        &mut self,
        id: SmContextRef,
        transfer: &Transfer,
    ) -> Result<Updated, UpdateError> {
        if HandoverRequiredTransfer::decode(&transfer.0).is_err() {
            return Err(refused(Error::N2SmError));
        }
        let session = self.data_sessions.contexts.get(&id);
        let session = session.filter(|session| session.stage == Stage::Active);
        let for_gnb = session.and_then(|session| session.for_gnb.clone());
        let for_gnb = for_gnb.ok_or_else(|| refused(Error::SystemFailure))?;
        self.set_handover(id, Some(Handover::Preparing));
        Ok(Updated {
            nas: None,
            gnb: Some(ToGnb::SetUp(for_gnb)),
        })
    }

    /// Preparation, step 11. Nothing forwards the packets that the old gNB still has (issue
    /// #433), so it has to drop them.
    fn handover_accepted(
        &mut self,
        id: SmContextRef,
        transfer: &Transfer,
    ) -> Result<Updated, UpdateError> {
        let session = self.data_sessions.contexts.get(&id);
        let handover = session.and_then(|session| session.handover.as_deref());
        if handover != Some(&Handover::Preparing) {
            return Err(refused(Error::SystemFailure));
        }
        let accepted = HandoverAcceptedTransfer::decode(&transfer.0).ok();
        let tunnel = accepted.and_then(|accepted| {
            let flows = accepted.flows.iter().map(|flow| flow.id);
            rules::gnb_tunnel(accepted.downlink, flows)
        });
        // Encoding never fails without flows.
        let command = HandoverCommandTransfer::default().encode().ok();
        let (tunnel, command) = tunnel
            .zip(command)
            .ok_or_else(|| refused(Error::N2SmError))?;
        self.set_handover(id, Some(Handover::Prepared(tunnel)));
        Ok(Updated {
            nas: None,
            gnb: Some(ToGnb::HandOver(command)),
        })
    }

    /// Execution, steps 7 to 11: from now on, packets go to the new gNB.
    fn complete_handover(&mut self, id: SmContextRef, update: Asker, ctx: &mut Ctx<'_, Self>) {
        let session = self.data_sessions.contexts.get(&id);
        let prepared = session.and_then(|session| Some((session.user_plane?, session)));
        let Some((seid, Some(Handover::Prepared(tunnel)))) =
            prepared.map(|(seid, session)| (seid, session.handover.as_deref().copied()))
        else {
            self.set_handover(id, None);
            return answer_update(update, Err(update_error(Error::SystemFailure)), ctx);
        };
        self.connect(id, seid, tunnel, update, ctx);
    }
}

/// The session cannot move. The old gNB is told why.
fn refused(error: Error) -> UpdateError {
    let cause = CauseRadioNetwork::HoFailureInTarget5gcNgranNodeOrTargetSystem;
    let transfer = HandoverRefusedTransfer {
        cause: Cause::RadioNetwork(cause),
    };
    UpdateError {
        // Encoding never fails.
        gnb: transfer.encode().ok().map(ToGnb::DoNotHandOver),
        ..update_error(error)
    }
}
