//! NG Setup, with which a gNB introduces itself (TS 38.413 §8.7.1).

use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec,
};

use rusty_core_codec::ngap::{
    Cause, CauseMisc, CriticalityDiagnostics, NgSetupFailure, NgSetupRequest, NgSetupResponse,
    PlmnSupport, ServedGuami, SupportedTa,
};
use rusty_core_node::{Ctx, NodeId};
use rusty_core_types::{Plmn, Snssai, Tac};

use crate::{Amf, Config, Event, Gnb, n2::send_ngap};

/// The weight among the AMFs of a set, which matters only once there are several.
const RELATIVE_CAPACITY: u8 = 255;

impl Amf {
    /// Accepts the gNB if it broadcasts the network of this AMF, and refuses it
    /// otherwise (§8.7.1.4). A gNB with none of the AMF's slices is accepted, as
    /// the specification names no such reason to refuse it.
    ///
    /// `ignored` is what the codec did not understand in the request. The answer
    /// reports it (§10.3.4.2).
    pub(crate) fn set_up_gnb(
        &mut self,
        from: NodeId,
        request: &NgSetupRequest,
        ignored: Option<CriticalityDiagnostics>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        // Setup erases what an earlier one agreed on (§8.7.1.1).
        self.gnbs.remove(&from);

        let gnb = request.gnb;
        // The answer already says which procedure it is about, so only an Error
        // Indication names it here (§9.3.1.3).
        let diagnostics = ignored.map(|ignored| CriticalityDiagnostics {
            elements: ignored.elements,
            ..CriticalityDiagnostics::default()
        });
        let served = self.config.guami.plmn;
        let mut broadcast = request.tracking_areas.iter().flat_map(|area| &area.plmns);
        if !broadcast.any(|network| network.plmn == served) {
            let cause = Cause::Misc(CauseMisc::UnknownPlmnOrSnpn);
            let failure = NgSetupFailure {
                cause: Some(cause),
                // Trying again helps only after someone changes the configuration.
                time_to_wait: None,
                diagnostics,
            };
            send_ngap(from, &failure.into(), ctx);
            ctx.emit(|| Event::GnbRefused { gnb, cause });
            return;
        }

        // Fails only if a state was restored that `Amf::new` would have refused.
        if send_ngap(from, &response(&self.config, diagnostics).into(), ctx) {
            let known = Gnb {
                plmn: gnb.plmn,
                id: gnb.gnb,
                tracking_areas: areas_in(served, &request.tracking_areas),
            };
            self.gnbs.insert(from, known);
            ctx.emit(|| Event::GnbAccepted(gnb));
        }
    }
}

/// The slices that a gNB supports in each of its areas, as far as they are in this
/// network.
fn areas_in(network: Plmn, areas: &[SupportedTa]) -> BTreeMap<Tac, BTreeSet<Snssai>> {
    let mut slices: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for area in areas {
        for support in area.plmns.iter().filter(|support| support.plmn == network) {
            let of_area = slices.entry(area.tac).or_default();
            of_area.extend(&support.slices);
        }
    }
    slices
}

/// Tells a gNB what the AMF serves (§9.2.6.2).
pub(crate) fn response(
    config: &Config,
    diagnostics: Option<CriticalityDiagnostics>,
) -> NgSetupResponse {
    NgSetupResponse {
        name: config.name.clone(),
        served_guamis: vec![ServedGuami {
            guami: config.guami,
            backup_amf: None,
        }],
        relative_capacity: Some(RELATIVE_CAPACITY),
        plmns: vec![PlmnSupport {
            plmn: config.guami.plmn,
            slices: config.slices.clone(),
        }],
        diagnostics,
    }
}
