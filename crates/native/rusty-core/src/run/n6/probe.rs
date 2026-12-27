//! Finds out sooner that a packet for a phone got lost.
//!
//! smoltcp sends a packet again when the phone has confirmed the one before it three more times,
//! or after a second (IETF RFC 6298). Few packets are on the way after a loss, so the phone does
//! not confirm often enough, and nearly each further loss takes that second. But an answer is
//! overdue after two round trips already (IETF RFC 8985 §7.2). Then this repeats what the phone
//! confirmed last, in its name.

use std::net::SocketAddrV4;
use std::time::Duration;

use smoltcp::phy::ChecksumCapabilities;
use smoltcp::wire::{
    IpProtocol, Ipv4Packet, Ipv4Repr, TcpControl, TcpPacket, TcpRepr, TcpSeqNumber,
};

/// How long an answer is not overdue, because clocks and threads are not exact.
const SHORTEST: Duration = Duration::from_millis(10);
/// How long a phone may wait before it confirms a single packet. Linux waits up to 200 ms.
const LONGEST_DELAY: Duration = Duration::from_millis(200);
/// How often to ask in a row, each time after twice as long. Then smoltcp has to find out.
const TRIES: u32 = 4;

/// What was sent to the phone, and what the phone confirmed.
#[derive(Default)]
pub(super) struct Probe {
    /// The end of what was sent.
    sent: Option<TcpSeqNumber>,
    /// The end of the data in it. smoltcp sends only data again when it is asked. If there is only
    /// the end of the connection, it would stop to send that at all.
    data: Option<TcpSeqNumber>,
    heard: Option<Heard>,
    /// What has to be confirmed to know how long a round trip takes, and when it was sent.
    measures: Option<(TcpSeqNumber, Duration)>,
    /// How long a round trip takes on average.
    round_trip: Option<Duration>,
    /// Since when nothing more was confirmed.
    since: Duration,
    tries: u32,
}

/// What the last packet of the phone said.
struct Heard {
    /// The number after it.
    next: TcpSeqNumber,
    confirmed: TcpSeqNumber,
    window: u16,
}

impl Probe {
    /// A packet goes to the phone.
    pub(super) fn sent(&mut self, packet: &[u8], now: Duration) {
        let ends = tcp(packet, |tcp| {
            let end = tcp.seq_number() + tcp.segment_len();
            (end, end - usize::from(tcp.fin()), tcp.segment_len())
        });
        let Some((end, data, 1..)) = ends else {
            return;
        };
        if !self.is_waiting() {
            self.since = now;
        }
        if self.sent.is_some_and(|sent| end <= sent) {
            // The answer could be to the first one or to this one (IETF RFC 6298 §3).
            self.measures = None;
            return;
        }
        self.sent = Some(end);
        self.data = Some(data);
        self.measures.get_or_insert((end, now));
    }

    /// A packet comes from the phone.
    pub(super) fn heard(&mut self, packet: &[u8], now: Duration) {
        let heard = tcp(packet, |tcp| {
            let heard = Heard {
                next: tcp.seq_number() + tcp.segment_len(),
                confirmed: tcp.ack_number(),
                window: tcp.window_len(),
            };
            (tcp.ack() && !tcp.rst()).then_some((heard, tcp.segment_len()))
        });
        let Some((heard, length)) = heard.flatten() else {
            return;
        };
        // It cannot confirm what was not sent, and an older packet can come late.
        let is_older = self.heard.as_ref().is_some_and(|before| {
            heard.confirmed < before.confirmed
                || heard.confirmed == before.confirmed && heard.next < before.next
        });
        if self.sent.is_none_or(|sent| heard.confirmed > sent) || is_older {
            return;
        }
        let before = self.heard.as_ref().map(|heard| heard.confirmed);
        let is_more = before != Some(heard.confirmed);
        if is_more {
            self.tries = 0;
            if let Some((end, sent)) = self.measures
                && heard.confirmed >= end
            {
                let took = now.saturating_sub(sent);
                let average = |before| (before * 7 + took) / 8;
                self.round_trip = Some(self.round_trip.map_or(took, average));
                self.measures = None;
            }
        }
        // Without data, it says that something else has arrived.
        if is_more || length == 0 {
            self.since = now;
        }
        self.heard = Some(heard);
    }

