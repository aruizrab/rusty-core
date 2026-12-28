//! Checks the device of a phone before it is registered, if there is an equipment identity
//! register (TS 23.502 §4.2.2.2.2, steps 11 and 12).

use rusty_core_codec::{
    nas::{GmmCause, IdentityRequest, IdentityResponse, IdentityType, MobileIdentity},
    ngap::AmfUeNgapId,
    sbi::{
        self,
        neir::{self, CheckEquipmentIdentity, EquipmentStatus},
    },
};
use rusty_core_crypto::key::KGnb;
use rusty_core_node::Ctx;
use rusty_core_types::Imeisv;

use crate::{
    Amf, Event,
    phones::{Asked, Request, Step},
};

impl Amf {
    /// Goes on with a phone that proved who it is. With a register, its device is checked
    /// first. The AMF asks each time that the phone registers, because the subscription may
    /// be in another device than before.
    pub(crate) fn check_device(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        k_gnb: KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        if self.config.eir.is_none() {
            return self.register_in_udm(id, request, k_gnb, ctx);
        }
        self.ask_device(id, ctx);
        self.enter(id, Step::DeviceIdentity { request, k_gnb }, ctx);
    }

    /// Asks a phone for the identity of its device. This comes after the security mode control,
    /// so that the answer is encrypted (TS 23.502 §4.2.2.2.2, step 11).
    pub(crate) fn ask_device(&mut self, id: AmfUeNgapId, ctx: &mut Ctx<'_, Self>) {
        let identity = IdentityType::Imeisv;
        self.send(id, IdentityRequest { identity }, ctx);
    }

    /// Asks the register about the device that the phone named (TS 23.502 §4.7).
    pub(crate) fn receive_device(
        &mut self,
        id: AmfUeNgapId,
        response: &IdentityResponse,
        request: Request,
        k_gnb: KGnb,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let (Some(MobileIdentity::Imeisv(pei)), Some(eir), Some(supi)) =
            (&response.identity, self.config.eir, self.phones.supi(id))
        else {
            // A phone that does not say what it was asked for cannot be checked. To refuse it
            // with this cause is our choice.
            return self.reject(id, GmmCause::UeIdentityCannotBeDerived, ctx);
        };
        let pei = *pei;
        let step = Step::EquipmentCheck {
            request,
            k_gnb,
            pei,
        };
        self.enter(id, step, ctx);
        let operation = CheckEquipmentIdentity { pei, supi };
        let question = |id| {
            let request = sbi::Request { id, operation };
            Asked::Neir(neir::Message::CheckEquipmentIdentity(request))
        };
        self.ask(id, eir, question, ctx);
    }

    pub(crate) fn receive_neir(&mut self, message: neir::Message, ctx: &mut Ctx<'_, Self>) {
        let neir::Message::CheckEquipmentIdentityResponse(response) = message else {
            return ctx.emit(|| Event::Ignored);
        };
        let Some((id, step)) = self.answered(response.id, ctx) else {
            return;
        };
        let Step::EquipmentCheck {
            request,
            k_gnb,
            pei,
        } = step
        else {
            return self.wrong_answer(id, step, ctx);
        };
        let Ok(status) = response.result;
        ctx.emit(|| Event::DeviceChecked {
            phone: id,
            pei,
            status,
        });
        match status {
            EquipmentStatus::Permitted => self.register_in_udm(id, request, k_gnb, ctx),
            // The cause for a device that is not acceptable (TS 24.501 §A.1).
            EquipmentStatus::Prohibited => self.reject(id, GmmCause::IllegalMe, ctx),
        }
    }

    /// Goes on without an answer of the register. The register is optional, and when it fails,
    /// the network goes on to serve phones. This is our choice.
    pub(crate) fn skip_device_check(
        &mut self,
        id: AmfUeNgapId,
        request: Request,
        k_gnb: KGnb,
        pei: Imeisv,
        ctx: &mut Ctx<'_, Self>,
    ) {
        ctx.emit(|| Event::DeviceNotChecked { phone: id, pei });
        self.register_in_udm(id, request, k_gnb, ctx);
    }
}
