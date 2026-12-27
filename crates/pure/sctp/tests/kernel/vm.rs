//! A virtual machine with the SCTP of the Linux kernel, and the two links to it.

use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

/// The numbers of the protocols above IP.
pub(crate) const SCTP: u8 = 132;
pub(crate) const UDP: u8 = 17;
pub(crate) const ICMP: u8 = 1;
/// The type of a ping (RFC 792).
const ECHO_REQUEST: u8 = 8;
const IPV4: [u8; 2] = [0x08, 0x00];
const IPV6: [u8; 2] = [0x86, 0xDD];

/// What comes out of the machine.
pub(crate) enum Output {
    /// A line that a program in it has printed.
    Line(String),
    /// A packet of SCTP or UDP, or a ping over IPv4.
    Packet(IpPacket),
}

/// A packet with its addresses.
pub(crate) struct IpPacket {
    /// [`SCTP`], [`UDP`] or [`ICMP`].
    pub(crate) protocol: u8,
    pub(crate) from: IpAddr,
    pub(crate) to: IpAddr,
    pub(crate) octets: Vec<u8>,
}

pub(crate) struct Vm {
    machine: Child,
    commands: ChildStdin,
    links: [UnixDatagram; 2],
    directory: PathBuf,
    pub(crate) output: Receiver<Output>,
}

