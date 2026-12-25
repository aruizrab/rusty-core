use core::{fmt, time::Duration};

use serde::{Deserialize, Serialize};

use crate::packet::{COMMON_HEADER_LEN, Data};

/// How an endpoint behaves. The defaults of its times and counts are those that
/// RFC 9260 §16 recommends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Whether peers may open associations.
    pub accepts: bool,
    /// How many associations there can be. Peers beyond that are refused.
    pub max_associations: usize,
    /// How many streams to offer in each direction. The peer can ask for fewer.
    pub streams: u16,
    /// The longest packet to send, without the header of IP. Cookies of a peer can make a
    /// packet longer.
    pub max_packet: u16,
    /// The longest message to send or accept. `send_buffer` has to hold one with its
    /// chunks, and `receive_window` two, or else a long one would stop at every few chunks.
    pub max_message: usize,
    /// Octets of chunks, sent or not, that can wait for an acknowledgement.
    pub send_buffer: usize,
    /// Octets of messages of a peer that can wait for missing parts or messages before
    /// them.
    pub receive_window: u32,
    /// Time to wait for an answer before the first one was measured.
    pub initial_timeout: Duration,
    /// The shortest time to wait for an answer.
    pub min_timeout: Duration,
    /// The longest time to wait for an answer.
    pub max_timeout: Duration,
    /// How many packets to send at once.
    pub max_burst: u32,
    /// How long a peer may take to return its cookie.
    pub cookie_lifetime: Duration,
    /// How often in a row a peer may fail to answer before the association ends.
    pub max_failures: u32,
    /// How often in a row a path may fail before another one takes over.
    pub max_path_failures: u32,
    /// How often to repeat each step of opening an association.
    pub max_setup_retries: u32,
    /// How long a path stays quiet before it is tested.
    pub heartbeat_interval: Duration,
    /// How long an acknowledgement may wait for more to acknowledge.
    pub acknowledgement_delay: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            accepts: true,
            max_associations: 1024,
            streams: 16,
            // Every link for IPv6 carries packets of 1,280 octets (RFC 8200 §5), and its
            // header takes 40.
            max_packet: 1240,
            max_message: 128 * 1024, // The limit that the codec has for NGAP.
            send_buffer: 1024 * 1024,
            receive_window: 256 * 1024,
            initial_timeout: Duration::from_secs(1),
            min_timeout: Duration::from_secs(1),
            max_timeout: Duration::from_mins(1),
            max_burst: 4,
            cookie_lifetime: Duration::from_mins(1),
            max_failures: 10,
            max_path_failures: 5,
            max_setup_retries: 8,
            heartbeat_interval: Duration::from_secs(30),
            acknowledgement_delay: Duration::from_millis(200),
        }
    }
}

/// Why an [`Endpoint`](crate::Endpoint) cannot be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidConfig {
    /// There is no address, or one that is not for a single host.
    Address,
    /// The port is zero.
    Port,
    /// `streams` is zero.
    Streams,
    /// `max_packet` is less than 512 octets.
    MaxPacket,
    /// `max_message` is zero.
    MaxMessage,
    /// `send_buffer` has no room for a message of `max_message` octets.
    SendBuffer,
    /// `receive_window` is less than the 1,500 octets of RFC 9260 §3.3.2, or than twice
    /// `max_message`.
    ReceiveWindow,
    /// A time to wait for an answer is zero, or they are not in order.
    Timeout,
    /// `max_burst` is zero.
    MaxBurst,
    /// `acknowledgement_delay` is more than the 500 ms of RFC 9260 §6.2.
    AcknowledgementDelay,
}

impl fmt::Display for InvalidConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Address => "needs addresses, and each has to be of a single host",
            Self::Port => "needs a port",
            Self::Streams => "needs at least one stream",
            Self::MaxPacket => "packets need at least 512 octets",
            Self::MaxMessage => "messages need at least one octet",
            Self::SendBuffer => "the send buffer needs room for the longest message",
            Self::ReceiveWindow => {
                "the receive window needs at least 1500 octets, and twice the longest message"
            }
            Self::Timeout => "the timeouts have to be above zero and in order",
            Self::MaxBurst => "needs at least one packet at once",
            Self::AcknowledgementDelay => "an acknowledgement can wait for at most 500 ms",
        })
    }
}

impl core::error::Error for InvalidConfig {}

impl Config {
    pub(crate) fn check(&self) -> Result<(), InvalidConfig> {
        let timeouts = [
            Duration::from_nanos(1),
            self.min_timeout,
            self.initial_timeout,
            self.max_timeout,
        ];
        let problem = if self.streams == 0 {
            InvalidConfig::Streams
        } else if self.max_packet < 512 {
            InvalidConfig::MaxPacket
        } else if self.max_message == 0 {
            InvalidConfig::MaxMessage
        } else if self.buffer_for(self.max_message) > self.send_buffer {
            InvalidConfig::SendBuffer
        } else if self.receive_window < crate::endpoint::MIN_WINDOW
            || self.receive_window as usize / 2 < self.max_message
        {
            InvalidConfig::ReceiveWindow
        } else if !timeouts.is_sorted() {
            InvalidConfig::Timeout
        } else if self.max_burst == 0 {
            InvalidConfig::MaxBurst
        } else if self.acknowledgement_delay > Duration::from_millis(500) {
            InvalidConfig::AcknowledgementDelay
        } else {
            return Ok(());
        };
        Err(problem)
    }

    /// The most octets of DATA chunks that fit in a packet (PMDCS in RFC 9260).
    pub(crate) fn max_chunks(&self) -> usize {
        let room = usize::from(self.max_packet) - COMMON_HEADER_LEN;
        room - room % 4
    }

    /// Octets of the chunks that carry a message.
    pub(crate) fn buffer_for(&self, message: usize) -> usize {
        let headers = message.div_ceil(self.max_payload()) * Data::encoded_len(0);
        message.saturating_add(headers)
    }

    /// The most octets of a message that one chunk carries.
    pub(crate) fn max_payload(&self) -> usize {
        self.max_chunks() - Data::HEADER_LEN
    }
}
