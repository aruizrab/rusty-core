//! Simulated base station (gNB): it connects phones to the AMF.
//!
//! A [`Gnb`] is a [`Node`]. It introduces itself to its AMF when it starts, and
//! then carries NAS messages between phones and the AMF without reading them.
//! On the side of the AMF it speaks NGAP (TS 38.413, Release 17) in real octets,
//! see [`Message::N2`]. On the side of the phones it exchanges [`Uplink`] and
//! [`Downlink`], which stand for RRC.
//!
//! For each data session of a phone, the AMF passes on what the SMF asks, and the gNB
//! answers with its end of a tunnel to the UPF (TS 38.413 §8.2.1). In the tunnels it
//! carries the packets of phones as GTP-U in real octets, see [`Message::N3`].
//!
//! A phone without a connection tells the gNB that it listens. When the AMF looks for it, the gNB
//! passes that on (TS 38.413 §8.5.1).
//!
//! # When a phone moves
//!
//! A phone that hears another gNB clearly better says so. If the two gNBs are connected over Xn (TS
//! 38.423, see [`Message::Xn`]), the gNB asks that one to take over the phone with its sessions,
//! and tells the phone to go once it may. The new gNB tells the AMF when the phone is there.
//! The phone proves there that it has the key for that gNB (TS 33.501 §6.9.2.3.4).
//! Packets that still reach the old gNB go on to the new one ([`Message::XnU`]), which gives them to
//! the phone before those that come from the UPF (TS 38.300 §9.2.3.2.3).
//!
//! If the two are not connected, the gNB asks the AMF to have the other one take over the phone (handover over N2, TS
//! 38.413 §8.4). A phone without a session cannot move like this, because the messages have to name
//! one.
//!
//! # When a phone rests
//!
//! With [`Config::rest_after`], the gNB takes the radio from a phone that is quiet, but keeps its
//! connections with the core (`RRC_INACTIVE`, TS 38.300 §9.2.2). What comes for the phone waits here while the
//! gNB calls it. If the phone does not come, or does not say now and then that it is there, the gNB asks
//! the AMF to end the connection (TS 23.501 §5.3.3.2.5). The AMF says how long a phone may be silent,
//! and whether it wants to know when phones rest (TS 38.413 §8.3.5).
//!
//! The phone can go to the neighbors on Xn that belong to its registration area without a word, and they call it
//! too. If it comes back at another gNB, that one gets what the last one knows about it over Xn, and switches
//! the path as after a handover (TS 23.502 §4.8.2.2). What waited follows the phone.
//!
//! # When a phone uses two gNBs
//!
//! A [`Command`] makes the gNB ask another one over Xn to serve a phone too (TS 37.340 §10.2.2). The
//! first gNB still carries all signaling, and the AMF does not notice the second one. That one gets
//! some of the sessions, with a key of its own from the first (TS 33.501 §6.10.3), and either of
//! them can change that, end it or bring in a third gNB. What the phone sends in those sessions goes
//! through the second gNB, which has tunnels of its own. That gNB says when the phone is quiet there
//! (TS 38.423 §8.3.11), so that the first one lets it go only if it is quiet at both.
//! `docs/adr/0024-two-gnbs.md` says why it is built like this.
//!
//! # When N2 fails
//!
//! If the AMF resets phones, the gNB lets them go (TS 38.413 §8.7.4). If the association with
//! the AMF is lost, whoever runs the gNB says so with [`Message::N2Lost`]. The gNB then lets
//! all phones go, and sets up again.
//!
//! # What it leaves out
//!
//! - It never loses a part of its own state, so it does not start an NG Reset.
//! - The radio is not encrypted, so the gNB does not check the algorithms that the AMF or another gNB
//!   names. It uses the key of a phone only to recognize that phone when it arrives, and to make the
//!   one for the next gNB.
//! - It has one cell, one network and one AMF.
//! - It does not check whether it supports the slice of a session that comes from the AMF, because
//!   the AMF did.
//! - Its radio does not number packets, so it does not tell the next gNB which one is next (TS 38.413
//!   §8.4.6), and ignores what another says about that.
//! - It takes a Handover Command that comes after its handover was cancelled for the answer to the next
//!   handover, if it already waits for one. Nothing in the command names its request, and N2 keeps
//!   the order (TS 38.413 §8.4.1.3, §8.4.5), so only a fault or a very slow link can make one that late.
//! - It only limits the rate of packets if [`Config::enforces_rates`] says so, and treats all flows alike.
//!   It does not limit phones for which it is the second gNB, and the first one does not share the limit
//!   with it (TS 37.340 §8.1, issue #1051).
//! - It takes every flow with a guaranteed rate, also if it could not keep the promise, and a change of
//!   a session cannot remove a flow.
//! - If a phone that rested comes back here, the gNB does not check a proof of who it is, and the phone gets no
//!   new key (TS 33.501 §6.8.2.1.4). It does both if the phone comes back at another gNB.
//! - A phone that rests and only says that it is at another gNB comes back there for a moment, and rests again
//!   once the path is switched. TS 38.300 §9.2.2.5 also lets it rest on at once.
//! - Pages go out at once, not only when a phone listens (TS 38.304 §7.1), and never get lost in a
//!   full cell.
//! - It learns at once that a phone is gone. If it does not, only `inactivity_timer` ends the
//!   connection of a phone that has been quiet for long.
//! - It says how it protects packets on the radio, but the simulated radio does nothing for that.
//! - A handover ends the use of a second gNB, although TS 37.340 §10.7 could keep it (issue #744).
//! - The first gNB decides about every swap of the second one, also on the same channel, where TS 37.340 §7.2
//!   leaves that to the second one (ADR 24).
//! - All flows of a session go to the same gNB, although TS 37.340 §10.14 can split them, because the
//!   simulated core has only one flow in each session (issue #1053).
//! - What a full cell has not sent yet when a session leaves it stays there. The phone takes it for
//!   another second, and what comes later is lost.
//! - An `ACTIVITY NOTIFICATION` has no answer (TS 38.423 §8.3.11), and goes out once. If it is lost, the first
//!   gNB does not know whether the phone is quiet at the second one until the next one comes.
//! - It also takes its way over Xn. If the first gNB lets a phone go or rest just then, the phone can lose what it
//!   gets from the second one.
//! - A second gNB with neither [`Config::inactivity_timer`] nor [`Config::rest_after`] never says that a
//!   phone is quiet, so the first one does not let it go. Each gNB only tells whether its own time has
//!   passed, and the first one takes it for the same as here. If it is not, the phone goes or
//!   rests earlier or later.

