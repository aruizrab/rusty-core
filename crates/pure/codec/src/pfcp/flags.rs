//! Elements that are sets of bits.
//!
//! They have bits of Release 17 only, and only those whose elements the messages here
//! have. A receiver ignores the others, as it does with spare bits, and reports that.

use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use super::{
    EncodeError,
    element::{Element, Fault, Notes},
};

/// The place of a flag: octet 1 is the first of the content, bit 1 the lowest.
const fn bit(octet: u32, bit: u32) -> u64 {
    1 << ((octet - 1) * 8 + bit - 1)
}

/// Defines sets of flags. The number after the name is how many octets a receiver
/// needs. The list after it has the lengths that the figure of the element allows, of
/// which the shortest one that has all flags is sent. Some peers send less than the
/// figure has, and some refuse to read any other length. What follows `if` says which
/// sets are valid. It gets the flags that we have, and all that were sent.
macro_rules! flags {
    ($(
        $(#[$doc:meta])*
        $name:ident $least:literal $lengths:tt $(if $valid:ident)? {
            $($(#[$flag_doc:meta])* $flag:ident = $octet:literal / $bit:literal,)*
        }
    )*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub struct $name(u64);

        impl $name {
            $($(#[$flag_doc])* pub const $flag: Self = Self(bit($octet, $bit));)*

            /// Every flag, with its name in the specification.
            pub const ALL: &[(&'static str, Self)] = &[$((stringify!($flag), Self::$flag),)*];

            /// Whether all these flags are set.
            #[must_use]
            pub const fn contains(self, flags: Self) -> bool {
                self.0 & flags.0 == flags.0
            }

            /// Whether no flag is set.
            #[must_use]
            pub const fn is_empty(self) -> bool {
                self.0 == 0
            }
        }

        impl core::ops::BitOr for $name {
            type Output = Self;

            fn bitor(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }
        }

        impl core::fmt::Debug for $name {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                let set = Self::ALL.iter().filter(|(_, flag)| self.contains(*flag));
                f.write_str(stringify!($name))?;
                f.debug_set().entries(set.map(|(name, _)| name)).finish()
            }
        }

        impl Element for $name {
            fn read(octets: &[u8], notes: &mut Notes) -> Result<Self, Fault> {
                let all = read(octets, $least)?;
                let known = Self::ALL.iter().fold(0, |known, (_, flag)| known | flag.0);
                let flags = Self(all & known);
                if all != flags.0 || octets.iter().skip(8).any(|octet| *octet != 0) {
                    notes.incomplete();
                }
                $(if !$valid(flags.0, all) {
                    return Err(Fault::Value);
                })?
                Ok(flags)
            }

            fn write(&self, to: &mut Vec<u8>) -> Result<(), EncodeError> {
                $(if !$valid(self.0, self.0) {
                    return Err(EncodeError::Invalid("value"));
                })?
                write(self.0, &$lengths, to);
                Ok(())
            }
        }
    )*};
}

/// The first 64 flags.
fn read(octets: &[u8], least: usize) -> Result<u64, Fault> {
    if octets.len() < least {
        return Err(Fault::Value);
    }
    let first = octets.iter().take(8).rev();
    Ok(first.fold(0, |all, octet| all << 8 | u64::from(*octet)))
}

fn write(flags: u64, lengths: &[usize], to: &mut Vec<u8>) {
    let (octets, used) = (flags.to_le_bytes(), 8 - flags.leading_zeros() as usize / 8);
    // The longest one has room for every flag.
    let length = lengths.iter().find(|length| **length >= used);
    to.extend(octets.iter().take(*length.unwrap_or(&used)));
}

/// For sets that need at least one flag that we have, because a receiver can do nothing
/// with the others alone.
const fn any(flags: u64, _all: u64) -> bool {
    flags != 0
}

/// For sets that need at least one flag, and still make sense to a receiver that does
/// not have it. That includes spare bits, which a later release may use, but only those in
/// the first eight octets.
const fn any_sent(_flags: u64, all: u64) -> bool {
    all != 0
}

/// Packets are dropped, forwarded or buffered. The flags for notifications belong to
/// some of these actions (TS 29.244 §8.2.26).
const fn one_action(flags: u64, all: u64) -> bool {
    // Accept or deny packets for a multicast address, which are actions too. We do not
    // have them, but a peer that adds one breaks the rule.
    let multicast = bit(1, 6) | bit(1, 7);
    let flags = ApplyAction(flags);
    let actions = flags.contains(ApplyAction::DROP) as u8
        + flags.contains(ApplyAction::FORW) as u8
        + flags.contains(ApplyAction::BUFF) as u8;
    let buffering = flags.contains(ApplyAction::NOCP) || flags.contains(ApplyAction::BDPN);
    actions == 1
        && all & multicast == 0
        && (!buffering || flags.contains(ApplyAction::BUFF))
        && !(flags.contains(ApplyAction::DDPN) && flags.contains(ApplyAction::FORW))
}

flags! {
    /// What to do with the packets of a rule (TS 29.244 §8.2.26).
    ApplyAction 1 [2] if one_action {
        /// Drop them.
        DROP = 1/1,
        /// Forward them.
        FORW = 1/2,
        /// Buffer them.
        BUFF = 1/3,
        /// Report the first one that is buffered.
        NOCP = 1/4,
        /// Report the first one that is buffered, for its delivery status.
        BDPN = 2/2,
        /// Report the first one that is dropped, for its delivery status.
        DDPN = 2/3,
    }

    /// What a user plane function can do (TS 29.244 §8.2.25).
    UpFeatures 1 [2, 4, 6, 8] {
        /// The control plane function can buffer downlink data.
        BUCP = 1/1,
        /// Notifications of downlink data can be delayed.
        DDND = 1/2,
        /// The time to buffer can be set.
        DLBD = 1/3,
        /// Traffic steering.
        TRST = 1/4,
        /// It chooses the identities of its tunnels.
        FTUP = 1/5,
        /// Management of packet flow descriptions.
        PFDM = 1/6,
        /// Header enrichment of uplink traffic.
        HEEU = 1/7,
        /// Traffic redirection.
        TREU = 1/8,
        /// It sends end markers.
        EMPU = 2/1,
        /// Traffic endpoints, a shorter way to write detection rules.
        PDIU = 2/2,
        /// Control of buffering in both directions.
        UDBC = 2/3,
        /// Actions when a quota is used up.
        QUOAC = 2/4,
        /// Trace.
        TRACE = 2/5,
        /// Framed routing.
        FRRT = 2/6,
        /// Packet flow descriptions with several values of a property.
        PFDE = 2/7,
        /// Enhanced release of an association.
        EPFAR = 2/8,
        /// Rules with a time of activation.
        DPDRA = 3/1,
        /// Activation of predefined rules.
        ADPDP = 3/2,
        /// It chooses the addresses of phones.
        UEIP = 3/3,
        /// Sessions that several session management functions of a set control.
        SSET = 3/4,
        /// Counts of packets.
        MNOP = 3/5,
        /// Several traffic endpoints in one detection rule.
        MTE = 3/6,
        /// Several messages in one datagram.
        BUNDL = 3/7,
        /// Groups in a virtual network.
        GCOM = 3/8,
        /// Several associations with functions of a set.
        MPAS = 4/1,
        /// Redundant transmission at the transport layer.
        RTTL = 4/2,
        /// Quotas with a time of validity.
        VTIME = 4/3,
        /// Limited number of reports.
        NORP = 4/4,
        /// Television over IP.
        IPTV = 4/5,
        /// IPv6 prefixes of other lengths than 64 bits.
        IP6PL = 4/6,
        /// Time-sensitive communication.
        TSCU = 4/7,
        /// Multipath TCP proxy.
        MPTCP = 4/8,
        /// Steering between accesses below the network layer.
        ATSSS_LL = 5/1,
        /// Monitoring of the delay of each flow.
        QFQM = 5/2,
        /// Monitoring of the delay of each path.
        GPQM = 5/3,
        /// Reports of the size of downlink packets.
        MT_EDT = 5/4,
        /// Features for the Internet of Things.
        CIOT = 5/5,
        /// Relocation of the anchor of an Ethernet session.
        ETHAR = 5/6,
        /// Reports of the first downlink packet buffered or dropped.
        DDDS = 5/7,
        /// Reliable data service.
        RDS = 5/8,
        /// Round trip measurements without the function for them in the phone.
        RTTWP = 6/1,
        /// Traffic that a quota does not count.
        QUASF = 6/2,
        /// Notification of the start of a pause in charging.
        NSPOC = 6/3,
        /// L2TP.
        L2TP = 6/4,
        /// Buffering of uplink packets during the move of an edge application.
        UPBER = 6/5,
        /// Restoration of sessions.
        RESPS = 6/6,
        /// Replacement of addresses and ports.
        IPREP = 6/7,
        /// Steering of name resolution.
        DNSTS = 6/8,
        /// Direct reports of delay monitoring.
        DRQOS = 7/1,
        /// Multicast data over the tunnels of single sessions.
        MBSN4 = 7/2,
        /// Management of resources of each slice.
        PSUPRM = 7/3,
        /// Paging policy indicators.
        EPPPI = 7/4,
        /// Redirection to addresses with ports.
        RATP = 7/5,
        /// Detection of inactivity of each detection rule.
        UPIDP = 7/6,
    }

    /// What a control plane function can do (TS 29.244 §8.2.58).
    CpFeatures 1 [1, 3] {
        /// Load control.
        LOAD = 1/1,
        /// Overload control.
        OVRL = 1/2,
        /// Enhanced release of an association.
        EPFAR = 1/3,
        /// Sessions that several functions of a set control.
        SSET = 1/4,
        /// Several messages in one datagram.
        BUNDL = 1/5,
        /// More usage reports than fit when a session ends.
        ARDR = 1/7,
        /// Reports about the use of phone addresses.
        UIAUR = 1/8,
        /// Success for a part of the rules.
        PSUCC = 2/1,
        /// Reports of restarts of tunnel peers.
        RPGUR = 2/2,
    }

    /// What a report of a node is about (TS 29.244 §8.2.69).
    NodeReportType 1 [1] if any {
        /// The path to a tunnel peer failed.
        UPFR = 1/1,
        /// The path to a tunnel peer works again.
        UPRR = 1/2,
    }

    /// What a report of a session is about (TS 29.244 §8.2.21).
    ReportType 1 [1] if any {
        /// Downlink data arrived.
        DLDR = 1/1,
        /// Usage of the session.
        USAR = 1/2,
        /// A tunnel peer does not know a tunnel.
        ERIR = 1/3,
        /// The session is inactive.
        UPIR = 1/4,
    }

    /// Flags of a request to modify a session (TS 29.244 §8.2.31).
    ModificationFlags 1 [1] {
        /// Drop what is buffered.
        DROBU = 1/1,
        /// Send end markers to the old tunnel.
        SNDEM = 1/2,
        /// Report the usage of all rules now.
        QAURR = 1/3,
    }

    /// Flags of a response to a report (TS 29.244 §8.2.32).
    ReportResponseFlags 1 [1] {
        /// Drop what is buffered.
        DROBU = 1/1,
    }

    /// Flags of a response to a deletion (TS 29.244 §8.2.215).
    DeletionResponseFlags 1 [1] {
        /// Reports are still under way that nobody has answered.
        PURU = 1/1,
    }

    /// How usage is measured (TS 29.244 §8.2.40).
    MeasurementMethod 1 [1] if any {
        /// By time.
        DURAT = 1/1,
        /// By volume.
        VOLUM = 1/2,
    }

    /// Details of how usage is measured (TS 29.244 §8.2.68).
    MeasurementInformation 1 [1] if any_sent {
        /// Before limits of the bit rate apply.
        MBQE = 1/1,
        /// Not at the moment.
        INAM = 1/2,
        /// Time counts from now, not from the first packet.
        ISTM = 1/4,
        /// Count packets too.
        MNOP = 1/5,
    }

    /// When to report usage (TS 29.244 §8.2.19).
    ReportingTriggers 2 [3] if any {
        /// Regularly.
        PERIO = 1/1,
        /// After a volume.
        VOLTH = 1/2,
        /// After a time of use.
        TIMTH = 1/3,
        /// After a time without packets, for a quota.
        QUHTI = 1/4,
        /// When the volume quota is used up.
        VOLQU = 2/1,
        /// When the time quota is used up.
        TIMQU = 2/2,
    }

    /// Why usage was reported (TS 29.244 §8.2.41).
    UsageReportTrigger 2 [3] if any_sent {
        /// Regular report.
        PERIO = 1/1,
        /// The volume was reached.
        VOLTH = 1/2,
        /// The time of use was reached.
        TIMTH = 1/3,
        /// There were no packets for a time.
        QUHTI = 1/4,
        /// The control plane function asked for it.
        IMMER = 1/8,
        /// The volume quota is used up.
        VOLQU = 2/1,
        /// The time quota is used up.
        TIMQU = 2/2,
        /// The session ended, or the rule was removed.
        TERMR = 2/4,
        /// The user plane function ended the session.
        TEBUR = 3/2,
    }

    /// What an association release request says (TS 29.244 §8.2.77).
    ReleaseRequest 1 [1] {
        /// The user plane function asks for the release.
        SARR = 1/1,
        /// It has sent all usage reports that were due.
        URSS = 1/2,
    }

    /// What overload information is about (TS 29.244 §8.2.76).
    OverloadFlags 1 [1] {
        /// The function with this name, and not only its address.
        AOCI = 1/1,
    }

    /// Flags of a request to update an association (TS 29.244 §8.2.120).
    AssociationUpdateFlags 1 [1] {
        /// The association will be released, so usage reports are due.
        PARPS = 1/1,
    }

    /// Which part of the traffic a usage report counts (TS 29.244 §8.2.59).
    UsageInformation 1 [1] {
        /// Before a monitoring time.
        BEF = 1/1,
        /// After a monitoring time.
        AFT = 1/2,
        /// After limits of the bit rate applied.
        UAE = 1/3,
        /// Before limits of the bit rate applied.
        UBE = 1/4,
    }
}
