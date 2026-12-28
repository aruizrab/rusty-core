//! Any octets that claim to be a GTP-U packet, or the IP packet in one, and
//! pings and UDP datagrams with any content.
#![no_main]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use libfuzzer_sys::fuzz_target;
use rusty_core_codec::{
    icmp::{Echo, EchoKind},
    load::LoadPacket,
    router::{Advertisement, Solicitation},
    traffic::{IpHeader, Ipv4Header},
    udp::Datagram,
};

#[path = "../../crates/pure/codec/tests/common/gtpu_oracle.rs"]
mod gtpu_oracle;

// Without a look at memory, because decoding takes none. A test makes sure of that.
fuzz_target!(|octets: &[u8]| {
    gtpu_oracle::check(octets);
    let _ = Ipv4Header::decode(octets);
    let _ = IpHeader::decode(octets);
    let _ = Solicitation::decode(octets);
    let _ = Advertisement::decode(octets);
    let _ = Echo::decode(octets);
    let _ = LoadPacket::decode(octets);
    let _ = Datagram::decode(octets);
    check_ping(octets);
});

/// Makes a ping and a datagram of the octets, because hardly any octets have the right checksums.
fn check_ping(octets: &[u8]) {
    let Some(([s1, s2, s3, s4, d1, d2, d3, d4, i1, i2, n1, n2], data)) = octets.split_first_chunk()
    else {
        return;
    };
    let source = Ipv4Addr::from([*s1, *s2, *s3, *s4]);
    let destination = Ipv4Addr::from([*d1, *d2, *d3, *d4]);
    let [i, n] = [[*i1, *i2], [*n1, *n2]].map(u16::from_be_bytes);
    check_ends(source.into(), destination.into(), [i, n], data);
    let [source, destination] = [source, destination].map(v6);
    check_ends(source.into(), destination.into(), [i, n], data);
    let prefix = 0x2001_0DB8 << 96 | u128::from(u32::from_be_bytes([*d1, *d2, *d3, *d4])) << 64;
    let answer = Advertisement {
        source,
        destination,
        prefix: Ipv6Addr::from_bits(prefix),
    };
    let packet = answer.encode().expect("it is short");
    // Others than those of a link do not come from a router.
    let expected = source.is_unicast_link_local().then_some(answer);
    assert_eq!(Advertisement::decode(&packet), expected);
}

/// An address of a link, or of documentation, depending on the first bit.
fn v6(address: Ipv4Addr) -> Ipv6Addr {
    let bits = address.to_bits();
    let start = if bits >> 31 == 0 {
        0xFE80 << 112
    } else {
        0x2001_0DB8 << 96
    };
    Ipv6Addr::from_bits(start | u128::from(bits))
}

fn check_ends(source: IpAddr, destination: IpAddr, [identifier, sequence]: [u16; 2], data: &[u8]) {
    let ping = Echo {
        kind: EchoKind::Request,
        source,
        destination,
        identifier,
        sequence,
        data,
    };
    for echo in [ping, ping.reply()] {
        let packet = echo.encode().expect("the input is short");
        assert_eq!(Echo::decode(&packet), Some(echo));
    }
    let datagram = Datagram {
        source: SocketAddr::new(source, identifier),
        destination: SocketAddr::new(destination, sequence),
        data,
    };
    let packet = datagram.encode().expect("the input is short");
    assert_eq!(Datagram::decode(&packet), Some(datagram));
}
