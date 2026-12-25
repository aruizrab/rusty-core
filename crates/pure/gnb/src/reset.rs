//! What happens to the phones when the AMF fails or resets them (TS 38.413 §8.7.4).

use core::time::Duration;

use rusty_core_codec::ngap::{CriticalityDiagnostics, NgReset, NgResetAcknowledge, ResetType};

use crate::{Ctx, Event, Gnb, ReleaseReason, Setup, Timer};

/// How long the gNB waits before it sets up again after it lost the AMF. Our choice.
const RETRY_AFTER_LOSS: Duration = Duration::from_secs(1);

impl Gnb {
    /// Lets the phones go that the AMF does not know any more (§8.7.4.2.1).
    pub(crate) fn reset(
        &mut self,
        request: NgReset,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_>,
    ) {
        let cause = request.cause;
        ctx.emit(|| Event::Reset { cause });
        let connections = match request.reset {
            ResetType::All => {
                self.release_all(ReleaseReason::Reset, ctx);
                None
            }
            ResetType::Connections(connections) => {
                for ids in &connections {
                    if let Some(id) = ids.ran() {
                        self.release(id, ReleaseReason::Reset, ctx);
                    }
                    let named = ids.amf().and_then(|id| self.connections.of_amf_id(id));
                    if let Some(connection) = named {
                        self.release(connection.ran_id, ReleaseReason::Reset, ctx);
                    }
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
        self.send_n2(answer, ctx);
    }

    /// Lets all phones go, because nothing can be said to the AMF, and tries again after a
    /// moment. NG Setup is the first thing on a new association, and ends what was there
    /// before in any case (§8.7.1.1).
    ///
    /// A gNB that the AMF refused goes on as if nothing happened.
    pub(crate) fn amf_lost(&mut self, ctx: &mut Ctx<'_>) {
        ctx.emit(|| Event::AmfLost);
        self.release_all(ReleaseReason::AmfLost, ctx);
        if matches!(self.setup, Setup::Requested | Setup::Complete) {
            self.setup = Setup::Down;
            ctx.set_timer(RETRY_AFTER_LOSS, Timer::RetrySetup);
        }
    }

    fn release_all(&mut self, reason: ReleaseReason, ctx: &mut Ctx<'_>) {
        for id in self.connections.all() {
            self.release(id, reason, ctx);
        }
    }
}
