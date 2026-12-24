//! Simulated base station (gNB): it connects phones to the AMF.
//!
//! A [`Gnb`] is a [`Node`]. It introduces itself to its AMF when it starts, and
//! then carries NAS messages between phones and the AMF without reading them.
//! On the side of the AMF it speaks NGAP (TS 38.413, Release 17) in real octets,
//! see [`Message::N2`]. On the side of the phones it exchanges [`Uplink`] and
//! [`Downlink`], which stand for RRC.
//!
//! # What it leaves out
//!
//! - The radio is not encrypted, so the gNB neither checks the algorithms in an
//!   Initial Context Setup Request nor keeps the key.
//! - It has one cell, one network and one AMF, and no data sessions.
//! - It learns at once that a phone is gone, and does not notice inactivity.
//! - It waits for the AMF without a time limit after it asked it to let a phone go
//!   (issue #144).

#![no_std]

extern crate alloc;

mod connections;
mod message;
mod n2;

pub use message::{Downlink, Event, Message, ReleaseReason, Timer, Uplink};

use alloc::{vec, vec::Vec};

use rusty_core_codec::ngap::{
    self, Cause, CauseRadioNetwork, CellIdentity, EncodeError, GlobalGnbId, InitialUeMessage,
    NgSetupRequest, NodeName, PagingDrx, PlmnSupport, RanUeNgapId, SupportedTa,
    UeContextReleaseRequest, UplinkNasTransport, UserLocation,
};
use rusty_core_node::{Input, Node, NodeId};
use rusty_core_types::{GnbId, Plmn, Snssai, Tac, Tai};
use serde::{Deserialize, Serialize};

use connections::Connections;

/// The number of the only cell of a gNB.
const CELL: u16 = 1;

type Ctx<'a> = rusty_core_node::Ctx<'a, Gnb>;

/// What a gNB is and where it belongs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The AMF it connects to.
    pub amf: NodeId,
    /// A name for people.
    pub name: NodeName,
    /// Its identity within the network.
    pub id: GnbId,
    /// Its network.
    pub plmn: Plmn,
    /// The tracking area of its cell.
    pub tracking_area: Tac,
    /// The slices it supports, 1 to 1024.
    pub slices: Vec<Snssai>,
}

impl Config {
    fn setup_request(&self) -> NgSetupRequest {
        NgSetupRequest {
            gnb: GlobalGnbId {
                plmn: self.plmn,
                gnb: self.id,
            },
            name: Some(self.name.clone()),
            tracking_areas: vec![SupportedTa {
                tac: self.tracking_area,
                plmns: vec![PlmnSupport {
                    plmn: self.plmn,
                    slices: self.slices.clone(),
                }],
            }],
            default_paging_drx: Some(PagingDrx::V128),
        }
    }

    /// The place of every phone, without the time, which a node does not know.
    fn location(&self) -> UserLocation {
        UserLocation {
            cell_plmn: self.plmn,
            cell: CellIdentity::new(self.id, CELL)
                .expect("a gNB identity leaves at least 4 of 36 bits for the cell"),
            tai: Tai {
                plmn: self.plmn,
                tac: self.tracking_area,
            },
            time_stamp: None,
        }
    }
}

/// How far the gNB got with its AMF.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Setup {
    NotStarted,
    Requested,
    Refused,
    Complete,
}