#![no_std]

extern crate alloc;

mod admission;
mod connections;
mod context;
mod forwarding;
mod guarantees;
mod guests;
mod handover;
mod message;
mod modification;
mod n2;
mod paging;
mod paths;
mod protection;
mod rates;
mod release;
mod relocation;
mod reset;
mod rest;
mod second;
mod sessions;
mod slice_rates;
mod switch_off;
mod user_plane;
mod xn;
mod xn_handover;

pub use forwarding::PassedOn;
pub use message::{
    Command, Downlink, DropReason, Event, HandoverCause, HandoverPath, Message, Rate,
    ReleaseReason, ResumeCause, Room, Timer, Uplink, WhyNoHandover,
};
pub use sessions::{DataSession, MoreFlows};

use alloc::vec::Vec;
use core::{net::Ipv4Addr, num::NonZeroU64, time::Duration};

use rusty_core_codec::{
    ngap::{
        self, CellIdentity, EncodeError, GlobalGnbId, HandoverTarget, InitialUeMessage, NasPdu,
        NgSetupRequest, NodeName, PagingDrx, QosFlow, RanUeNgapId, TunnelAddress,
        UplinkNasTransport, UserLocation,
    },
    session::{Ambr, Protected},
    traffic::Amount,
    xnap::{CauseRadioNetwork, UeXnapId},
};
use rusty_core_node::{Input, Node, NodeId, TimerId};
use rusty_core_types::{
    GnbId, PduSessionId, Plmn, Qfi, Snssai, Tac, Tai, Teid,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use admission::{Overload, turn_away};
use connections::Connections;
use forwarding::Forwards;
use guests::Guests;
use handover::Handovers;
use paging::Listeners;
use rest::Rests;
use second::Seconds;
use sessions::DataSessions;
use switch_off::Goodbye;
use user_plane::Link;
use xn::Links;

/// The number of the only cell of a gNB.
const CELL: u16 = 1;

/// How often phones listen for calls if nobody says otherwise.
const DEFAULT_DRX: PagingDrx = PagingDrx::V128;

/// The identity that the cell of a gNB broadcasts.
///
/// # Panics
///
/// Never: a gNB identity leaves at least 4 of 36 bits for the cell.
#[must_use]
pub fn cell_identity(gnb: GnbId) -> CellIdentity {
    CellIdentity::new(gnb, CELL).expect("a gNB identity leaves at least 4 of 36 bits for the cell")
}

/// How long the AMF may take to accept or refuse the gNB. TS 38.413 §8.7.1 sets no limit and
/// does not say what to do then. Our gNB asks again, because either message may be lost, and
/// never gives up: without an AMF, it is of no use. An Error Indication decides nothing, so
/// the gNB asks again after one too.
const SETUP_TIMEOUT: Duration = Duration::from_secs(5);

type Ctx<'a> = rusty_core_node::Ctx<'a, Gnb>;

/// What a gNB is and where it belongs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The AMF it connects to.
    pub amf: NodeId,
    /// The address of the AMF on N2, which other gNBs are told.
    pub amf_address: TunnelAddress,
    /// A name for people.
    pub name: NodeName,
    /// Its identity within the network.
    pub id: GnbId,
    /// Its network.
    pub plmn: Plmn,
    /// Its cell.
    pub cell: Cell,
    /// The tracking area of its cell.
    pub tracking_area: Tac,
    /// The slices it supports, 1 to 1024.
    pub slices: Vec<Snssai>,
    /// Its address on N3, where UPFs send the packets to its phones.
    pub n3_address: Ipv4Addr,
    /// The UPFs that it can send to, by their address on N3.
    pub upfs: BTreeMap<Ipv4Addr, NodeId>,
    /// After how long without a message or packet the gNB lets a phone go, which stays
    /// registered. If absent, never.
    pub inactivity_timer: Option<Duration>,
    /// After how long without a message or packet the gNB lets a phone rest, if the AMF gives what that
    /// needs. The phone then keeps its connection with the core, but not its radio. If absent, never.
    pub rest_after: Option<Duration>,
    /// The most phones that can be connected. Emergency calls, priority users and phones that the network
    /// calls get in anyway. If absent, there is no limit.
    pub most_phones: Option<u32>,
    /// What its cell carries, for flows with a guaranteed rate.
    #[serde(default)]
    pub capacity: Capacity,
    /// How it can protect the packets of phones on the radio.
    pub protects: Protected,
    /// Whether it drops what is more than the data sessions of a phone may use together. A real one
    /// always does (TS 23.501 §5.7.1.8).
    pub enforces_rates: bool,
    /// The gNBs to which it can send phones.
    pub neighbors: BTreeMap<NodeId, Neighbor>,
}