    /// Whether the phone has not confirmed all data.
    fn is_waiting(&self) -> bool {
        self.heard
            .as_ref()
            .is_some_and(|heard| self.data.is_some_and(|data| heard.confirmed < data))
    }

    /// When an answer of the phone is overdue.
    pub(super) fn due(&self, longest: usize) -> Option<Duration> {
        let heard = self.heard.as_ref()?;
        // smoltcp has its own way to ask for room.
        if !self.is_waiting() || heard.window == 0 || self.tries == TRIES {
            return None;
        }
        let mut patience = (self.round_trip? * 2).max(SHORTEST);
        if self.data? - heard.confirmed <= longest {
            patience += LONGEST_DELAY;
        }
        Some(self.since + patience * 2_u32.pow(self.tries))
    }

    /// Packets in the name of the phone, after which smoltcp sends the first one again that the
    /// phone did not confirm.
    pub(super) fn ask(
        &mut self,
        phone: SocketAddrV4,
        host: SocketAddrV4,
        now: Duration,
    ) -> Vec<Vec<u8>> {
        let Some(heard) = &self.heard else {
            return Vec::new();
        };
        self.tries += 1;
        self.since = now;
        self.measures = None;
        let say = |window| packet(phone, host, heard.next, heard.confirmed, window);
        // Another window makes it count from the beginning. Going back does not count either.
        let mut packets = vec![say(heard.window ^ 1)];
        packets.extend(std::iter::repeat_n(say(heard.window), 4));
        packets
    }

    /// A packet in the name of the phone that is not of this connection any more. The answer says
    /// where the connection is (IETF RFC 9293 §3.10.7.4). `None` if there is no connection yet.
    pub(super) fn stray(&self, phone: SocketAddrV4, host: SocketAddrV4) -> Option<Vec<u8>> {
        let heard = self.heard.as_ref()?;
        let long_ago = heard.next - (1 << 30);
        Some(packet(phone, host, long_ago, heard.confirmed, heard.window))
    }
}

/// Reads something from the TCP in a packet. `None` if the packet is damaged, because smoltcp
/// drops it then. What it says must not come back in a packet of ours, which is not damaged.
fn tcp<T>(packet: &[u8], read: impl FnOnce(&TcpPacket<&[u8]>) -> T) -> Option<T> {
    let packet = Ipv4Packet::new_checked(packet).ok()?;
    let tcp = TcpPacket::new_checked(packet.payload()).ok()?;
    let (from, to) = (packet.src_addr().into(), packet.dst_addr().into());
    (packet.verify_checksum() && tcp.verify_checksum(&from, &to)).then(|| read(&tcp))
}

/// A packet that confirms something, and says nothing else.
fn packet(
    from: SocketAddrV4,
    to: SocketAddrV4,
    number: TcpSeqNumber,
    confirms: TcpSeqNumber,
    window: u16,
) -> Vec<u8> {
    let tcp = TcpRepr {
        src_port: from.port(),
        dst_port: to.port(),
        control: TcpControl::None,
        seq_number: number,
        ack_number: Some(confirms),
        window_len: window,
        window_scale: None,
        max_seg_size: None,
        sack_permitted: false,
        sack_ranges: [None; 3],
        timestamp: None,
        payload: &[],
    };
    let ip = Ipv4Repr {
        src_addr: *from.ip(),
        dst_addr: *to.ip(),
        next_header: IpProtocol::Tcp,
        payload_len: tcp.buffer_len(),
        hop_limit: 64,
    };
    let mut packet = vec![0; ip.buffer_len() + tcp.buffer_len()];
    let checksums = ChecksumCapabilities::default();
    let mut whole = Ipv4Packet::new_unchecked(&mut packet);
    ip.emit(&mut whole, &checksums);
    let mut part = TcpPacket::new_unchecked(whole.payload_mut());
    tcp.emit(
        &mut part,
        &(*from.ip()).into(),
        &(*to.ip()).into(),
        &checksums,
    );
    packet
}
