//! Prints one message of every kind as a line of hexadecimal digits, for
//! `scripts/check-wireshark.sh`, after the name of its protocol. NAS messages are inside an NGAP message, once in
//! the open and once protected without encryption. Those that can start a connection
//! are there a third time, protected for that. Session messages are inside a NAS
//! message. What a gNB tells the next one about a phone is there on its own.
//!
//! With the argument `long`, it prints only an NGAP message that is so long that the encoding
//! splits it into fragments (X.691 §11.9.3.8), for `scripts/fuzz.sh`.

#[path = "../tests/common/samples.rs"]
#[expect(
    clippy::unwrap_used,
    reason = "shared with the tests, where these are fine"
)]
mod samples;

use rusty_core_codec::{
    nas::{DlNasTransport, Message as Nas, NasContainer, SecurityContext, Side},
    ngap::{DownlinkNasTransport, Message, NasPdu},
    rrc,
};
use rusty_core_crypto::{NasAlgorithm, key::KAmf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("long") {
        print("ngap", &downlink(vec![0; 16 * 1024])?.encode()?);
        return Ok(());
    }
    let k_amf = KAmf::from_bytes(samples::KEY);
    let mut security = SecurityContext::new(Side::Network, &k_amf, NasAlgorithm::Null);
    let mut nas = Vec::new();
    let sessions = samples::sm().into_iter().map(|message| {
        let transport = DlNasTransport {
            session: message.session.ok_or("a sample without a session")?,
            payload: NasContainer(message.encode()?),
            cause: None,
            back_off: None,
        };
        Ok::<_, Box<dyn std::error::Error>>(transport.into())
    });
    for message in samples::nas().into_iter().map(Ok).chain(sessions) {
        let message = message?;
        nas.push(message.encode()?);
        nas.push(security.protect(&message)?);
        match message {
            Nas::RegistrationRequest(request) => nas.push(security.protect_initial(request)?),
            Nas::DeregistrationRequest(request) => nas.push(security.protect_initial(request)?),
            Nas::ServiceRequest(request) => nas.push(security.protect_initial(request)?),
            _ => {}
        }
    }
    let nas = nas.into_iter().map(downlink);
    for message in samples::ngap().into_iter().map(Ok).chain(nas) {
        print("ngap", &message?.encode()?);
    }
    for message in samples::xnap() {
        print("xnap", &message.encode()?);
    }
    for can_use_two in [false, true] {
        print("nr-rrc", rrc::handover_preparation(can_use_two));
    }
    Ok(())
}

/// An NGAP message with this NAS message inside.
fn downlink(nas: Vec<u8>) -> Result<Message, Box<dyn std::error::Error>> {
    let message = DownlinkNasTransport {
        restrictions: None,
        amf_ue_id: 1.try_into()?,
        ran_ue_id: 1.into(),
        nas: NasPdu(nas),
        allowed_slices: None,
    };
    Ok(message.into())
}

fn print(protocol: &str, octets: &[u8]) {
    print!("{protocol}");
    for octet in octets {
        print!(" {octet:02x}");
    }
    println!();
}