/// A simulated gNB.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gnb {
    config: Config,
    setup: Setup,
    connections: Connections,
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
            setup: Setup::NotStarted,
            connections: Connections::default(),
        })
    }

    /// Whether the AMF accepted the gNB, so that phones can connect.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.setup == Setup::Complete
    }

    fn request_setup(&mut self, ctx: &mut Ctx<'_>) {
        self.setup = Setup::Requested;
        self.send_n2(self.config.setup_request(), ctx);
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
        match uplink {
            Uplink::Connect { .. } if !self.is_ready() => reject(phone, ctx),
            Uplink::Connect { cause, s_tmsi, nas } => {
                self.lose(phone, ReleaseReason::Reconnected, ctx);
                let ran_ue_id = self.connections.add(phone);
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
                    ctx.emit(|| Event::PhoneConnected { phone, ran_ue_id });
                } else {
                    self.connections.remove(ran_ue_id);
                    reject(phone, ctx);
                }
            }
            Uplink::Nas(nas) => {
                let connection = self.connections.of_phone(phone);
                if let Some((ran_ue_id, amf_ue_id)) =
                    connection.and_then(|c| Some((c.ran_id, c.amf_id?)))
                {
                    let message = UplinkNasTransport {
                        amf_ue_id,
                        ran_ue_id,
                        nas,
                        location: Some(self.config.location()),
                    };
                    self.send_n2(message, ctx);
                    return;
                }
                // Without the number that the AMF gives the phone, there is no way
                // to pass the message on.
                if connection.is_none() {
                    ctx.send(phone, Message::Downlink(Downlink::Release));
                }
                ctx.emit(|| Event::Unexpected { from: phone });
            }
            Uplink::Release => {
                if !self.lose(phone, ReleaseReason::PhoneLost, ctx) {
                    ctx.emit(|| Event::Unexpected { from: phone });
                }
            }
        }
    }

    /// Ends the connection of a phone that is gone, and asks the AMF to end it too
    /// (TS 38.413 §8.3.2.2). Returns whether there was one.
    fn lose(&mut self, phone: NodeId, reason: ReleaseReason, ctx: &mut Ctx<'_>) -> bool {
        let Some(connection) = self.connections.of_phone(phone) else {
            return false;
        };
        let ran_ue_id = connection.ran_id;
        if let Some(amf_ue_id) = connection.amf_id {
            // The numbers stay in use until the AMF answers (§10.6).
            self.connections.lose_phone(phone);
            let cause = CauseRadioNetwork::RadioConnectionWithUeLost;
            let request = UeContextReleaseRequest {
                amf_ue_id,
                ran_ue_id,
                sessions: None,
                cause: Some(Cause::RadioNetwork(cause)),
            };
            self.send_n2(request, ctx);
        } else {
            // There is no way to name the phone to the AMF. It finds out when it sends
            // something.
            self.connections.remove(ran_ue_id);
        }
        report_release(phone, ran_ue_id, reason, ctx);
        true
    }

    /// Ends a connection and tells the phone, if it is still there.
    fn release(&mut self, id: RanUeNgapId, reason: ReleaseReason, ctx: &mut Ctx<'_>) {
        let connection = self.connections.remove(id);
        if let Some(phone) = connection.and_then(|connection| connection.phone) {
            report_release(phone, id, reason, ctx);
            ctx.send(phone, Message::Downlink(Downlink::Release));
        }
    }
}

fn report_release(phone: NodeId, ran_ue_id: RanUeNgapId, reason: ReleaseReason, ctx: &mut Ctx<'_>) {
    ctx.emit(|| Event::PhoneReleased {
        phone,
        ran_ue_id,
        reason,
    });
}

/// Turns away a phone that is not connected.
fn reject(phone: NodeId, ctx: &mut Ctx<'_>) {
    ctx.send(phone, Message::Downlink(Downlink::Reject));
    ctx.emit(|| Event::PhoneRejected { phone });
}

impl Node for Gnb {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_>) {
        match input {
            Input::Start => self.request_setup(ctx),
            Input::Timer(Timer::RetrySetup) => {
                if self.setup == Setup::Refused {
                    self.request_setup(ctx);
                }
            }
            Input::Message { from, message } => match message {
                Message::N2(octets) if from == self.config.amf => self.handle_n2(&octets, ctx),
                Message::Uplink(uplink) if from != self.config.amf && from != ctx.node() => {
                    self.handle_uplink(from, uplink, ctx);
                }
                Message::N2(_) | Message::Uplink(_) | Message::Downlink(_) => {
                    ctx.emit(|| Event::Unexpected { from });
                }
            },
        }
    }
}
