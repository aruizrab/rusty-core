//! Prints one message of every kind for user traffic, for
//! `scripts/check-wireshark.sh`: the protocol, and hexadecimal digits.

#[path = "../tests/common/user_traffic.rs"]
#[expect(
    clippy::unwrap_used,
    clippy::wildcard_imports,
    reason = "shared with the tests"
)]
mod user_traffic;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for message in user_traffic::pfcp() {
        print("pfcp", &message.encode()?);
    }
    for packet in user_traffic::gtpu() {
        print("gtpu", &packet.encode()?);
    }
    Ok(())
}

fn print(protocol: &str, octets: &[u8]) {
    let digits: Vec<_> = octets.iter().map(|octet| format!("{octet:02x}")).collect();
    println!("{protocol} {}", digits.join(" "));
}
