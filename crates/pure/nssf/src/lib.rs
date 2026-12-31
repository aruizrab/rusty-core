//! Network slice selection function (NSSF).
//!
//! [`Nssf`] is the state machine. It knows which slices the network has and tells the AMF which
//! of them a phone gets (TS 29.531 §5.2). Its operator can take a slice away and bring it
//! back, everywhere or in some tracking areas. The AMFs that asked for it learn that at once
//! (§5.3):
//!
//! ```text
//! AMF                                    NSSF
//!  │── UpdateAvailability ───────────────>│ what the AMF and its gNBs support in each area
//!  │<── what may be used of it now ───────│
//!  │── Subscribe ────────────────────────>│
//!  │── SelectSlices, for each phone ─────>│
//!  │<── its slices, and why not others ───│
//!  │<── Notify ───────────────────────────│ after Withdraw or Restore
//!  │── DeleteAvailability ───────────────>│ when its last gNB is gone
//! ```
//!
//! # Which slices a phone gets
//!
//! Those that it asks for, may use and that there are where it is. If there are none, its
//! default ones that there are (TS 23.501 §5.15.5.2.1). The function names each slice that
//! the phone asked for and does not get. A slice that was taken away counts as missing in the
//! area, also if it was taken away everywhere: a phone does not ask again for one that is
//! refused in the whole network before it is switched off (TS 24.501 §4.6.2.2).
//!
//! # Which AMF
//!
//! The answer names a set of AMFs that support all slices of the phone where it is. That is the
//! set of the AMF that asks, if it can. If no set supports all, the phone gets what the AMF that
//! asks supports.
//!
//! # Requests that come late
//!
//! An AMF repeats what it says if it hears no answer, so an old request can arrive after a newer one.
//! Each says when it was made, and the NSSF refuses one that is older than the last.
//!
//! # What it leaves out
//!
//! - It only serves its own network, without roaming.
//! - It knows no instances of slices (NSI), groups of slices (NSSRG, NSAG) or load of a slice.
//! - It does not look for AMFs in an NRF, and knows only those that told it what they support.
//! - It never tells the phone a configured NSSAI.
//! - A subscription does not expire and cannot be ended. After an AMF deleted what it supports, there
//!   is nothing that the NSSF would tell it.
//! - It does not repeat a notice that is lost. The AMF learns of the change with the next one, or when
//!   a gNB comes or goes (issue #904).

#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use core::{fmt, time::Duration};

use rusty_core_codec::sbi::{
    OwnOverload, Request, RequestId,
    nnssf::{
        self, AreaSlices, DeleteAvailability, Error, Notify, SelectSlices, SelectedSlices,
        Subscribe, UpdateAvailability,
    },
};
use rusty_core_node::{Ctx, HideKeys, Input, Node, NodeId};
use rusty_core_types::{
    AmfSet, Gather as _, Plmn, Snssai, Tac, Tai,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

/// What an operator decides about an NSSF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The network that it serves.
    pub plmn: Plmn,
    /// The slices of that network.
    pub slices: BTreeSet<Snssai>,
}

/// What an operator tells the NSSF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    /// Take a slice away.
    Withdraw {
        /// The slice.
        slice: Snssai,
        /// The tracking areas where it goes away, or everywhere.
        areas: Option<BTreeSet<Tac>>,
    },
    /// Bring a slice back that was taken away.
    Restore {
        /// The slice.
        slice: Snssai,
        /// The tracking areas where it comes back, or everywhere. After it was taken away
        /// everywhere, only everywhere does something.
        areas: Option<BTreeSet<Tac>>,
        /// If it comes back everywhere, the areas where it stays away nevertheless.
        except: BTreeSet<Tac>,
    },
}

/// What the NSSF and its peers send each other.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Message {
    /// To the NSSF, from whoever operates it.
    Command(Command),
    /// To or from an AMF.
    Nnssf(nnssf::Message),
}

impl HideKeys for Message {
    /// None of them carries a key.
    fn without_keys(&self) -> Self {
        match self {
            Self::Command(
                Command::Withdraw { slice: _, areas: _ }
                | Command::Restore {
                    slice: _,
                    areas: _,
                    except: _,
                },
            ) => self.clone(),
            Self::Nnssf(message) => Self::Nnssf(message.without_keys()),
        }
    }
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(command) => command.fmt(f),
            Self::Nnssf(message) => message.fmt(f),
        }
    }
}

/// The NSSF sets no timers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timer {}