/// How many bits a cell carries each second to and from phones that hear it as well as possible. What is
/// absent has no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capacity {
    /// To the phones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downlink: Option<NonZeroU64>,
    /// From them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uplink: Option<NonZeroU64>,
}

/// A cell, as far as the keys of its phones depend on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cell {
    /// Its physical cell identity, at most 1007 (TS 38.331 §6.3.2).
    pub pci: u16,
    /// The number of its channel (NR-ARFCN), at most 3279165 (TS 38.331 §6.4).
    pub arfcn: u32,
}

/// Another gNB of the same network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Neighbor {
    /// Its network.
    pub plmn: Plmn,
    /// Its identity within the network.
    pub id: GnbId,
    /// Its cell.
    pub cell: Cell,
    /// The tracking area of its cell.
    pub tracking_area: Tac,
    /// Whether the two may be connected over Xn. Both have to say so.
    pub has_xn: bool,
}

impl Neighbor {
    const fn target(&self) -> HandoverTarget {
        HandoverTarget {
            gnb: GlobalGnbId {
                plmn: self.plmn,
                gnb: self.id,
            },
            tai: Tai {
                plmn: self.plmn,
                tac: self.tracking_area,
            },
        }
    }
}

impl Config {
    /// Whether there are gNBs to which phones can go over Xn.
    fn has_xn(&self) -> bool {
        self.neighbors.values().any(|neighbor| neighbor.has_xn)
    }

