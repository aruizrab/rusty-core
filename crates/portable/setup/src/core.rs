//! The functions of the core, one of each, for a simulation and for a core in real time.

use std::time::Duration;

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::num::NonZeroU8;

use rusty_core_amf::{self as amf, Amf};
use rusty_core_ausf::{self as ausf, Ausf};
use rusty_core_codec::pfcp::Timestamp;
use rusty_core_crypto::NasAlgorithm;
use rusty_core_data_network::{self as data_network, DataNetwork};
use rusty_core_eir::{self as eir, Eir};
use rusty_core_node::NodeId;
use rusty_core_nssf::{self as nssf, Nssf};
use rusty_core_pcf::Pcf;
use rusty_core_types::{AmfId, GnbId, Guami, Imei, Plmn, Snssai, Supi};
use rusty_core_udm::{HomeNetworkKey, Subscriber, Udm};
use rusty_core_upf::{Gnbs, Upf};

use crate::{
    AnyNode, SetupError,
    user_plane::{self, HOST},
};

/// Where gNBs outside send their messages for N2.
pub const AMF: NodeId = NodeId::new(1, 0);
pub(crate) const AUSF: NodeId = NodeId::new(2, 0);
pub(crate) const UDM: NodeId = NodeId::new(3, 0);
pub(crate) const SMF: NodeId = NodeId::new(4, 0);
/// Where gNBs outside send their packets on N3.
pub const UPF: NodeId = NodeId::new(5, 0);
/// The only data network. Phones that reach real networks do it here.
pub const INTERNET: NodeId = NodeId::new(6, 0);

/// Not every core has it.
pub(crate) const NSSF: NodeId = NodeId::new(7, 0);
/// Not every core has it.
pub(crate) const PCF: NodeId = NodeId::new(8, 0);
/// Not every core has it.
pub(crate) const EIR: NodeId = NodeId::new(9, 0);

pub(crate) const AMF_NAME: &str = "amf";
pub(crate) const AUSF_NAME: &str = "ausf";
pub(crate) const UDM_NAME: &str = "udm";
pub(crate) const SMF_NAME: &str = "smf";
pub(crate) const UPF_NAME: &str = "upf";
pub(crate) const NSSF_NAME: &str = "nssf";
pub(crate) const PCF_NAME: &str = "pcf";
pub(crate) const EIR_NAME: &str = "eir";

/// What differs between the cores of two runs.
pub(crate) struct Core<'a> {
    pub(crate) plmn: Plmn,
    pub(crate) slices: &'a [Snssai],
    /// Whether an NSSF decides which slices a phone gets.
    pub(crate) has_nssf: bool,
    /// Whether a PCF decides what data sessions may do.
    pub(crate) has_pcf: bool,
    /// The devices that may not use the network, if there is a register that knows them.
    pub(crate) prohibited_devices: Option<BTreeSet<Imei>>,
    pub(crate) ciphering: NasAlgorithm,
    /// How often phones say that they are still there, if not as often as usual.
    pub(crate) periodic_update: Option<Duration>,
    pub(crate) subscribers: BTreeMap<Supi, Subscriber>,
    pub(crate) home_network_keys: BTreeMap<NonZeroU8, HomeNetworkKey>,
    /// The gNBs that may attach, or all.
    pub(crate) allowed_gnbs: Option<BTreeSet<GnbId>>,
    /// What strangers can use up in the AMF.
    pub(crate) limits: Option<amf::Limits>,
    /// The gNBs on N3.
    pub(crate) gnbs: Gnbs,
    /// Whether there can be strangers on N3.
    pub(crate) checks_senders: bool,
    /// On N3 and N4.
    pub(crate) upf_address: Ipv4Addr,
    /// The date at time zero.
    pub(crate) epoch: Timestamp,
}

impl Core<'_> {
    /// The functions with their names, in the order in which they start.
    pub(crate) fn nodes(self) -> Result<Vec<(NodeId, &'static str, AnyNode)>, SetupError> {
        let Self {
            plmn,
            slices,
            has_nssf,
            has_pcf,
            prohibited_devices,
            ciphering,
            periodic_update,
            subscribers,
            home_network_keys,
            allowed_gnbs,
            limits,
            gnbs,
            checks_senders,
            upf_address,
            epoch,
        } = self;
        let amf = Amf::new(amf::Config {
            name: AMF_NAME.try_into()?,
            guami: Guami {
                plmn,
                amf: AmfId::new(1, 1, 1)?,
            },
            slices: slices.to_vec(),
            gnbs: allowed_gnbs,
            ciphering,
            periodic_update: periodic_update.unwrap_or(amf::PERIODIC_UPDATE),
            ausf: AUSF,
            udm: UDM,
            nssf: has_nssf.then_some(NSSF),
            eir: prohibited_devices.is_some().then_some(EIR),
            smfs: user_plane::smf_choices(slices, SMF),
            limits,
        })?;
        let ausf = Ausf::new(ausf::Config {
            udm: UDM,
            serving_networks: BTreeSet::from([plmn.into()]),
        });
        let udm = Udm::new(subscribers, home_network_keys);
        let smf = user_plane::smf(
            slices,
            user_plane::n4_address_of_smf(upf_address),
            UPF,
            UDM,
            has_pcf.then_some(PCF),
            epoch,
        );
        let upf = Upf::new(user_plane::upf(
            gnbs,
            checks_senders,
            upf_address,
            SMF,
            INTERNET,
            epoch,
        ));
        let internet = DataNetwork::new(data_network::Config {
            upf: UPF,
            host: HOST,
        });
        let mut nodes = vec![
            (AMF, AMF_NAME, AnyNode::Amf(Box::new(amf))),
            (AUSF, AUSF_NAME, AnyNode::Ausf(Box::new(ausf))),
            (UDM, UDM_NAME, AnyNode::Udm(Box::new(udm))),
            (SMF, SMF_NAME, AnyNode::Smf(Box::new(smf))),
            (UPF, UPF_NAME, AnyNode::Upf(Box::new(upf))),
            (
                INTERNET,
                user_plane::INTERNET,
                AnyNode::DataNetwork(internet),
            ),
        ];
        if has_nssf {
            let nssf = Nssf::new(nssf::Config {
                plmn,
                slices: slices.iter().copied().collect(),
            });
            nodes.push((NSSF, NSSF_NAME, AnyNode::Nssf(Box::new(nssf))));
        }
        if has_pcf {
            nodes.push((PCF, PCF_NAME, AnyNode::Pcf(Box::new(Pcf::new()))));
        }
        if let Some(prohibited) = prohibited_devices {
            let eir = Eir::new(eir::Config { prohibited });
            nodes.push((EIR, EIR_NAME, AnyNode::Eir(Box::new(eir))));
        }
        Ok(nodes)
    }
}