/// What the NSSF reports about itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Event {
    /// An AMF said what it supports.
    AvailabilityUpdated(AmfSet),
    /// An AMF of this set supports nothing any more.
    AvailabilityDeleted(AmfSet),
    /// A slice went away.
    SliceWithdrawn {
        /// The slice.
        slice: Snssai,
        /// The tracking areas where it went away, or everywhere.
        areas: Option<BTreeSet<Tac>>,
    },
    /// A slice came back.
    SliceRestored {
        /// The slice.
        slice: Snssai,
        /// The tracking areas where it came back, or everywhere.
        areas: Option<BTreeSet<Tac>>,
        /// If it came back everywhere, the areas where it stays away nevertheless.
        except: BTreeSet<Tac>,
    },
    /// It refused a request.
    Refused(Error),
    /// It dropped a message that an NSSF does not expect.
    Ignored,
}

/// The state of an NSSF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nssf {
    config: Config,
    /// The slices that were taken away.
    withdrawn: BTreeMap<Snssai, Withdrawal>,
    /// The AMFs that said what they support.
    amfs: BTreeMap<NodeId, KnownAmf>,
    /// The number of the next request to an AMF.
    next_request: u64,
    /// What it tells others while it gets more messages than it can handle.
    overload: OwnOverload,
}

/// Where a slice was taken away.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Withdrawal {
    everywhere: bool,
    areas: BTreeSet<Tac>,
}

/// What the NSSF knows about an AMF.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct KnownAmf {
    /// `None` until it says what it supports, and after it deleted that.
    set: Option<AmfSet>,
    /// What it supports in each area.
    supported: BTreeMap<Tac, BTreeSet<Snssai>>,
    /// The areas for which it wants to know when that changes, and the number of the request that
    /// said so.
    subscription: Option<(RequestId, BTreeSet<Tac>)>,
    /// When it made its last request about these things, and the number of that.
    latest: Option<(Duration, RequestId)>,
}

impl Nssf {
    /// Creates an NSSF that knows no AMF yet. All slices are there.
    #[must_use]
    pub const fn new(config: Config) -> Self {
        Self {
            config,
            withdrawn: BTreeMap::new(),
            amfs: BTreeMap::new(),
            next_request: 0,
            overload: OwnOverload::new(None),
        }
    }

    /// What it adds to its answers while it gets more messages than it can handle (TS 29.500 §6.4.3). Whoever runs it
    /// says whether it does, because it cannot know that by itself. Usually it says nothing.
    #[must_use]
    pub const fn overload(&mut self) -> &mut OwnOverload {
        &mut self.overload
    }

    /// Whether the slice is one of the network and was not taken away in this area.
    #[must_use]
    pub fn offers(&self, slice: Snssai, area: Tac) -> bool {
        let is_gone = |gone: &Withdrawal| gone.everywhere || gone.areas.contains(&area);
        self.config.slices.contains(&slice) && !self.withdrawn.get(&slice).is_some_and(is_gone)
    }

    /// Finds the slices of a phone, and who serves them (TS 29.531 §5.2.2.2.2).
    fn select(&self, from: NodeId, question: &SelectSlices) -> Result<SelectedSlices, Error> {
        let area = self.area(question.area)?;
        let offered = |slices: &BTreeSet<Snssai>| -> BTreeSet<Snssai> {
            let slices = slices.iter().copied();
            slices.filter(|slice| self.offers(*slice, area)).gather()
        };
        let there = |amf: &KnownAmf| amf.supported.get(&area).map_or_default(offered);
        let asking = self.amfs.get(&from).filter(|amf| amf.set.is_some());
        // Nothing is known about an AMF that did not say anything, so it may support all.
        let own = asking.map_or_else(|| offered(&self.config.slices), there);
        let any = (self.amfs.values().map(there)).fold(own.clone(), |all, its| &all | &its);

        let select = |available| (question.subscribed).select(&question.requested, available);
        let wanted = select(&any);
        let has_all = |amf: &&KnownAmf| {
            let there = there(amf);
            wanted.iter().all(|slice| there.contains(slice))
        };
        // The one that asks comes first, because then the phone need not change its AMF.
        let best = asking.into_iter().chain(self.amfs.values()).find(has_all);
        let (allowed, available, amf_set) = match best {
            Some(amf) => (wanted, any, amf.set),
            None => (select(&own), own, asking.and_then(|amf| amf.set)),
        };
        if allowed.is_empty() {
            return Err(Error::SnssaiNotSupported);
        }
        let in_network: BTreeSet<_> = (question.subscribed.iter())
            .filter(|slice| self.config.slices.contains(slice))
            .gather();
        let requested: BTreeSet<_> = question.requested.iter().copied().gather();
        let not_in_network: Vec<_> = requested.difference(&in_network).copied().collect();
        let not_in_area = requested.intersection(&in_network).copied();
        Ok(SelectedSlices {
            allowed,
            not_in_network,
            not_in_area: (not_in_area.filter(|slice| !available.contains(slice))).collect(),
            amf_set,
        })
    }