    const fn global_id(&self) -> GlobalGnbId {
        GlobalGnbId {
            plmn: self.plmn,
            gnb: self.id,
        }
    }

    fn setup_request(&self) -> NgSetupRequest {
        NgSetupRequest {
            gnb: self.global_id(),
            name: Some(self.name.clone()),
            tracking_areas: self.tracking_areas(),
            default_paging_drx: Some(DEFAULT_DRX),
        }
    }

    /// The place of every phone, without the time, which a node does not know.
    fn location(&self) -> UserLocation {
        UserLocation {
            cell_plmn: self.plmn,
            cell: cell_identity(self.id),
            tai: Tai {
                plmn: self.plmn,
                tac: self.tracking_area,
            },
            time_stamp: None,
        }
    }
}

/// A phone, as a gNB and the AMF call it on N2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnN2 {
    /// `None` if the phone is not here yet, or not any more.
    pub phone: Option<NodeId>,
    /// The number that the gNB gave it.
    pub ran_id: ngap::RanUeNgapId,
    /// The one that the AMF gave it, once the gNB knows that.
    pub amf_id: Option<ngap::AmfUeNgapId>,
    /// If it goes to another gNB over Xn or comes from there, what the old and the new one call it, once
    /// this gNB knows that.
    pub on_xn: Option<(UeXnapId, Option<UeXnapId>)>,
}

/// A phone with two gNBs, as one of them knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverTwo {
    /// The other one.
    pub other: NodeId,
    /// What the first gNB calls the phone on Xn.
    pub first_id: UeXnapId,
    /// What the second one calls it, if this gNB knows that.
    pub second_id: Option<UeXnapId>,
    /// The phone, if this gNB knows it.
    pub phone: Option<NodeId>,
}

/// The tunnels of a data session at a gNB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tunnels {
    /// The session.
    pub session: PduSessionId,
    /// Where the UPF sends packets.
    pub downlink: Teid,
    /// Where the gNB sends them.
    pub uplink: Teid,
    /// Where the old gNB of the phone sends those that it still gets, if it may.
    pub from_gnb: Option<Teid>,
}

/// How far the gNB got with its AMF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Setup {
    NotStarted,
    Requested,
    /// The AMF refused the gNB, or is lost. A timer runs if the gNB tries again.
    Down,
    Complete,
}

/// A simulated gNB.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gnb {
    config: Config,
    setup: Setup,
    /// Runs until the gNB asks the AMF again to accept it.
    setup_timer: Option<TimerId>,
    connections: Connections,
    /// Whether it turned a phone away because it had too many, and still has.
    is_full: bool,
    /// The flows whose guaranteed rate the gNB cannot keep now, and whether that is said. They are sorted.
    not_kept: Vec<(guarantees::Place, bool)>,

    /// What the AMF asked for because it has too much to do.
    #[serde(default)]
    overload: Option<Overload>,
    sessions: DataSessions,
    listeners: Listeners,
    handovers: Handovers,
    links: Links,
    /// What was lost of the packets for each phone, because it was on its way.
    lost_between_gnbs: BTreeMap<NodeId, Amount>,
    /// The same because it rested.
    #[serde(default)]
    missed_at_rest: BTreeMap<NodeId, Amount>,
    /// The same for phones that are not here yet, or did not come.
    lost_before_arrival: Amount,
    /// The phones that did not get a session because the gNB does not reach its UPF.
    #[serde(default)]
    out_of_reach: BTreeSet<NodeId>,
    forwards: Forwards,
    /// The phones that use another gNB too.
    #[serde(default)]
    seconds: Seconds,
    /// The phones of other gNBs that use this one too.
    #[serde(default)]
    guests: Guests,
    /// The phones that rest or may do so.
    #[serde(default)]
    rests: Rests,
    /// Set while the gNB prepares to be switched off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goodbye: Option<Goodbye>,
}

