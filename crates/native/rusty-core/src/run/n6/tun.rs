//! Carries packets of phones to and from the kernel, through a TUN device (ADR 16).
//!
//! Somebody who may do it makes the device, for the user of this program. So the program itself
//! needs no right.

use std::fs;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, poll};
use rusty_core_codec::traffic::Ipv4Header;
use tun_rs::{DeviceBuilder, SyncDevice};

use super::super::inbox::Inbox;
use super::{LONGEST, PATIENCE, Unsupported};

/// An IPv4 header without options, in 32-bit words, after the version.
const PLAIN: u8 = 0x45;
/// How long reading rests after an error, which may be over soon.
const PAUSE: Duration = Duration::from_millis(100);
/// In the flags of a device of Linux: it is up (`IFF_UP`).
const UP: u32 = 1;

/// A TUN device that somebody made for this program.
pub(super) struct Device {
    name: String,
    /// Another one if somebody deletes the device and makes it again.
    current: Mutex<Arc<SyncDevice>>,
}

impl Device {
    pub(super) fn open(name: &str) -> Result<Self, String> {
        Ok(Self {
            name: name.to_owned(),
            current: Mutex::new(Self::connect(name)?),
        })
    }

    fn connect(name: &str) -> Result<Arc<SyncDevice>, String> {
        // A program with enough rights would make a new one, and no packet would find it.
        let flags = |file: &str| {
            let text = fs::read_to_string(format!("/sys/class/net/{name}/{file}")).ok()?;
            u32::from_str_radix(text.trim().strip_prefix("0x")?, 16).ok()
        };
        let help = "To solve it, see docs/run.md";
        if flags("tun_flags").is_none() {
            return Err(format!("there is no TUN device {name}. {help}"));
        }
        if flags("flags").is_none_or(|flags| flags & UP == 0) {
            return Err(format!("the TUN device {name} is not up. {help}"));
        }
        let device = DeviceBuilder::new()
            .name(name)
            .inherit_enable_state()
            .build_sync()
            .and_then(|device| device.set_nonblocking(true).map(|()| device));
        device
            .map(Arc::new)
            .map_err(|error| format!("cannot use the TUN device {name}: {error}. {help}"))
    }

    /// The packet has to be one of IPv4.
    pub(super) fn send(&self, packet: &[u8]) -> Result<(), Unsupported> {
        let packet = without_options(packet)?;
        let device = Arc::clone(&self.current());
        drop(device.send(packet));
        Ok(())
    }

    fn current(&self) -> MutexGuard<'_, Arc<SyncDevice>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads packets for phones into `inbox` until the core ends.
    pub(super) fn read(&self, inbox: &Inbox) {
        let mut buffer = vec![0; usize::from(u16::MAX)];
        let mut device = Arc::clone(&self.current());
        let mut is_gone = false;
        while inbox.is_open() {
            match device.recv(&mut buffer) {
                Ok(length) => {
                    let packet = &buffer[..length];
                    if is_for_phone(packet) {
                        inbox.add_n6(packet.to_vec());
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    let mut waiting = [PollFd::new(&*device, PollFlags::IN)];
                    if poll(&mut waiting, Some(&PATIENCE)).is_err() {
                        thread::sleep(PAUSE);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    let name = &self.name;
                    if !is_gone {
                        is_gone = true;
                        inbox.note_n6(format!(
                            "the TUN device {name} does not work any more: {error}. Make it again, \
                             see docs/run.md"
                        ));
                    }
                    thread::sleep(PAUSE);
                    if let Ok(new) = Self::connect(name) {
                        is_gone = false;
                        device = Arc::clone(&new);
                        *self.current() = new;
                        inbox.note_n6(format!("the TUN device {name} works again"));
                    }
                }
            }
        }
    }
}

/// With options, a sender could choose a way through hosts that are closed.
fn without_options(packet: &[u8]) -> Result<&[u8], Unsupported> {
    if packet.first() == Some(&PLAIN) {
        Ok(packet)
    } else {
        Err(Unsupported)
    }
}

/// The kernel also sends what it tells or asks every neighbor.
fn is_for_phone(packet: &[u8]) -> bool {
    packet.len() <= LONGEST
        && Ipv4Header::decode(packet).is_some_and(|header| !header.destination.is_multicast())
}

#[cfg(test)]
mod tests {
    use rusty_core_codec::icmp::{Echo, EchoKind};

    use super::*;

    #[test]
    fn a_device_has_to_be_there() {
        let missing = Device::open("no-such-device").err().unwrap();
        assert!(missing.starts_with("there is no TUN device no-such-device"));
        // This one is no TUN device.
        let other = Device::open("lo").err().unwrap();
        assert!(other.starts_with("there is no TUN device lo"));
    }

    #[test]
    fn packets_with_options_do_not_leave() {
        let plain = [0x45; 24];
        assert_eq!(without_options(&plain), Ok(&plain[..]));
        // Its header is one word longer.
        assert_eq!(without_options(&[0x46; 24]), Err(Unsupported));
        assert_eq!(without_options(&[]), Err(Unsupported));
    }

    #[test]
    fn only_packets_for_one_phone_get_in() {
        let to = |destination: [u8; 4], length| {
            let echo = Echo {
                kind: EchoKind::Request,
                source: [192, 0, 2, 1].into(),
                destination: destination.into(),
                identifier: 1,
                sequence: 1,
                data: &vec![0; length],
            };
            echo.encode().unwrap()
        };
        assert!(is_for_phone(&to([10, 0, 0, 1], 0)));
        assert!(is_for_phone(&to([10, 0, 0, 1], LONGEST - 28)));
        assert!(!is_for_phone(&to([10, 0, 0, 1], LONGEST - 27)));
        assert!(!is_for_phone(&to([224, 0, 0, 22], 0)));
        assert!(!is_for_phone(&[0x60; 40]), "IPv6");
    }
}
