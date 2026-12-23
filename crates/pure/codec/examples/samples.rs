//! Prints one message of every kind as a line of hexadecimal digits, for
//! `scripts/check-wireshark.sh`. NAS messages are inside an NGAP message.

#[path = "../tests/common/samples.rs"]
#[allow(
    dead_code,
    clippy::unwrap_used,
    reason = "shared with the tests, where these are fine"
)]
mod samples;

use rusty_core_codec::ngap::{DownlinkNasTransport, Message, NasPdu};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let nas = samples::nas().into_iter().map(|message| {
        let message = DownlinkNasTransport {
            amf_ue_id: 1.try_into()?,
            ran_ue_id: 1.into(),
            nas: NasPdu(message.encode()?),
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