impl Gnb {
    /// Creates a gNB, which does nothing until it is started.
    ///
    /// # Errors
    ///
    /// If it could not introduce itself, because it has no slice or too many.
    pub fn new(config: Config) -> Result<Self, EncodeError> {
        ngap::Message::from(config.setup_request()).encode()?;
        Ok(Self {
            config,
            lost_between_gnbs: BTreeMap::new(),
            missed_at_rest: BTreeMap::new(),
            lost_before_arrival: Amount::default(),
            out_of_reach: BTreeSet::new(),
            forwards: Forwards::default(),
            seconds: Seconds::default(),
            guests: Guests::default(),
            rests: Rests::default(),
            goodbye: None,
            setup: Setup::NotStarted,
            setup_timer: None,
            connections: Connections::default(),
            is_full: false,
            not_kept: Vec::new(),

            overload: None,
            sessions: DataSessions::default(),
            listeners: Listeners::default(),
            handovers: Handovers::default(),
            links: Links::default(),
        })
    }

    /// Whether the AMF accepted the gNB, so that phones can connect.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.setup == Setup::Complete
    }

    /// The most that all data sessions of a phone may use together, if the AMF said so.
    #[must_use]
    pub fn limit(&self, phone: NodeId) -> Option<Ambr> {
        self.connections.of_phone(phone)?.limit
    }

    /// What it has for each phone on N2, in the order of its numbers. That includes phones that are on their way
    /// here, and those that are gone until the AMF has let them go too.
    pub fn connections(&self) -> impl Iterator<Item = OnN2> {
        self.connections.iter().map(|it| OnN2 {
            phone: it.phone,
            ran_id: it.ran_id,
            amf_id: it.amf_id,
            on_xn: self.handovers.numbers_on_xn(it.ran_id),
        })
    }

    /// The tunnels of one of its [`Self::connections`] or [`Self::as_second`], in the order of the numbers of its
    /// sessions.
    pub fn tunnels(&self, connection: ngap::RanUeNgapId) -> impl Iterator<Item = Tunnels> {
        let sessions = self.sessions.of(connection);
        sessions.map(|(session, data)| Tunnels {
            session,
            downlink: data.downlink,
            uplink: data.uplink.teid,
            from_gnb: self.forwards.tunnel_from_gnb(data.downlink),
        })
    }

    /// The tunnels whose packets it passes on, because another gNB has the session now.
    pub fn passed_on(&self) -> impl Iterator<Item = PassedOn> {
        self.forwards.away()
    }

    /// The data sessions of a phone that are set up, in the order of their numbers.
    pub fn data_sessions(
        &self,
        phone: NodeId,
    ) -> impl Iterator<Item = (PduSessionId, &DataSession)> {
        let connection = self.connections.of_phone(phone);
        let sessions = connection.map(|connection| self.sessions.of(connection.ran_id));
        sessions.into_iter().flatten()
    }

    /// How the gNB has to treat a flow of a phone, also as its second gNB.
    #[must_use]
    pub fn flow(&self, phone: NodeId, session: PduSessionId, flow: Qfi) -> Option<&QosFlow> {
        let session = self.sessions.get(self.id_of(phone)?, session)?;
        session.flows.iter().find(|known| known.id == flow)
    }

    /// The number of a phone, also as its second gNB.
    fn id_of(&self, phone: NodeId) -> Option<RanUeNgapId> {
        let connection = self.connections.of_phone(phone);
        let id = connection.map(|connection| connection.ran_id);
        id.or_else(|| self.guests.id_of(phone))
    }

    /// How many phones the gNB keeps a number for. Phones that are gone count until the AMF
    /// has let them go too, or does not answer.
    #[must_use]
    pub fn known_phones(&self) -> usize {
        self.connections.len()
    }

    /// The phones that did not get all packets because they had just left for another gNB, with how
    /// much each one missed.
    pub fn lost_between_gnbs(&self) -> impl Iterator<Item = (NodeId, Amount)> {
        self.lost_between_gnbs
            .iter()
            .map(|(phone, amount)| (*phone, *amount))
    }

    /// The phones that did not get all packets because they rested: too many waited already, or the phone
    /// did not come when it was called.
    pub fn missed_at_rest(&self) -> impl Iterator<Item = (NodeId, Amount)> {
        let missed = self.missed_at_rest.iter();
        missed.map(|(phone, amount)| (*phone, *amount))
    }

    /// What other gNBs sent here for phones that have not come. The gNB does not know which
    /// phones those are.
    #[must_use]
    pub const fn lost_before_arrival(&self) -> Amount {
        self.lost_before_arrival
    }

    /// The phones that wanted to use a data session here since the start, although this gNB does not
    /// reach the UPF of the session. It carried nothing here.
    pub fn out_of_reach(&self) -> impl Iterator<Item = NodeId> {
        self.out_of_reach.iter().copied()
    }

    fn request_setup(&mut self, ctx: &mut Ctx<'_>) {
        self.setup = Setup::Requested;
        self.send_n2(self.config.setup_request(), ctx);
        self.retry_setup_after(SETUP_TIMEOUT, ctx);
    }

    /// Asks the AMF after this time, unless [`Self::stop_setup_timer`] is called before.
    fn retry_setup_after(&mut self, delay: Duration, ctx: &mut Ctx<'_>) {
        self.stop_setup_timer(ctx);
        self.setup_timer = Some(ctx.set_timer(delay, Timer::RetrySetup));
    }

    fn stop_setup_timer(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(timer) = self.setup_timer.take() {
            ctx.cancel_timer(timer);
        }
    }

    /// Sends a message to the AMF. Returns whether it could be encoded, which
    /// only a phone that sends too much can prevent.
    fn send_n2(&self, message: impl Into<ngap::Message>, ctx: &mut Ctx<'_>) -> bool {
        match message.into().encode() {
            Ok(octets) => {
                ctx.send(self.config.amf, Message::N2(octets));
                true
            }
            Err(error) => {
                ctx.emit(|| Event::Unsendable(error));
                false
            }
        }
    }

    fn handle_uplink(&mut self, phone: NodeId, uplink: Uplink, ctx: &mut Ctx<'_>) {
        if let Uplink::Connect {
            attempt: Some(attempt),
            ..
        } = uplink
        {
            ctx.send(phone, Message::Downlink(Downlink::Heard(attempt)));
        }
        match uplink {
            Uplink::Nas(_) | Uplink::HearsBetter(_) if self.has_missed_rest(phone, ctx) => {
                ctx.emit(|| Event::Unexpected { from: phone });
            }
            Uplink::Data { .. } if self.has_missed_rest(phone, ctx) => {
                ctx.emit(|| Event::PacketDropped(DropReason::UnknownSession));
            }
            Uplink::Connect { .. } if self.goodbye.is_none() && !self.is_ready() => {
                reject(phone, ctx);
            }
            Uplink::Connect { nas, .. } if self.connections.is_copy(phone, &nas) => {
                ctx.emit(|| Event::Unexpected { from: phone });
            }
            Uplink::Connect {
                cause,
                s_tmsi,
                nas,
                can_use_two,
                attempt: _,
            } => {
                self.stop_fetching(phone, ctx);
                self.lose(phone, ReleaseReason::Reconnected, ctx);
                self.leave_phone(phone, CauseRadioNetwork::RadioConnectionWithUeLost, ctx);
                if self.goodbye.is_some() || !self.admits(cause, ctx) || self.holds_back(cause, ctx)
                {
                    turn_away(phone, ctx);
                    return;
                }
                let ran_ue_id = self.connections.add(phone, &nas, can_use_two, ctx.now());
                let message = InitialUeMessage {
                    ran_ue_id,
                    nas,
                    location: self.config.location(),
                    establishment_cause: Some(cause),
                    s_tmsi,
                    // Makes the AMF set up a context (TS 38.413 §8.6.1.2).
                    context_requested: true,
                    allowed_slices: None,
                };
                if self.send_n2(message, ctx) {
                    self.use_connection(ran_ue_id, ctx);
                    ctx.emit(|| Event::PhoneConnected { phone, ran_ue_id });
                } else {
                    self.connections.remove(ran_ue_id);
                    reject(phone, ctx);
                }
            }
            Uplink::Nas(nas) => self.pass_on_nas(phone, nas, ctx),
            Uplink::Data {
                session,
                flow,
                packet,
            } => self.receive_from_phone(phone, session, flow, &packet, ctx),
            Uplink::HearsBetter(gnb) => self.hears_better(phone, gnb, ctx),
            Uplink::HearsSecond { others, is_weak } => {
                self.hears_second(phone, &others, is_weak, ctx);
            }
            Uplink::Arrive {
                identity,
                code,
                stays,
            } => self.arrive(phone, identity, (code, stays), ctx),
            Uplink::UsesSecond { identity } => self.uses_second(phone, identity, ctx),
            Uplink::LostSecond { identity } => self.lost_second(phone, identity, ctx),
            Uplink::Listen(identity) => self.listeners.add(identity, phone),
            Uplink::StopListening(identity) => self.listeners.remove(identity, phone),
            Uplink::Resume {
                identity,
                cause,
                code,
            } => self.resume(phone, identity, (cause, code), ctx),
            Uplink::ListenForCall(identity) => self.rests.has_come(identity, phone),
            Uplink::StopListeningForCall(identity) => self.rests.has_gone(identity, phone),
            Uplink::Silence => {
                self.stop_fetching(phone, ctx);
                self.hears_nothing(phone, ctx);
            }
            Uplink::Release => self.phone_releases(phone, ctx),
        }
    }

    /// A phone says something to the AMF.
    fn pass_on_nas(&mut self, phone: NodeId, nas: NasPdu, ctx: &mut Ctx<'_>) {
        let connection = self.connections.of_phone(phone);
        if let Some((ran_ue_id, amf_ue_id)) = connection.and_then(|c| Some((c.ran_id, c.amf_id?))) {
            let message = UplinkNasTransport {
                amf_ue_id,
                ran_ue_id,
                nas,
                location: Some(self.config.location()),
            };
            self.send_n2(message, ctx);
            self.use_connection(ran_ue_id, ctx);
            return;
        }
        // Without the number that the AMF gives the phone, there is no way
        // to pass the message on.
        if connection.is_none() {
            ctx.send(phone, Message::Downlink(Downlink::NoConnection));
        }
        ctx.emit(|| Event::Unexpected { from: phone });
    }

    /// A phone gives its connection up.
    fn phone_releases(&mut self, phone: NodeId, ctx: &mut Ctx<'_>) {
        self.stop_fetching(phone, ctx);
        // Often there is no connection any more, because the phone did not hear that the gNB ended it.
        self.leave_phone(phone, CauseRadioNetwork::RadioConnectionWithUeLost, ctx);
        self.lose(phone, ReleaseReason::PhoneLost, ctx);
    }
}

