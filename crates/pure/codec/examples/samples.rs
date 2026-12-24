//! Prints one message of every kind as a line of hexadecimal digits, for
//! `scripts/check-wireshark.sh`. NAS messages are inside an NGAP message, once in
//! the open and once protected without encryption. The one that can start a connection
//! is there a third time, protected for that.

#[path = "../tests/common/samples.rs"]
#[allow(
    dead_code,
    clippy::unwrap_used,
    reason = "shared with the tests, where these are fine"
)]
mod samples;

use rusty_core_codec::{
    nas::{Message as Nas, SecurityContext, Side},
    ngap::{DownlinkNasTransport, Message, NasPdu},
};
use rusty_core_crypto::{NasAlgorithm, key::KAmf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let k_amf = KAmf::from_bytes(samples::KEY);
    let mut security = SecurityContext::new(Side::Network, &k_amf, NasAlgorithm::Null);
    let mut nas = Vec::new();
    for message in samples::nas() {
        nas.push(message.encode()?);
        nas.push(security.protect(&message)?);
        if let Nas::RegistrationRequest(request) = message {
            nas.push(security.protect_initial(&request)?);
        }
    }
    let nas = nas.into_iter().map(|octets| {
        let message = DownlinkNasTransport {
            amf_ue_id: 1.try_into()?,
            ran_ue_id: 1.into(),
            nas: NasPdu(octets),
            allowed_slices: None,
        };
        Ok::<_, Box<dyn std::error::Error>>(Message::from(message))
    });
    for message in samples::ngap().into_iter().map(Ok).chain(nas) {
        for octet in message?.encode()? {
            print!("{octet:02x} ");
        }
        println!();
    }
    Ok(())
}