impl Vm {
    pub(crate) fn start(name: &str, has_module: bool) -> Self {
        let files = std::env::var("SCTP_VM").expect("scripts/check-sctp.sh runs these tests");
        let files = PathBuf::from(files);
        let directory =
            std::env::temp_dir().join(format!("rusty-core-sctp-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let (sender, output) = channel();
        let mut qemu = Command::new("qemu-system-x86_64");
        // Its files have to fit in half of the memory, and the programs of `rusty-core` are most of them.
        qemu.args(["-accel", "kvm", "-accel", "tcg", "-cpu", "max", "-m", "512"])
            .args(["-nodefaults", "-no-user-config", "-display", "none"])
            .args(["-no-reboot", "-kernel"])
            .arg(files.join("kernel"))
            .arg("-initrd")
            .arg(files.join("files"))
            .arg("-append")
            // What the kernel does not know, it passes to init.sh.
            .arg(format!("console=ttyS0 panic=-1 quiet sctp={has_module}"))
            .args(["-serial", "file:kernel.log", "-serial", "stdio"]);
        let links = [0, 1].map(|link| {
            let socket = UnixDatagram::bind(directory.join(format!("our-{link}"))).unwrap();
            read_frames(socket.try_clone().unwrap(), sender.clone());
            qemu.arg("-netdev")
                .arg(format!(
                    "dgram,id=link{link},local.type=unix,local.path=its-{link},\
                     remote.type=unix,remote.path=our-{link}"
                ))
                .arg("-device")
                .arg(format!(
                    "virtio-net-pci,netdev=link{link},romfile=,mac=52:54:00:00:00:0{link}"
                ));
            socket
        });
        let mut machine = qemu
            .current_dir(&directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("needs qemu-system-x86_64");
        let commands = machine.stdin.take().unwrap();
        let printed = BufReader::new(machine.stdout.take().unwrap()).lines();
        thread::spawn(move || {
            for line in printed.map_while(Result::ok) {
                if sender.send(Output::Line(line)).is_err() {
                    return;
                }
            }
        });
        Self {
            machine,
            commands,
            links,
            directory,
            output,
        }
    }

    /// Runs a command of a shell.
    pub(crate) fn run(&mut self, command: &str) {
        writeln!(self.commands, "{command}").unwrap();
    }

    /// Puts a packet on the link of its destination.
    pub(crate) fn send(&self, packet: &IpPacket) {
        let link = link_of(packet.to);
        // The address of the interface, one that nobody has, and what follows.
        let mut frame = vec![0x52, 0x54, 0, 0, 0, u8::try_from(link).unwrap()];
        frame.extend([0x52, 0x54, 0, 0, 1, 0]);
        let length = u16::try_from(packet.octets.len()).unwrap();
        match (packet.from, packet.to) {
            (IpAddr::V4(from), IpAddr::V4(to)) => {
                frame.extend(IPV4);
                let mut header = vec![0x45, 0]; // RFC 791 §3.1.
                header.extend((length + 20).to_be_bytes());
                header.extend([0, 0, 0x40, 0, 64, packet.protocol, 0, 0]);
                header.extend(from.octets());
                header.extend(to.octets());
                let (pairs, _) = header.as_chunks::<2>();
                let sum: u32 = pairs
                    .iter()
                    .map(|&it| u32::from(u16::from_be_bytes(it)))
                    .sum();
                let sum = (sum >> 16) + (sum & 0xFFFF);
                let sum = u16::try_from((sum >> 16) + (sum & 0xFFFF)).unwrap();
                header[10..12].copy_from_slice(&(!sum).to_be_bytes());
                frame.extend(header);
            }
            (IpAddr::V6(from), IpAddr::V6(to)) => {
                frame.extend(IPV6);
                frame.extend([0x60, 0, 0, 0]); // RFC 8200 §3.
                frame.extend(length.to_be_bytes());
                frame.extend([packet.protocol, 64]);
                frame.extend(from.octets());
                frame.extend(to.octets());
            }
            _ => panic!("two families in one packet"),
        }
        frame.extend(&packet.octets);
        // The machine may not be ready yet, or have ended. A network loses packets too.
        let to = self.directory.join(format!("its-{link}"));
        drop(self.links[link].send_to(&frame, to));
    }

    /// What the kernel has said.
    pub(crate) fn log(&self) -> String {
        std::fs::read_to_string(self.directory.join("kernel.log")).unwrap_or_default()
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        drop(self.machine.kill());
        drop(self.machine.wait());
        drop(std::fs::remove_dir_all(&self.directory));
    }
}

/// Which of the two links an address belongs to.
pub(crate) fn link_of(address: IpAddr) -> usize {
    match address {
        IpAddr::V4(address) => usize::from(address.octets()[0] != 192),
        IpAddr::V6(address) => usize::from(address.segments()[2] != 1),
    }
}

fn read_frames(link: UnixDatagram, sender: Sender<Output>) {
    thread::spawn(move || {
        let mut frame = [0; 2048];
        while let Ok(length) = link.recv(&mut frame) {
            if let Some(packet) = read_frame(&frame[..length])
                && sender.send(Output::Packet(packet)).is_err()
            {
                return;
            }
        }
    });
}

/// Reads an Ethernet frame, if there is something in it that [`Output`] has.
fn read_frame(frame: &[u8]) -> Option<IpPacket> {
    let (header, rest) = frame.split_first_chunk::<14>()?;
    let kind = [header[12], header[13]];
    if kind == IPV4 {
        let (header, rest) = rest.split_first_chunk::<20>()?;
        assert_eq!(header[0], 0x45, "no options");
        assert_eq!(header[6] & 0x3F, 0, "no fragments");
        let length = usize::from(u16::from_be_bytes([header[2], header[3]]));
        let address = |at: usize| header[at..at + 4].try_into().map(<[u8; 4]>::into);
        let addresses: [Ipv4Addr; 2] = [address(12).ok()?, address(16).ok()?];
        let is_ping = header[9] == ICMP && rest.first() == Some(&ECHO_REQUEST);
        ([SCTP, UDP].contains(&header[9]) || is_ping).then_some(IpPacket {
            protocol: header[9],
            from: addresses[0].into(),
            to: addresses[1].into(),
            octets: rest.get(..length - 20)?.to_vec(),
        })
    } else if kind == IPV6 {
        let (header, rest) = rest.split_first_chunk::<40>()?;
        let length = usize::from(u16::from_be_bytes([header[4], header[5]]));
        let address = |at: usize| header[at..at + 16].try_into().map(<[u8; 16]>::into);
        let addresses: [Ipv6Addr; 2] = [address(8).ok()?, address(24).ok()?];
        [SCTP, UDP].contains(&header[6]).then_some(IpPacket {
            protocol: header[6],
            from: addresses[0].into(),
            to: addresses[1].into(),
            octets: rest.get(..length)?.to_vec(),
        })
    } else {
        None
    }
}