    /// Whether a request is not older than the last one of the AMF. A copy of the last one is fine.
    fn check_order(
        &mut self,
        from: NodeId,
        originated: Duration,
        id: RequestId,
    ) -> Result<(), Error> {
        let latest = &mut self.amfs.entry(from).or_default().latest;
        if *latest > Some((originated, id)) {
            return Err(Error::LateOverlappingRequest);
        }
        *latest = Some((originated, id));
        Ok(())
    }

    /// Takes over what an AMF supports, and says what of it may be used (§5.3.2.2.1).
    fn update(
        &mut self,
        from: NodeId,
        Request {
            id,
            operation: update,
        }: &Request<UpdateAvailability>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<Vec<AreaSlices>, Error> {
        self.check_order(from, update.originated, *id)?;
        let mut supported = BTreeMap::<_, BTreeSet<_>>::new();
        for area in &update.supported {
            let slices = supported.entry(self.area(area.area)?).or_default();
            slices.extend(area.slices.iter().copied());
        }
        // Table 6.2.3.2.3.1-2.
        if !(supported.values()).all(|slices| slices.is_subset(&self.config.slices)) {
            return Err(Error::SnssaiNotSupported);
        }
        let known = self.amfs.entry(from).or_default();
        known.set = Some(update.amf_set);
        known.supported = supported;
        ctx.emit(|| Event::AvailabilityUpdated(update.amf_set));
        Ok((self.amfs.get(&from)).map_or_default(|amf| self.authorized(amf, |_| true)))
    }

    /// Forgets what an AMF supports (§5.3.2.6.1).
    fn delete(
        &mut self,
        from: NodeId,
        Request { id, operation }: &Request<DeleteAvailability>,
        ctx: &mut Ctx<'_, Self>,
    ) -> Result<(), Error> {
        self.check_order(from, operation.originated, *id)?;
        let known = self.amfs.entry(from).or_default();
        known.supported.clear();
        let set = known.set.take().ok_or(Error::ResourceNotFound)?;
        ctx.emit(|| Event::AvailabilityDeleted(set));
        Ok(())
    }

    /// Remembers in which areas an AMF wants to know about changes (§5.3.2.3.1).
    fn subscribe(
        &mut self,
        from: NodeId,
        Request { id, operation }: &Request<Subscribe>,
    ) -> Result<Vec<AreaSlices>, Error> {
        self.check_order(from, operation.originated, *id)?;
        let areas = operation.areas.iter().map(|area| self.area(*area));
        let areas = areas.collect::<Result<BTreeSet<_>, _>>()?;
        // If it has not said yet what it supports, there is nothing to tell it before it does.
        self.amfs.entry(from).or_default().subscription = Some((*id, areas));
        Ok((self.amfs.get(&from))
            .and_then(|amf| self.known_to(amf))
            .map_or_default(|notice| notice.authorized))
    }

    /// The number of an area in the network that this function serves.
    fn area(&self, area: Tai) -> Result<Tac, Error> {
        let is_ours = area.plmn == self.config.plmn;
        is_ours
            .then_some(area.tac)
            .ok_or(Error::MandatoryIeIncorrect)
    }

    /// What of the slices that an AMF supports may be used, in some of its areas. An area
    /// without any is left out.
    fn authorized(&self, amf: &KnownAmf, concerns: impl Fn(Tac) -> bool) -> Vec<AreaSlices> {
        let areas = amf.supported.iter().filter(|(area, _)| concerns(**area));
        let areas = areas.map(|(&tac, slices)| AreaSlices {
            area: Tai {
                plmn: self.config.plmn,
                tac,
            },
            slices: (slices.iter().copied())
                .filter(|slice| self.offers(*slice, tac))
                .collect(),
        });
        areas.filter(|area| !area.slices.is_empty()).collect()
    }

    /// What an AMF has to know, if it subscribed.
    fn known_to(&self, amf: &KnownAmf) -> Option<Notify> {
        let (subscription, areas) = amf.subscription.as_ref()?;
        Some(Notify {
            subscription: *subscription,
            authorized: self.authorized(amf, |area| areas.contains(&area)),
        })
    }

    /// What each AMF that subscribed has to know.
    fn known_to_amfs(&self) -> BTreeMap<NodeId, Notify> {
        (self.amfs.iter())
            .filter_map(|(id, amf)| Some((*id, self.known_to(amf)?)))
            .gather()
    }

    /// Does what the operator says, and tells the AMFs for which that changes something
    /// (§5.3.2.5.1).
    fn obey(&mut self, command: Command, ctx: &mut Ctx<'_, Self>) {
        let before = self.known_to_amfs();
        match command {
            Command::Withdraw { slice, areas } => {
                let gone = self.withdrawn.entry(slice).or_default();
                match &areas {
                    Some(areas) => gone.areas.extend(areas),
                    None => gone.everywhere = true,
                }
                ctx.emit(|| Event::SliceWithdrawn { slice, areas });
            }
            Command::Restore {
                slice,
                areas,
                except,
            } => {
                if let Some(gone) = self.withdrawn.get_mut(&slice) {
                    match &areas {
                        Some(areas) => gone.areas.retain(|area| !areas.contains(area)),
                        None => {
                            *gone = Withdrawal {
                                everywhere: false,
                                areas: except.clone(),
                            }
                        }
                    }
                    if *gone == Withdrawal::default() {
                        self.withdrawn.remove(&slice);
                    }
                }
                ctx.emit(|| Event::SliceRestored {
                    slice,
                    areas,
                    except,
                });
            }
        }
        for (amf, operation) in self.known_to_amfs() {
            if before.get(&amf) != Some(&operation) {
                let id = RequestId(self.next_request);
                self.next_request += 1;
                let message = nnssf::Message::Notify(Request { id, operation });
                ctx.send(amf, Message::Nnssf(message));
            }
        }
    }

    fn receive(&mut self, from: NodeId, message: nnssf::Message, ctx: &mut Ctx<'_, Self>) {
        let (answer, refused) = match message {
            nnssf::Message::SelectSlices(request) => {
                let result = self.select(from, &request.operation);
                let refused = result.as_ref().err().copied();
                let response = request.respond(result);
                (nnssf::Message::SelectSlicesResponse(response), refused)
            }
            nnssf::Message::UpdateAvailability(request) => {
                let result = self.update(from, &request, ctx);
                let refused = result.as_ref().err().copied();
                let response = request.respond(result);
                (
                    nnssf::Message::UpdateAvailabilityResponse(response),
                    refused,
                )
            }
            nnssf::Message::DeleteAvailability(request) => {
                let result = self.delete(from, &request, ctx);
                let refused = result.err();
                let response = request.respond(result);
                (
                    nnssf::Message::DeleteAvailabilityResponse(response),
                    refused,
                )
            }
            nnssf::Message::Subscribe(request) => {
                let result = self.subscribe(from, &request);
                let refused = result.as_ref().err().copied();
                let response = request.respond(result);
                (nnssf::Message::SubscribeResponse(response), refused)
            }
            // An AMF that does not take it keeps what it knew. There is nothing to do.
            nnssf::Message::NotifyResponse(_) => return,
            nnssf::Message::SelectSlicesResponse(_)
            | nnssf::Message::UpdateAvailabilityResponse(_)
            | nnssf::Message::DeleteAvailabilityResponse(_)
            | nnssf::Message::SubscribeResponse(_)
            | nnssf::Message::Notify(_) => {
                ctx.emit(|| Event::Ignored);
                return;
            }
        };
        if let Some(error) = refused {
            ctx.emit(|| Event::Refused(error));
        }
        let answer = answer.telling(self.overload.tell(ctx.now()));
        ctx.send(from, Message::Nnssf(answer));
    }
}

impl Node for Nssf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    /// It keeps everything on a disk, so that no AMF misses that a slice went away.
    fn restart_after(&mut self, before: &Self) {
        self.clone_from(before);
    }

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => {}
            Input::Message { from, message } => match message {
                Message::Command(command) => self.obey(command, ctx),
                Message::Nnssf(message) => self.receive(from, message, ctx),
            },
            Input::Timer(timer) => match timer {},
        }
    }
}
