//! Names and addresses of nodes, sessions, tunnels and phones (TS 29.244 §8.2).

use alloc::string::String;
use core::net::{Ipv4Addr, Ipv6Addr};

use oxirush_pfcp as wire;
use rusty_core_types::Teid;
use serde::{Deserialize, Serialize};

use super::{DestinationInterface, NetworkInstance};
use crate::pfcp::element::{Element, Notes, Value};

/// The address of a node: IPv4, IPv6 or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Addresses {
    /// Only IPv4.
    V4(Ipv4Addr),
    /// Only IPv6.
    V6(Ipv6Addr),
    /// Both.
    Both(Ipv4Addr, Ipv6Addr),
}

impl Addresses {
    fn new(v4: Option<Ipv4Addr>, v6: Option<Ipv6Addr>) -> Option<Self> {
        Some(match (v4, v6) {
            (Some(v4), None) => Self::V4(v4),
            (None, Some(v6)) => Self::V6(v6),
            (Some(v4), Some(v6)) => Self::Both(v4, v6),
            (None, None) => return None,
        })
    }

    /// The IPv4 address, if there is one.
    #[must_use]
    pub const fn v4(self) -> Option<Ipv4Addr> {
        match self {
            Self::V4(v4) | Self::Both(v4, _) => Some(v4),
            Self::V6(_) => None,
        }
    }

    /// The IPv6 address, if there is one.
    #[must_use]
    pub const fn v6(self) -> Option<Ipv6Addr> {
        match self {
            Self::V6(v6) | Self::Both(_, v6) => Some(v6),
            Self::V4(_) => None,
        }
    }
}

/// Which addresses the user plane function has to choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Family {
    /// One of IPv4.
    V4,
    /// One of IPv6.
    V6,
    /// One of each.
    Both,
}

impl Family {
    const fn new(v4: bool, v6: bool) -> Option<Self> {
        Some(match (v4, v6) {
            (true, false) => Self::V4,
            (false, true) => Self::V6,
            (true, true) => Self::Both,
            (false, false) => return None,
        })
    }

    const fn v4(self) -> bool {
        matches!(self, Self::V4 | Self::Both)
    }

    const fn v6(self) -> bool {
        matches!(self, Self::V6 | Self::Both)
    }
}

/// Name of a node (TS 29.244 §8.2.38).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeId {
    /// An IPv4 address.
    Ipv4(Ipv4Addr),
    /// An IPv6 address.
    Ipv6(Ipv6Addr),
    /// A domain name, such as `upf.example`.
    Name(String),
}

impl Value for NodeId {
    type Wire = wire::NodeId;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        let id = wire.effective()?;
        Some(match id {
            wire::NodeId::Ipv4(address) => Self::Ipv4(address),
            wire::NodeId::Ipv6(address) => Self::Ipv6(address),
            id => Self::Name(id.fqdn()?),
        })
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        Some(match self {
            Self::Ipv4(address) => wire::NodeId::Ipv4(*address),
            Self::Ipv6(address) => wire::NodeId::Ipv6(*address),
            Self::Name(name) => wire::NodeId::from_fqdn(name)?,
        })
    }
}

/// Name of a session, chosen by the function that receives messages with it. 0 stands
/// for a session whose name is not known (TS 29.244 §7.2.2.4.2).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Seid(pub u64);

/// Where a function receives messages about a session (TS 29.244 §8.2.37).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FSeid {
    /// Name of the session.
    pub seid: Seid,
    /// Address of the function.
    pub addresses: Addresses,
}

impl Value for FSeid {
    type Wire = wire::FSeid;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        Some(Self {
            seid: Seid(wire.seid),
            addresses: Addresses::new(wire.ipv4, wire.ipv6)?,
        })
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        let (ipv4, ipv6) = (self.addresses.v4(), self.addresses.v6());
        Some(wire::FSeid {
            v4: ipv4.is_some(),
            v6: ipv6.is_some(),
            seid: self.seid.0,
            ipv4,
            ipv6,
            ..Default::default()
        })
    }
}

/// One end of a tunnel for user traffic (TS 29.244 §8.2.3). It has the same number at
/// both addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Tunnel {
    /// Number of the tunnel at its receiver.
    pub teid: Teid,
    /// Address of the receiver.
    pub addresses: Addresses,
}

impl Value for Tunnel {
    type Wire = wire::FTeid;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        // Only the control plane function can leave the choice open.
        if wire.ch {
            return None;
        }
        Some(Self {
            teid: Teid(wire.teid?),
            addresses: Addresses::new(wire.ipv4, wire.ipv6)?,
        })
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        let (ipv4, ipv6) = (self.addresses.v4(), self.addresses.v6());
        Some(wire::FTeid {
            v4: ipv4.is_some(),
            v6: ipv6.is_some(),
            teid: Some(self.teid.0),
            ipv4,
            ipv6,
            ..Default::default()
        })
    }
}

/// The tunnel that packets arrive in (TS 29.244 §8.2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LocalTunnel {
    /// The control plane function chose it.
    Given(Tunnel),
    /// The user plane function chooses it, and says which in [`CreatedPdr`].
    ///
    /// [`CreatedPdr`]: crate::pfcp::CreatedPdr
    Choose {
        /// Kinds of address that it needs.
        family: Family,
        /// Rules of a request with the same number get the same tunnel.
        same_as: Option<u8>,
    },
}

impl Value for LocalTunnel {
    type Wire = wire::FTeid;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        if !wire.ch {
            return Tunnel::from_wire(wire).map(Self::Given);
        }
        Some(Self::Choose {
            family: Family::new(wire.v4, wire.v6)?,
            same_as: wire.choose_id,
        })
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        match self {
            Self::Given(tunnel) => tunnel.to_wire(),
            Self::Choose { family, same_as } => Some(wire::FTeid {
                ch: true,
                chid: same_as.is_some(),
                v4: family.v4(),
                v6: family.v6(),
                choose_id: *same_as,
                ..Default::default()
            }),
        }
    }
}

