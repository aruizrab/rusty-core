//! What happens to the phones of a gNB that fails, resets or sets up anew
//! (TS 38.413 §8.7).

use rusty_core_codec::ngap::{CriticalityDiagnostics, NgReset, NgResetAcknowledge, ResetType};
use rusty_core_node::{Ctx, NodeId};

use crate::{Amf, Event, handover, n2::send_ngap};

impl Amf {
    /// Ends the connections that a gNB does not know any more (§8.7.4.2.2).
    pub(crate) fn reset(
        &mut self,
        gnb: NodeId,
        request: NgReset,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let cause = request.cause;
        ctx.emit(|| Event::GnbReset { gnb, cause });
        let connections = match request.reset {
            ResetType::All => {
                self.forget_phones(gnb, ctx);
                None
            }
            ResetType::Connections(connections) => {
                for ids in &connections {
                    self.forget_named(gnb, ids.amf(), ids.ran(), ctx);
                }
                // A list cannot be empty.
                (!connections.is_empty()).then_some(connections)
            }
        };
        let answer = NgResetAcknowledge {
            connections,
            // The answer already says which procedure it is about (§9.3.1.3).
            diagnostics: ignored.map(|ignored| CriticalityDiagnostics {
                elements: ignored.elements,
                ..CriticalityDiagnostics::default()
            }),
        };
        send_ngap(gnb, &answer.into(), ctx);
    }

    /// Forgets a gNB whose association is lost.
    ///
    /// TS 38.413 does not say when to do that. The gNB has to set up again on a new
    /// association, which ends the connections at the latest (§8.7.1.1). Until then, no
    /// message could reach these phones.
    pub(crate) fn gnb_lost(&mut self, gnb: NodeId, ctx: &mut Ctx<'_, Self>) {
        if self.gnbs.contains_key(&gnb) {
            ctx.emit(|| Event::GnbLost(gnb));
            self.lose_gnb(gnb, ctx);
        } else {
            ctx.emit(|| Event::Ignored);
        }
    }

    /// Erases an earlier setup of a gNB. A new one replaces what was agreed on, and
    /// ends the connections of all phones there (§8.7.1.1).
    ///
    /// Tells whether there was one.
    pub(crate) fn forget_gnb(&mut self, gnb: NodeId, ctx: &mut Ctx<'_, Self>) -> bool {
        let was_known = self.gnbs.remove(&gnb).is_some();
        self.forget_phones(gnb, ctx);
        was_known
    }

    /// The same for a gNB that does not come back at once, so there may be fewer slices now.
    pub(crate) fn lose_gnb(&mut self, gnb: NodeId, ctx: &mut Ctx<'_, Self>) {
        if self.forget_gnb(gnb, ctx) {
            self.report_slices(ctx);
        }
    }

    /// Ends the connections of all phones at a gNB. The gNB dropped them as well, so it is
    /// not told to.
    fn forget_phones(&mut self, gnb: NodeId, ctx: &mut Ctx<'_, Self>) {
        // It does not know any more either that it was asked to take others.
        for id in self.phones.asked_of(gnb) {
            self.cancel_handover(id, handover::FAILED, ctx);
        }
        for id in self.phones.at(gnb) {
            self.forget(id, ctx);
        }
    }
}