/// Turns away a phone that is not connected.
fn reject(phone: NodeId, ctx: &mut Ctx<'_>) {
    ctx.send(phone, Message::Downlink(Downlink::Reject { wait: None }));
    ctx.emit(|| Event::PhoneRejected { phone, wait: None });
}

impl Node for Gnb {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    /// The phones in the cell still listen. They do not tell the gNB so again, because in a real
    /// cell it does not have to know them. Neighbors that an operator added belong to its
    /// configuration.
    ///
    /// It keeps on a disk which numbers it gave last, and goes on from there. So a message from before
    /// the restart matches nothing, and no other phone gets it. TS 23.007 §15A.1.1 recommends this to an
    /// eNodeB for its tunnels.
    fn restart_after(&mut self, before: &Self) {
        self.connections.count_on_from(&before.connections);
        self.sessions.count_on_from(&before.sessions);
        self.handovers.count_on_from(&before.handovers);
        self.listeners.clone_from(&before.listeners);
        self.rests.visitors.clone_from(&before.rests.visitors);
        // What phones have missed until now stays missed.
        (self.lost_between_gnbs).clone_from(&before.lost_between_gnbs);
        self.missed_at_rest.clone_from(&before.missed_at_rest);
        self.lost_before_arrival = before.lost_before_arrival;
        self.out_of_reach.clone_from(&before.out_of_reach);
        // A limit can be set after the state for a restart was made.
        self.config.most_phones = before.config.most_phones;
        self.config.capacity = before.config.capacity;
        self.config.enforces_rates |= before.config.enforces_rates;
        // It says so when it starts.
        self.is_full = before.is_full;
        for (gnb, neighbor) in &before.config.neighbors {
            self.config.neighbors.entry(*gnb).or_insert(*neighbor);
        }
    }