/// Which address of a packet is that of the phone (TS 29.244 §8.2.62).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Direction {
    /// The source, so the packet comes from the phone.
    Source,
    /// The destination, so the packet goes to the phone.
    Destination,
}

/// The address of a phone (TS 29.244 §8.2.62).
///
/// The prefix of an IPv6 address has 64 bits. Other lengths need features that
/// [`UpFeatures::IP6PL`](crate::pfcp::UpFeatures::IP6PL) and prefix delegation stand for,
/// and are refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PhoneAddress {
    /// The control plane function chose it.
    Given(Addresses),
    /// The user plane function chooses it, and says which in [`CreatedPdr`].
    ///
    /// [`CreatedPdr`]: crate::pfcp::CreatedPdr
    Choose(Family),
}

/// Packets from or to a phone (TS 29.244 §8.2.62).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PhoneTraffic {
    /// Whether the packets come from the phone or go to it.
    pub direction: Direction,
    /// Address of the phone.
    pub address: PhoneAddress,
}

impl Value for PhoneTraffic {
    type Wire = wire::UeIpAddress;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        // A rule that takes another prefix for one of 64 bits would match the wrong
        // phones.
        let both_ways = wire.v4 && wire.chv4 || wire.v6 && wire.chv6;
        if both_ways || wire.ipv6d || wire.ip6pl {
            return None;
        }
        let given = Addresses::new(wire.ipv4, wire.ipv6).map(PhoneAddress::Given);
        let choose = Family::new(wire.chv4, wire.chv6).map(PhoneAddress::Choose);
        let ((Some(address), None) | (None, Some(address))) = (given, choose) else {
            return None;
        };
        let direction = if wire.sd {
            Direction::Destination
        } else {
            Direction::Source
        };
        Some(Self { direction, address })
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        let sd = self.direction == Direction::Destination;
        Some(match self.address {
            PhoneAddress::Given(addresses) => wire::UeIpAddress {
                sd,
                ..addresses.to_wire()?
            },
            PhoneAddress::Choose(family) => wire::UeIpAddress {
                sd,
                chv4: family.v4(),
                chv6: family.v6(),
                ..Default::default()
            },
        })
    }
}

/// The address that a user plane function chose for a phone (TS 29.244 §8.2.62).
impl Value for Addresses {
    type Wire = wire::UeIpAddress;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        if wire.chv4 || wire.chv6 || wire.ipv6d || wire.ip6pl {
            return None;
        }
        Self::new(wire.ipv4, wire.ipv6)
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        let (ipv4, ipv6) = (self.v4(), self.v6());
        Some(wire::UeIpAddress {
            v4: ipv4.is_some(),
            v6: ipv6.is_some(),
            ipv4,
            ipv6,
            ..Default::default()
        })
    }
}

/// The tunnel to put packets in (TS 29.244 §8.2.56). Other outer headers are not
/// supported, and refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OuterHeaderCreation(pub Tunnel);

impl Value for OuterHeaderCreation {
    type Wire = wire::OuterHeaderCreation;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        let tunnel = Tunnel {
            teid: Teid(wire.teid?),
            addresses: Addresses::new(wire.ipv4, wire.ipv6)?,
        };
        // Spare bits do not matter, but every other header does.
        let only = Self(tunnel).to_wire()?;
        (wire::OuterHeaderCreation {
            spare: 0,
            extra: wire::Octets::default(),
            ..wire.clone()
        } == only)
            .then_some(Self(tunnel))
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        let (ipv4, ipv6) = (self.0.addresses.v4(), self.0.addresses.v6());
        Some(wire::OuterHeaderCreation {
            gtpu_udp_ipv4: ipv4.is_some(),
            gtpu_udp_ipv6: ipv6.is_some(),
            teid: Some(self.0.teid.0),
            ipv4,
            ipv6,
            ..Default::default()
        })
    }
}

/// A node at the other end of tunnels (TS 29.244 §8.2.70).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct TunnelPeer {
    /// Its address.
    pub addresses: Addresses,
    /// On which side it is.
    pub interface: Option<DestinationInterface>,
    /// In which network it is.
    pub network: Option<NetworkInstance>,
}

impl Value for TunnelPeer {
    type Wire = wire::RemoteGtpUPeer;

    fn from_wire(wire: &Self::Wire) -> Option<Self> {
        let interface = match &wire.destination_interface_field {
            Some(octets) => {
                Some(DestinationInterface::read(&octets.0, &mut Notes::default()).ok()?)
            }
            None => None,
        };
        let network = wire.network_instance_field.as_ref();
        Some(Self {
            addresses: Addresses::new(wire.ipv4_address, wire.ipv6_address)?,
            interface,
            network: network.map(|octets| NetworkInstance(octets.0.to_vec())),
        })
    }

    fn to_wire(&self) -> Option<Self::Wire> {
        let (ipv4, ipv6) = (self.addresses.v4(), self.addresses.v6());
        Some(wire::RemoteGtpUPeer {
            v4: ipv4.is_some(),
            v6: ipv6.is_some(),
            di: self.interface.is_some(),
            ni: self.network.is_some(),
            ipv4_address: ipv4,
            ipv6_address: ipv6,
            destination_interface_field: self
                .interface
                .map(|interface| wire::Lv16([interface as u8][..].into())),
            network_instance_field: self
                .network
                .as_ref()
                .map(|network| wire::NameLv16(network.0[..].into())),
            ..Default::default()
        })
    }
}