    /// Phones went elsewhere meanwhile. Those that hear it again say so.
    fn start_after(&mut self, before: &Self) {
        self.restart_after(before);
        self.listeners = Listeners::default();
        self.rests.visitors.clear();
    }

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_>) {
        match input {
            Input::Start => self.request_setup(ctx),
            Input::Timer(Timer::RetrySetup) => {
                self.setup_timer = None;
                if self.setup == Setup::Requested {
                    ctx.emit(|| Event::SetupNotAnswered);
                }
                self.request_setup(ctx);
            }
            Input::Timer(Timer::Release(id)) => self.release_expired(id, ctx),
            Input::Timer(Timer::Silence(id)) => self.silence_expired(id, ctx),
            Input::Timer(Timer::Inactivity(id)) => self.inactivity_expired(id, ctx),
            Input::Timer(Timer::Rest(id)) => self.rest_expired(id, ctx),
            Input::Timer(Timer::RestGuard(id)) => self.not_reached(id, ctx),
            Input::Timer(Timer::CallResting(id)) => self.call_expired(id, ctx),
            Input::Timer(Timer::Fetch(id)) => self.fetch_expired(id, ctx),
            Input::Timer(Timer::Handover(id)) => self.handover_expired(id, ctx),
            Input::Timer(Timer::PathSwitch(id)) => self.switch_expired(id, ctx),
            Input::Timer(Timer::Forwarding(tunnel)) => self.forwarding_expired(tunnel, ctx),
            Input::Timer(Timer::SecondGnb(number)) => self.second_expired(number, ctx),
            Input::Timer(Timer::Guest(id)) => self.guest_expired(id, ctx),
            Input::Timer(Timer::GiveBack(id)) => self.ask_again(id),
            Input::Timer(Timer::GuestSessions(id)) => self.guest_sessions_expired(id, ctx),
            Input::Timer(Timer::Paths(id)) => self.core_expired(id, ctx),
            Input::Timer(Timer::SwitchOff) => self.patience_ends(ctx),
            Input::Timer(Timer::XnSetup(gnb)) => self.xn_setup_expired(gnb, ctx),
            Input::Message { from, message } => match message {
                Message::Command(command) => self.obey(command, ctx),
                Message::N2(octets) if from == self.config.amf => self.handle_n2(&octets, ctx),
                Message::N2Lost if from == self.config.amf => self.amf_lost(ctx),
                Message::N3(datagram) if self.config.upfs.values().any(|upf| *upf == from) => {
                    self.receive_in_tunnel(Link::N3, from, datagram, ctx);
                }
                Message::XnU(datagram) if self.config.neighbors.contains_key(&from) => {
                    self.receive_in_tunnel(Link::Xn, from, datagram, ctx);
                }
                Message::Xn(octets) if self.config.neighbors.contains_key(&from) => {
                    self.handle_xn(from, &octets, ctx);
                }
                Message::Uplink(uplink) if from != self.config.amf && from != ctx.node() => {
                    self.handle_uplink(from, uplink, ctx);
                }
                Message::NotSent(downlink) if from != self.config.amf => {
                    self.take_back(from, downlink, ctx);
                }
                Message::N2(_)
                | Message::N2Lost
                | Message::N3(_)
                | Message::Xn(_)
                | Message::XnU(_)
                | Message::Uplink(_)
                | Message::Downlink(_)
                | Message::NotSent(_) => {
                    ctx.emit(|| Event::Unexpected { from });
                }
            },
        }
        self.check_guarantees(ctx);
        self.check_room(ctx);
        self.check_goodbye(ctx);
    }
}
