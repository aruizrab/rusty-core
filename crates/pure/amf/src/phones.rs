//! The phones that are connected, how far each one got, and the keys of those that
//! left.

use alloc::{boxed::Box, vec::Vec};

use rusty_core_codec::{
    eap,
    nas::{self, GmmCause, KeySet, RefusedSlice, SecurityContext, UeSecurityCapability},
    ngap::{self, AmfUeNgapId, Cause, CauseRadioNetwork, ChainingCount, NasPdu, RanUeNgapId},
    sbi::{
        RequestId, SubscribedSlices, SupiOrSuci,
        nausf::{self, AuthCtxId, Authentication},
        neir, nnsacf, nnssf, nudm,
    },
    session::Ambr,
};
use rusty_core_crypto::key::{HresStar, KAmf, KGnb, NextHop, ResStar, exposed};
use rusty_core_node::{NodeId, Time, TimerId};
use rusty_core_types::{
    Guti, Imeisv, PduSessionId, Snssai, Supi, Tai, Tmsi,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
};
use serde::{Deserialize, Serialize};

use crate::{
    Message,
    admission::Admission,
    configuration::{Entitlement, SliceChange},
    congestion::Urgency,
    handover::Handover,
    path_switch::PathSwitch,
    sessions::{Activation, Delivery, radio::RadioSessions},
    tunnel_move::TunnelMove,
    waiting::PHONE_TIMEOUT,
};

/// How many messages can wait for one phone. Our choice: two for each of the 15 sessions
/// that a phone can have (TS 24.007 §11.2.3.1b), and some more.
const MAX_HELD: usize = 32;

/// How many gNBs that a phone just left are remembered. Our choice.
const MAX_LEFT: usize = 4;

/// How many counts are kept for the messages that give a phone new keys. Our choice: half
/// of what is left when that starts.
const RESERVE: u32 = SecurityContext::RENEW_AT / 2;

/// Where a phone is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Connection {
    pub gnb: NodeId,
    /// The number that the gNB gave the phone.
    pub ran_id: RanUeNgapId,
    pub tracking_area: Tai,
}

/// A phone at a gNB, as the AMF knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnN2 {
    /// Who it is, once it proved that.
    pub supi: Option<Supi>,
    /// The gNB.
    pub gnb: NodeId,
    /// The number that the gNB gave it. `None` if that was only asked to take it over.
    pub ran_id: Option<RanUeNgapId>,
    /// The one that the AMF gave it there.
    pub amf_id: AmfUeNgapId,
}

/// A phone that is connected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Phone {
    connection: Connection,
    /// How urgent it was when it connected.
    #[serde(default)]
    urgency: Urgency,
    step: Step,
    /// Why the gNB was told to let it go, if it was. Nothing else happens with it then.
    released: Option<Cause>,
    /// Whether the gNB got what it needs to serve the phone.
    has_context: bool,
    /// The question to another function that this phone waits for.
    question: Option<Box<Question>>,
    /// What ends the current step if nothing else does.
    deadline: Option<Deadline>,
    /// Who it is, once it proved that.
    supi: Option<Supi>,
    numbers: Numbers,
    /// The keys that protect the connection, once the phone uses them.
    security: Option<Security>,
    /// What waits until the phone has switched to new keys or another gNB, or has updated its
    /// registration, in the order of arrival.
    held: Vec<Delivery>,
    /// What a move to another gNB left open.
    move_rest: Option<Box<MoveRest>>,
    /// What the gNB was told about the sessions of the phone.
    radio: RadioSessions,
    /// The user planes that the phone waits for, if it asked for some.
    activation: Option<Box<Activation>>,
    /// Its way to another gNB.
    handover: Option<Box<Handover>>,
    /// It is at another gNB already, and the SMFs have to know.
    path_switch: Option<Box<PathSwitch>>,
    /// Its gNB wants its packets in other tunnels, and the SMFs have to know.
    tunnel_move: Option<Box<TunnelMove>>,
    /// Where the next key for a gNB comes from, once one has a key.
    keys: Option<KeyChain>,
    /// What a phone that is registered needs to come back, unless its step has that.
    profile: Option<Box<Profile>>,
    /// What decides its slices, if they can change while it is registered.
    entitlement: Option<Box<Entitlement>>,
    /// Other slices, of which it was told and that it has not confirmed yet.
    slice_change: Option<Box<SliceChange>>,
    /// The most that all its sessions may use together, as its gNB knows it.
    told_limit: ToldLimit,
    /// Whether it counts as new: it did not prove who it is, lost its keys, or has a newer
    /// connection. All others belong to different subscribers.
    is_new: bool,
    /// Whether the phone has another connection that counts for it. This one is for a handover, or
    /// left over from it.
    is_second: bool,
}

/// What can still come after a phone went to another gNB: messages that its old one could not give to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct MoveRest {
    /// Messages that wait for the phone to be at its new gNB.
    not_delivered: Vec<NotDelivered>,
    /// The gNBs that it left without a new number, its number there, and when.
    left: Vec<(NodeId, RanUeNgapId, Time)>,
    /// If it got a new number and this is the old one, the new one.
    moved_to: Option<AmfUeNgapId>,
}

/// A message of the AMF that a gNB could not give to a phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct NotDelivered {
    /// The count that it was sent with.
    count: u32,
    nas: NasPdu,
    /// When the gNB said so. `None` once a handover or path switch goes on, whose end counts.
    since: Option<Time>,
}

fn is_recent(since: Time, now: Time) -> bool {
    now.since(since) <= PHONE_TIMEOUT
}

/// Where the next key for the radio comes from (TS 33.501 §6.9.2.1.1). It is made only when a
/// gNB needs it, which gives the same as to make it in advance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum KeyChain {
    /// The gNB got this key, with the count 0.
    Start(#[serde(with = "exposed")] KGnb),
    /// The last key that a gNB got after that, and its count.
    Link(ChainingCount, #[serde(with = "exposed")] NextHop),
    /// The phone has a new `K_AMF`, but its gNB still has a key from the old one (issue #141).
    /// This one is from the new one, and starts a chain once a gNB uses it.
    Changed(#[serde(with = "exposed")] KGnb),
}

impl KeyChain {
    /// A gNB got the last key that [`Phones::key_for_next_gnb`] gave.
    fn in_use(self) -> Self {
        match self {
            Self::Changed(key) => Self::Start(key),
            keys => keys,
        }
    }
}

impl Phone {
    /// Keeps what a registered phone needs to come back, before its step is dropped.
    fn remember(&mut self) {
        if let Some(profile) = Profile::of(&self.step) {
            self.profile = Some(Box::new(profile));
        }
    }
}

/// What the AMF needs to serve a registered phone again on another connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Profile {
    /// The algorithms that the phone supports.
    pub capability: UeSecurityCapability,
    /// See [`Request::reads_extended_refusals`].
    pub reads_extended_refusals: bool,
    pub registration: Registration,
}

impl Profile {
    /// `None` if the phone was not accepted.
    fn of(step: &Step) -> Option<Self> {
        let registration = match step {
            Step::Accepted { registration, .. } => registration,
            other => other.registration()?,
        };
        let request = step.request()?;
        Some(Self {
            capability: request.capability.clone(),
            reads_extended_refusals: request.reads_extended_refusals,
            registration: registration.clone(),
        })
    }
}

/// Whether a phone can get a message that it did not ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    /// The AMF does not know the phone, or only from an earlier registration.
    Unknown,
    /// The phone is registered, but not connected or about to be let go.
    Idle,
    /// It is registering.
    Registering(AmfUeNgapId),
    /// It was accepted, but has not confirmed that yet.
    Accepted(AmfUeNgapId),
    /// It is registered, and was told to use new keys. It takes the old ones for wrong
    /// from then on, and the AMF cannot use the new ones before the phone confirms them.
    ChangingKeys(AmfUeNgapId),
    /// It is registered, and another gNB is about to take it over or just did.
    HandingOver(AmfUeNgapId),
    /// It is registered and connected.
    Registered(AmfUeNgapId),
}

/// A timer that runs while the AMF waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Deadline {
    timer: TimerId,
    /// How often it expired already in this step.
    expired: u8,
}

/// The temporary numbers of a phone.
///
/// A new one comes with the Registration Accept. Until the phone says that it got it,
/// it may still use the one before (TS 24.501 §5.5.1.2.8 a and c).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Numbers {
    /// The one that the phone used or confirmed last.
    confirmed: Option<Tmsi>,
    /// The one that it was given since.
    given: Option<Tmsi>,
}

impl Numbers {
    fn all(self) -> impl Iterator<Item = Tmsi> {
        self.confirmed.into_iter().chain(self.given)
    }
}

/// A question to another function.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Question {
    /// Comes back in the answer.
    pub id: RequestId,
    pub to: NodeId,
    /// The whole question, to repeat it.
    pub asked: Asked,
}

/// What the AMF asks about a phone that registers. A whole [`Message`] can be more, and copying
/// that takes much more code, which a browser has to download.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Asked {
    Nausf(nausf::Message),
    Neir(neir::Message),
    Nnsacf(nnsacf::Message),
    Nnssf(nnssf::Message),
    Nudm(nudm::Message),
}

impl From<Asked> for Message {
    fn from(asked: Asked) -> Self {
        match asked {
            Asked::Nausf(message) => Self::Nausf(message),
            Asked::Neir(message) => Self::Neir(message),
            Asked::Nnsacf(message) => Self::Nnsacf(message),
            Asked::Nnssf(message) => Self::Nnssf(message),
            Asked::Nudm(message) => Self::Nudm(message),
        }
    }
}

/// Whom the AMF authenticates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Subject {
    pub identity: SupiOrSuci,
    /// What the phone said to challenges that others replaced. The phone answers each copy of a
    /// challenge, so this can come again.
    pub earlier: Vec<Earlier>,
}

/// What a phone said to an earlier challenge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Earlier {
    /// The answer has this HXRES*.
    Answer {
        rand: [u8; 16],
        #[serde(with = "exposed")]
        hxres_star: HresStar,
    },
    /// The sequence number did not fit. AUTS depends on the challenge.
    NotInStep([u8; 14]),
    /// With EAP. The answer names its request, but an AUSF that restarted can use the same number
    /// for another one.
    Eap(eap::Packet),
}

impl From<SupiOrSuci> for Subject {
    fn from(identity: SupiOrSuci) -> Self {
        let earlier = Vec::new();
        Self { identity, earlier }
    }
}

impl Subject {
    /// Whether this is the answer to an earlier challenge.
    pub(crate) fn answered_with(&self, answer: &ResStar) -> bool {
        self.earlier.iter().any(|earlier| match earlier {
            // Compares in constant time.
            Earlier::Answer { rand, hxres_star } => HresStar::derive(rand, answer) == *hxres_star,
            Earlier::NotInStep(_) | Earlier::Eap(_) => false,
        })
    }
}

/// How far a phone got with its registration (TS 23.502 §4.2.2.2.2), and what is
/// needed to go on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Step {
    /// The phone was asked for its SUCI.
    Identity(Request),
    /// The AUSF was asked for a challenge.
    Challenge { request: Request, subject: Subject },
    /// The phone was given the challenge.
    Answer {
        request: Request,
        subject: Subject,
        authentication: Authentication,
    },
    /// The AUSF was asked whether the answer is right.
    Confirmation {
        request: Request,
        subject: Subject,
        context: AuthCtxId,
    },
    /// The phone was told to protect its messages with new keys.
    SecurityMode {
        request: Request,
        new: Security,
        /// That the authentication succeeded, if it was with EAP.
        eap: Option<eap::Packet>,
    },
    /// The phone was asked which device it uses.
    DeviceIdentity {
        request: Request,
        #[serde(with = "exposed")]
        k_gnb: KGnb,
    },
    /// The equipment identity register was asked about that device.
    EquipmentCheck {
        request: Request,
        #[serde(with = "exposed")]
        k_gnb: KGnb,
        pei: Imeisv,
    },
    /// The UDM was told that this AMF serves the phone.
    UdmRegistration {
        request: Request,
        #[serde(with = "exposed")]
        k_gnb: KGnb,
    },
    /// The UDM was asked what the phone may do.
    AccessData {
        request: Request,
        #[serde(with = "exposed")]
        k_gnb: KGnb,
    },
    /// The NSSF was asked which slices the phone gets.
    SliceSelection {
        request: Request,
        #[serde(with = "exposed")]
        k_gnb: KGnb,
        /// Those that it may use.
        subscribed: SubscribedSlices,
        /// Whether the NSSF knew the area when it was asked.
        is_known: bool,
    },
    /// The NSACF was asked whether the slices of the phone have room for it.
    Admission {
        admission: Admission,
        #[serde(with = "exposed")]
        k_gnb: KGnb,
    },
    /// The phone was accepted, and has to say that it got its temporary identity.
    Accepted {
        request: Request,
        registration: Registration,
    },
    /// The phone is registered.
    Registered {
        request: Request,
        registration: Registration,
    },
    /// The phone is not registered any more, and was told to leave because of this.
    Removal(GmmCause),
    /// The gNB was told to let the phone go.
    Release,
}

impl Step {
    pub(crate) const fn request(&self) -> Option<&Request> {
        match self {
            Self::Identity(request)
            | Self::Challenge { request, .. }
            | Self::Answer { request, .. }
            | Self::Confirmation { request, .. }
            | Self::SecurityMode { request, .. }
            | Self::DeviceIdentity { request, .. }
            | Self::EquipmentCheck { request, .. }
            | Self::UdmRegistration { request, .. }
            | Self::AccessData { request, .. }
            | Self::SliceSelection { request, .. }
            | Self::Admission {
                admission: Admission { request, .. },
                ..
            }
            | Self::Accepted { request, .. }
            | Self::Registered { request, .. } => Some(request),
            Self::Removal(_) | Self::Release => None,
        }
    }

    /// What the phone got, if it completed its registration.
    pub(crate) fn registration(&self) -> Option<&Registration> {
        match self {
            Self::Registered { registration, .. } => Some(registration),
            other => other.request()?.registered.as_ref(),
        }
    }

    /// The same, to change it.
    fn registration_mut(&mut self) -> Option<&mut Registration> {
        match self {
            Self::Registered { registration, .. } => Some(registration),
            Self::Identity(request)
            | Self::Challenge { request, .. }
            | Self::Answer { request, .. }
            | Self::Confirmation { request, .. }
            | Self::SecurityMode { request, .. }
            | Self::DeviceIdentity { request, .. }
            | Self::EquipmentCheck { request, .. }
            | Self::UdmRegistration { request, .. }
            | Self::AccessData { request, .. }
            | Self::SliceSelection { request, .. }
            | Self::Admission {
                admission: Admission { request, .. },
                ..
            }
            | Self::Accepted { request, .. } => request.registered.as_mut(),
            Self::Removal(_) | Self::Release => None,
        }
    }
}

/// What a gNB was told about how much all sessions of a phone may use together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ToldLimit {
    now: Option<Ambr>,
    certainty: Certainty,
}

/// Whether the gNB goes by the last limit that it was told. If the phone moves on before that, the
/// next gNB may only know an older one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Certainty {
    #[default]
    Certain,
    /// It has not answered the only change.
    Asked,
    /// Several changes are on their way, and no answer says which of them it is about.
    AskedAgain,
    /// It has not answered, but was asked only to do what it does already.
    Repeated,
    /// The phone moved before it was certain, so its gNB has to be told again.
    Lost,
}

impl ToldLimit {
    /// The gNB got it together with the phone.
    pub(crate) const fn new(now: Option<Ambr>) -> Self {
        Self {
            now,
            certainty: Certainty::Certain,
        }
    }

    pub(crate) const fn is_none(&self) -> bool {
        self.now.is_none()
    }

    /// Notes a limit that a request for a change tells the gNB, or returns `false` if it needs none.
    pub(crate) fn change(&mut self, limit: Ambr) -> bool {
        let is_needed = self.now != Some(limit) || self.certainty == Certainty::Lost;
        if is_needed {
            self.now = Some(limit);
            self.certainty = match self.certainty {
                Certainty::Certain | Certainty::Lost => Certainty::Asked,
                Certainty::Asked | Certainty::AskedAgain | Certainty::Repeated => {
                    Certainty::AskedAgain
                }
            };
        }
        is_needed
    }

    /// The same for a request to set a session up. Without the first of these, a gNB has no session
    /// of the phone, with which that could move on. The answers to later ones are not followed.
    pub(crate) fn set_up(&mut self, limit: Ambr) -> bool {
        let is_first = self.now.is_none();
        let is_needed = self.change(limit);
        if is_first {
            self.certainty = Certainty::Certain;
        } else if is_needed {
            self.certainty = Certainty::AskedAgain;
        }
        is_needed
    }

    /// The limit for a request about something else, whose answer looks the same.
    pub(crate) fn repeat(&mut self) -> Option<Ambr> {
        let limit = self.now?;
        self.certainty = match self.certainty {
            Certainty::Certain | Certainty::Repeated => Certainty::Repeated,
            Certainty::Lost => Certainty::Asked,
            Certainty::Asked | Certainty::AskedAgain => Certainty::AskedAgain,
        };
        Some(limit)
    }

    /// Whether an answer of the gNB can be about another limit than before.
    pub(crate) fn is_new(&self) -> bool {
        !matches!(self.certainty, Certainty::Certain | Certainty::Repeated)
    }

    /// The gNB did what a request says. Returns whether that can be about another limit than before.
    pub(crate) fn confirm(&mut self) -> bool {
        let is_new = self.is_new();
        if matches!(self.certainty, Certainty::Asked | Certainty::Repeated) {
            self.certainty = Certainty::Certain;
        }
        is_new
    }

    /// The phone moved without the AMF. Its gNB before may have refused a change because of that,
    /// or told the new one nothing of it.
    pub(crate) fn moved(&mut self) {
        if self.certainty != Certainty::Certain {
            self.certainty = Certainty::Lost;
        }
    }
}

/// What a phone asked for, as far as it is needed later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Request {
    /// The algorithms that the phone supports.
    pub capability: UeSecurityCapability,
    /// The number of the keys that it already had.
    pub old_key_set: Option<u8>,
    /// The slices that it asks for.
    pub slices: Vec<Snssai>,
    /// Those of them that it may not use, once that is decided.
    pub refused_slices: Vec<RefusedSlice>,
    /// Whether the phone can learn that a slice is full (ER-NSSAI, TS 24.501 §9.11.3.1).
    pub reads_extended_refusals: bool,
    /// Whether it has to send the request again, because this one was protected with
    /// keys that the AMF does not have.
    pub resend: bool,
    /// The octets of the request without protection, to notice when it comes again.
    pub whole: Vec<u8>,
    /// Whether it says which sessions the phone has. Then the answer says it too.
    pub says_sessions: bool,
    /// What was already repaired because the phone refused a challenge.
    pub repaired: Repaired,
    /// What the phone got, if it is registered and only gets new keys or updates that.
    pub registered: Option<Registration>,
}

/// What the AMF does only once in an authentication, so that it ends (such as TS 24.501
/// §5.4.1.3.7 e and f). One does not count for the other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Repaired {
    /// The sequence number, by the home network.
    pub sequence_number: bool,
    /// The number of the keys.
    pub key_set: bool,
    /// The challenge itself, because the AUSF forgot it.
    pub challenge: bool,
}

/// What an authentication gave the phone and the AMF. It outlives the connection, so
/// that the phone need not be authenticated again (TS 33.501 §6.8.1.1.2.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Security {
    /// The number of the keys, from 0 to 6.
    pub key_set: u8,
    #[serde(with = "exposed")]
    pub k_amf: KAmf,
    pub context: SecurityContext,
    /// The counts of messages that a gNB may not have sent again: those that it did already, and the copies.
    /// Older ones than these are not accepted at all.
    not_again: Vec<u32>,
}

impl Security {
    /// Security for new keys, with which nothing was sent yet.
    pub(crate) const fn new(key_set: u8, k_amf: KAmf, context: SecurityContext) -> Self {
        Self {
            key_set,
            k_amf,
            context,
            not_again: Vec::new(),
        }
    }

    /// A message with this count is sent again at most this once.
    fn only_once(&mut self, count: u32) {
        if self.not_again.len() >= SecurityContext::OWN {
            // One of them is so old that the keys do not open it any more, and that is the lowest.
            let lowest = self
                .not_again
                .iter()
                .enumerate()
                .min_by_key(|(_, count)| **count);
            if let Some((index, _)) = lowest {
                self.not_again.swap_remove(index);
            }
        }
        self.not_again.push(count);
    }

    /// The key for the gNB. Derive it right after the message that completed the
    /// security mode control or, without one, started the connection
    /// (TS 33.501 §6.8.1.2.2).
    pub(crate) fn k_gnb(&self) -> KGnb {
        let count = self.context.last_received().map_or(0, u32::from);
        KGnb::derive(&self.k_amf, count)
    }
}

/// What a phone got when it was registered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    /// Its temporary identity.
    pub guti: Guti,
    /// The slices that it may use, 1 to 8.
    pub allowed_slices: Vec<Snssai>,
    /// The one of them that a data session gets if the phone names none.
    pub default_slice: Snssai,
}

/// A phone without a connection that can come back with its temporary identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Absent {
    numbers: Numbers,
    security: Security,
    profile: Option<Box<Profile>>,
    entitlement: Option<Box<Entitlement>>,
    /// Where it was connected last.
    tracking_area: Tai,
}

/// All phones that the AMF knows. An authenticated phone has one connection at most.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Phones {
    /// The number that a phone got last. 0 is none.
    last_id: u64,
    next_question: u64,
    by_id: BTreeMap<AmfUeNgapId, Box<Phone>>,
    by_question: BTreeMap<RequestId, AmfUeNgapId>,
    by_supi: BTreeMap<Supi, AmfUeNgapId>,
    /// How many of them count as new at each gNB. Those with none are not here.
    new_at: BTreeMap<NodeId, usize>,
    /// The connected phones of each gNB, by the numbers that it gave them.
    by_gnb: BTreeMap<NodeId, BTreeMap<RanUeNgapId, AmfUeNgapId>>,
    /// The phones that are about to move, by the number that they get at their new gNB. Once
    /// that gNB waits for them, they have a second connection there, which nothing knows by the
    /// identity of the phone.
    moving: BTreeMap<AmfUeNgapId, AmfUeNgapId>,
    /// Who has each temporary number, connected or not.
    by_tmsi: BTreeMap<Tmsi, Supi>,
    /// Those without a connection. There is one entry at most for each subscriber.
    absent: BTreeMap<Supi, Absent>,
    /// Those that are registered, connected or not. A phone that registers anew still counts as
    /// registered until it is accepted or rejected.
    registered: BTreeSet<Supi>,
}

impl Phones {
    /// How many are connected. One that moves counts once.
    pub(crate) fn connected(&self) -> usize {
        let phones = self.by_id.values();
        phones.filter(|phone| !phone.is_second).count()
    }

    /// All connections, also second ones, and those that a gNB was asked for.
    pub(crate) fn connections(&self) -> impl Iterator<Item = OnN2> {
        let there = self.by_id.iter().map(|(&amf_id, phone)| OnN2 {
            supi: self.supi(self.moves_to(amf_id).unwrap_or(amf_id)),
            gnb: phone.connection.gnb,
            ran_id: Some(phone.connection.ran_id),
            amf_id,
        });
        let asked_for = self.moving.iter().filter_map(|(&amf_id, id)| {
            let phone = self.by_id.get(id)?;
            let gnb = phone.handover.as_ref()?.gnb();
            (!self.by_id.contains_key(&amf_id)).then_some(OnN2 {
                supi: phone.supi,
                gnb,
                ran_id: None,
                amf_id,
            })
        });
        there.chain(asked_for)
    }

    /// Who has each temporary number.
    pub(crate) fn temporary_numbers(&self) -> impl Iterator<Item = (Tmsi, Supi)> {
        self.by_tmsi.iter().map(|(&tmsi, &supi)| (tmsi, supi))
    }

    /// How many are registered.
    pub(crate) fn registered(&self) -> usize {
        self.registered.len()
    }

    pub(crate) fn is_registered(&self, supi: Supi) -> bool {
        self.registered.contains(&supi)
    }

    /// A number for a connection, which no other has.
    ///
    /// Numbers count up, so that one is not used again soon after it became free
    /// (TS 38.413 §10.6). 0 would be valid (§9.3.3.1), but the gNB of UERANSIM takes it for none,
    /// and then does not say it in its messages.
    pub(crate) fn new_id(&mut self) -> AmfUeNgapId {
        loop {
            self.last_id += 1;
            let Ok(id) = AmfUeNgapId::try_from(self.last_id) else {
                self.last_id = 0;
                continue;
            };
            if !self.by_id.contains_key(&id) && !self.moving.contains_key(&id) {
                return id;
            }
        }
    }

    /// Adds a phone and gives it a number. Its gNB must not have another phone with the
    /// number in `connection`.
    pub(crate) fn connect(&mut self, connection: Connection, step: Step) -> AmfUeNgapId {
        let id = self.new_id();
        self.add(id, connection, step);
        *self.new_at.entry(connection.gnb).or_default() += 1;
        id
    }

    fn add(&mut self, id: AmfUeNgapId, connection: Connection, step: Step) {
        let phone = Phone {
            connection,
            urgency: Urgency::None,
            step,
            released: None,
            has_context: false,
            question: None,
            deadline: None,
            supi: None,
            numbers: Numbers::default(),
            security: None,
            held: Vec::new(),
            move_rest: None,
            radio: RadioSessions::default(),
            activation: None,
            handover: None,
            path_switch: None,
            tunnel_move: None,
            keys: None,
            profile: None,
            entitlement: None,
            slice_change: None,
            told_limit: ToldLimit::default(),
            is_new: true,
            is_second: false,
        };
        self.by_id.insert(id, Box::new(phone));
        let there = self.by_gnb.entry(connection.gnb).or_default();
        there.insert(connection.ran_id, id);
    }

    /// How many connections at this gNB and in total do not belong to a phone that proved who it
    /// is.
    pub(crate) fn new_phones(&self, gnb: NodeId) -> (usize, usize) {
        let there = self.new_at.get(&gnb).copied();
        (there.unwrap_or(0), self.new_at.values().sum())
    }

    pub(crate) fn is_new(&self, id: AmfUeNgapId) -> bool {
        self.by_id.get(&id).is_some_and(|phone| phone.is_new)
    }

    /// The connection does not belong to a phone with keys any more.
    pub(crate) fn count_as_new(&mut self, id: AmfUeNgapId) {
        if let Some(phone) = self.by_id.get_mut(&id)
            && !core::mem::replace(&mut phone.is_new, true)
        {
            *self.new_at.entry(phone.connection.gnb).or_default() += 1;
        }
    }

    /// A phone proved who it is, or is gone.
    fn no_longer_new(&mut self, id: AmfUeNgapId) {
        if let Some(phone) = self.by_id.get_mut(&id)
            && core::mem::take(&mut phone.is_new)
            && let Entry::Occupied(mut there) = self.new_at.entry(phone.connection.gnb)
        {
            *there.get_mut() -= 1;
            if *there.get() == 0 {
                there.remove();
            }
        }
    }

    /// Forgets a connection. Returns whether it was known. Stop its timer first.
    ///
    /// If the phone has a temporary identity and keys, those are kept.
    pub(crate) fn disconnect(&mut self, id: AmfUeNgapId) -> bool {
        self.drop_question(id);
        self.no_longer_new(id);
        let Some(mut phone) = self.by_id.remove(&id) else {
            return false;
        };
        phone.remember();
        self.leave(phone.connection, id);
        let numbers = phone.numbers;
        if let Some(supi) = phone.supi
            && self.by_supi.get(&supi) == Some(&id)
        {
            self.by_supi.remove(&supi);
            if let Some(security) = phone.security
                && numbers.all().next().is_some()
            {
                let absent = Absent {
                    numbers,
                    security,
                    profile: phone.profile,
                    entitlement: phone.entitlement,
                    tracking_area: phone.connection.tracking_area,
                };
                self.absent.insert(supi, absent);
                return true;
            }
            self.registered.remove(&supi);
        }
        self.free(numbers);
        true
    }

    fn free(&mut self, numbers: Numbers) {
        for tmsi in numbers.all() {
            self.by_tmsi.remove(&tmsi);
        }
    }

    /// Records that a phone is registered.
    pub(crate) fn begin_registration(&mut self, id: AmfUeNgapId) {
        self.registered.extend(self.supi(id));
    }

    /// Records that a phone is not registered any more. Returns whether it was. Its keys and
    /// temporary numbers stay.
    pub(crate) fn end_registration(&mut self, supi: Supi) -> bool {
        self.registered.remove(&supi)
    }

    /// Forgets the keys and the temporary numbers of a phone that has to start from the
    /// beginning.
    pub(crate) fn forget_keys(&mut self, id: AmfUeNgapId) {
        self.count_as_new(id);
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.security = None;
            // The phone may have a newer connection, which knows better.
            if let Some(supi) = phone.supi
                && self.by_supi.get(&supi) == Some(&id)
            {
                self.registered.remove(&supi);
            }
            let numbers = core::mem::take(&mut phone.numbers);
            self.free(numbers);
        }
    }

    /// Prepares for another request on the same connection. If that is not protected
    /// yet, the request can be from someone else.
    pub(crate) fn start_over(&mut self, id: AmfUeNgapId) {
        self.drop_question(id);
        let Some(phone) = self.by_id.get_mut(&id) else {
            return;
        };
        if phone.security.is_none() {
            let supi = phone.supi;
            self.forget_keys(id);
            if let Some(phone) = self.by_id.get_mut(&id) {
                phone.supi = None;
            }
            if let Some(supi) = supi
                && self.by_supi.get(&supi) == Some(&id)
            {
                self.by_supi.remove(&supi);
            }
        }
    }

    /// Forgets what this phone waits for from another function.
    pub(crate) fn drop_question(&mut self, id: AmfUeNgapId) {
        let phone = self.by_id.get_mut(&id);
        if let Some(question) = phone.and_then(|phone| phone.question.take()) {
            self.by_question.remove(&question.id);
        }
    }

    /// The phones that are connected to a gNB.
    pub(crate) fn at(&self, gnb: NodeId) -> Vec<AmfUeNgapId> {
        let there = self.by_gnb.get(&gnb);
        there.map_or_else(Vec::new, |there| there.values().copied().collect())
    }

    /// The phones at a gNB that have one of these numbers. If the numbers do not belong
    /// together, that can be two.
    pub(crate) fn named(
        &self,
        gnb: NodeId,
        id: Option<AmfUeNgapId>,
        ran_id: Option<RanUeNgapId>,
    ) -> impl Iterator<Item = AmfUeNgapId> + use<> {
        let is_there = |id: &AmfUeNgapId| self.connection(*id).is_some_and(|c| c.gnb == gnb);
        let first = id.filter(is_there);
        let there = self.by_gnb.get(&gnb);
        let second = ran_id.and_then(|ran_id| there?.get(&ran_id).copied());
        first
            .into_iter()
            .chain(second.filter(|id| first != Some(*id)))
    }

    /// Notes how urgent what the phone connected for is.
    pub(crate) fn comes_for(&mut self, id: AmfUeNgapId, urgency: Urgency) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.urgency = urgency;
        }
    }

    pub(crate) fn urgency(&self, id: AmfUeNgapId) -> Urgency {
        self.by_id
            .get(&id)
            .map_or(Urgency::None, |phone| phone.urgency)
    }

    pub(crate) fn has_priority(&self, id: AmfUeNgapId) -> bool {
        self.urgency(id) == Urgency::Priority
    }

    pub(crate) fn connection(&self, id: AmfUeNgapId) -> Option<Connection> {
        self.by_id.get(&id).map(|phone| phone.connection)
    }

    /// Checks that a message of a gNB is about a phone that is connected there.
    ///
    /// # Errors
    ///
    /// If the numbers do not belong together (TS 38.413 §10.6), with the cause to
    /// report.
    pub(crate) fn identify(
        &self,
        gnb: NodeId,
        id: AmfUeNgapId,
        ran_id: RanUeNgapId,
    ) -> Result<(), CauseRadioNetwork> {
        match self.connection(id) {
            Some(connection) if connection.gnb == gnb => {
                if connection.ran_id == ran_id {
                    Ok(())
                } else {
                    Err(CauseRadioNetwork::InconsistentRemoteUeNgapId)
                }
            }
            _ => Err(CauseRadioNetwork::UnknownLocalUeNgapId),
        }
    }

    /// Takes the step out, so that its content can move to the next one. Put that
    /// back with [`Self::set_step`].
    pub(crate) fn take_step(&mut self, id: AmfUeNgapId) -> Option<Step> {
        let phone = self.by_id.get_mut(&id)?;
        Some(core::mem::replace(&mut phone.step, Step::Release))
    }

    /// Like [`Self::take_step`], for a step that does not go on. What a registered phone needs
    /// to come back stays.
    pub(crate) fn end_step(&mut self, id: AmfUeNgapId) -> Option<Step> {
        self.by_id.get_mut(&id)?.remember();
        self.take_step(id)
    }

    /// Keeps what a registered phone needs to come back, although this step does not go on.
    pub(crate) fn remember(&mut self, id: AmfUeNgapId, step: &Step) {
        if let Some(phone) = self.by_id.get_mut(&id)
            && let Some(profile) = Profile::of(step)
        {
            phone.profile = Some(Box::new(profile));
        }
    }

    /// Puts a step in place, unless the phone was let go meanwhile.
    pub(crate) fn set_step(&mut self, id: AmfUeNgapId, step: Step) {
        if let Some(phone) = self.by_id.get_mut(&id)
            && phone.released.is_none()
        {
            phone.step = step;
        }
    }

    /// Marks that the gNB was told to let a phone go. Returns whether that is new.
    pub(crate) fn let_go(&mut self, id: AmfUeNgapId, cause: Cause) -> bool {
        let Some(phone) = self.by_id.get_mut(&id) else {
            return false;
        };
        phone.remember();
        phone.step = Step::Release;
        let is_new = phone.released.is_none();
        phone.released.get_or_insert(cause);
        is_new
    }

    /// What a phone that came back had, if it is still registered.
    pub(crate) fn take_profile(&mut self, id: AmfUeNgapId) -> Option<Profile> {
        let phone = self.by_id.get_mut(&id)?;
        let is_registered = phone.supi.is_some_and(|it| self.registered.contains(&it));
        phone.profile.take().filter(|_| is_registered).map(|it| *it)
    }

    pub(crate) fn is_released(&self, id: AmfUeNgapId) -> bool {
        self.by_id
            .get(&id)
            .is_none_or(|phone| phone.released.is_some())
    }

    /// Why the gNB was told to let a phone go, if it was.
    pub(crate) fn release_cause(&self, id: AmfUeNgapId) -> Option<Cause> {
        self.by_id.get(&id)?.released
    }

    /// Whether the phone went on to another gNB, and this one was not told yet to let it go.
    pub(crate) fn is_left(&self, id: AmfUeNgapId) -> bool {
        let done = Cause::RadioNetwork(CauseRadioNetwork::SuccessfulHandover);
        let phone = self.by_id.get(&id);
        let waiting = phone.filter(|phone| phone.released == Some(done));
        let deadline = waiting.and_then(|phone| phone.deadline.as_ref());
        deadline.is_some_and(|deadline| deadline.expired == 0)
    }

    /// Replaces the timer of the current step. Returns the one before.
    pub(crate) fn set_deadline(
        &mut self,
        id: AmfUeNgapId,
        timer: Option<TimerId>,
    ) -> Option<TimerId> {
        let deadline = timer.map(|timer| Deadline { timer, expired: 0 });
        let phone = self.by_id.get_mut(&id)?;
        let old = core::mem::replace(&mut phone.deadline, deadline);
        old.map(|old| old.timer)
    }

    /// Like [`Self::set_deadline`], for another try in the same step.
    pub(crate) fn extend_deadline(&mut self, id: AmfUeNgapId, timer: TimerId) -> Option<TimerId> {
        let deadline = self.by_id.get_mut(&id)?.deadline.as_mut()?;
        Some(core::mem::replace(&mut deadline.timer, timer))
    }

    /// Counts that the timer of the current step expired. Returns how often it did.
    pub(crate) fn expired(&mut self, id: AmfUeNgapId) -> Option<u8> {
        let deadline = self.by_id.get_mut(&id)?.deadline.as_mut()?;
        deadline.expired += 1;
        Some(deadline.expired)
    }

    /// The keys that protect the messages of a phone, if it uses any.
    pub(crate) fn security(&mut self, id: AmfUeNgapId) -> Option<&mut Security> {
        self.by_id.get_mut(&id)?.security.as_mut()
    }

    /// Protects a connection with these keys from now on.
    pub(crate) fn use_keys(&mut self, id: AmfUeNgapId, security: Security) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.security = Some(security);
        }
        self.no_longer_new(id);
    }

    /// Marks that the gNB gets what it needs to serve a phone. Returns whether that is
    /// new.
    pub(crate) fn set_up_context(&mut self, id: AmfUeNgapId) -> bool {
        let phone = self.by_id.get_mut(&id);
        phone.is_some_and(|phone| !core::mem::replace(&mut phone.has_context, true))
    }

    /// The first number for a question to another function.
    pub(crate) const fn count_questions_from(&mut self, first: u64) {
        self.next_question = first;
    }

    /// A number for a question to another function, which nothing else has.
    pub(crate) const fn new_question(&mut self) -> RequestId {
        let question = RequestId(self.next_question);
        self.next_question += 1;
        question
    }

    /// The sessions of a phone at the gNB where it is connected.
    pub(crate) fn radio(&mut self, id: AmfUeNgapId) -> Option<&mut RadioSessions> {
        self.by_id.get_mut(&id).map(|phone| &mut phone.radio)
    }

    /// The user planes that the phone waits for. There is nothing if the phone is unknown.
    pub(crate) fn activation(&mut self, id: AmfUeNgapId) -> Option<&mut Option<Box<Activation>>> {
        self.by_id.get_mut(&id).map(|phone| &mut phone.activation)
    }

    /// The handover of a phone.
    pub(crate) fn handover(&mut self, id: AmfUeNgapId) -> Option<&mut Handover> {
        self.by_id.get_mut(&id)?.handover.as_deref_mut()
    }

    /// The path switch of a phone.
    pub(crate) fn path_switch(&mut self, id: AmfUeNgapId) -> Option<&mut PathSwitch> {
        self.by_id.get_mut(&id)?.path_switch.as_deref_mut()
    }

    pub(crate) fn begin_switch(&mut self, id: AmfUeNgapId, switch: PathSwitch) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.path_switch = Some(Box::new(switch));
        }
    }

    pub(crate) fn end_switch(&mut self, id: AmfUeNgapId) -> Option<PathSwitch> {
        let switch = self.by_id.get_mut(&id)?.path_switch.take();
        switch.map(|switch| *switch)
    }

    /// The other tunnels that the gNB of a phone asked for.
    pub(crate) fn tunnel_move(&mut self, id: AmfUeNgapId) -> Option<&mut TunnelMove> {
        self.by_id.get_mut(&id)?.tunnel_move.as_deref_mut()
    }

    pub(crate) fn begin_tunnel_move(&mut self, id: AmfUeNgapId, change: TunnelMove) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.tunnel_move = Some(Box::new(change));
        }
    }

    pub(crate) fn end_tunnel_move(&mut self, id: AmfUeNgapId) -> Option<TunnelMove> {
        let change = self.by_id.get_mut(&id)?.tunnel_move.take();
        change.map(|change| *change)
    }

    /// Whether a handover or a path switch waits for this answer of an SMF.
    pub(crate) fn is_waiting_to_move(&self, id: AmfUeNgapId, question: RequestId) -> bool {
        self.by_id.get(&id).is_some_and(|phone| {
            let handover = phone.handover.as_ref();
            let switch = phone.path_switch.as_ref();
            handover.is_some_and(|handover| handover.waits_for(question))
                || switch.is_some_and(|switch| switch.waits_for(question))
        })
    }

    /// Whether the AMF serves a phone that is at another gNB already. It can be in the middle of
    /// something with the phone, which repeats what got lost. What the phone asked for since it left
    /// has not reached a gNB, so it does not matter either.
    pub(crate) fn can_switch(&self, id: AmfUeNgapId) -> bool {
        let phone = self.by_id.get(&id);
        phone.is_some_and(|phone| {
            phone.step.registration().is_some()
                && phone.released.is_none()
                && (phone.activation.is_none() || phone.path_switch.is_some())
        })
    }

    /// The phone is at another gNB, which has these sessions. That must not have another phone with
    /// the number in `connection`. Returns the sessions that only the old gNB has.
    pub(crate) fn change_gnb(
        &mut self,
        id: AmfUeNgapId,
        connection: Connection,
        sessions: &[PduSessionId],
        now: Time,
    ) -> Vec<PduSessionId> {
        let Some(phone) = self.by_id.get_mut(&id) else {
            return Vec::new();
        };
        let old = core::mem::replace(&mut phone.connection, connection);
        let rest = phone.move_rest.get_or_insert_default();
        rest.left.retain(|&(.., since)| is_recent(since, now));
        // The new gNB has the phone, so it did not leave that.
        let is_now = |gnb, ran_id| (gnb, ran_id) == (connection.gnb, connection.ran_id);
        rest.left.push((old.gnb, old.ran_id, now));
        rest.left.retain(|&(gnb, ran_id, _)| !is_now(gnb, ran_id));
        if rest.left.len() > MAX_LEFT {
            rest.left.remove(0);
        }
        let mut left = phone.radio.take();
        left.retain(|session| !sessions.contains(session));
        phone.radio = RadioSessions::with(sessions);
        self.leave(old, id);
        let there = self.by_gnb.entry(connection.gnb).or_default();
        there.insert(connection.ran_id, id);
        left
    }

    /// A gNB does not have this phone any more.
    fn leave(&mut self, connection: Connection, id: AmfUeNgapId) {
        let Connection { gnb, ran_id, .. } = connection;
        if let Some(there) = self.by_gnb.get_mut(&gnb)
            && there.get(&ran_id) == Some(&id)
        {
            there.remove(&ran_id);
            if there.is_empty() {
                self.by_gnb.remove(&gnb);
            }
        }
    }

    /// Whether a phone has nothing else to do, so that another gNB can take it over.
    pub(crate) fn can_move(&self, id: AmfUeNgapId) -> bool {
        let phone = self.by_id.get(&id);
        phone.is_some_and(|phone| {
            matches!(phone.step, Step::Registered { .. })
                && phone.released.is_none()
                && phone.handover.is_none()
                && phone.path_switch.is_none()
                && phone.activation.is_none()
        })
    }

    /// The phone gets the number `new_id` at another gNB.
    pub(crate) fn begin_handover(
        &mut self,
        id: AmfUeNgapId,
        new_id: AmfUeNgapId,
        handover: Handover,
    ) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.handover = Some(Box::new(handover));
            self.moving.insert(new_id, id);
        }
    }

    /// Who gets this number after a handover.
    pub(crate) fn moves_to(&self, new_id: AmfUeNgapId) -> Option<AmfUeNgapId> {
        self.moving.get(&new_id).copied()
    }

    /// The phones that are about to move to a gNB, if it did not answer yet.
    pub(crate) fn asked_of(&self, gnb: NodeId) -> Vec<AmfUeNgapId> {
        let is_there = |id: &AmfUeNgapId| {
            let handover = self.by_id.get(id).and_then(|phone| phone.handover.as_ref());
            handover.is_some_and(|handover| handover.waits_for_gnb(gnb))
        };
        self.moving.values().copied().filter(is_there).collect()
    }

    /// The new gNB does not wait for the phone any more.
    pub(crate) fn forget_target(&mut self, new_id: AmfUeNgapId) {
        self.moving.remove(&new_id);
    }

    /// The new gNB waits for a phone. Its gNB must not have another phone with the number in
    /// `connection`.
    pub(crate) fn expect(&mut self, new_id: AmfUeNgapId, connection: Connection) {
        self.add(new_id, connection, Step::Release);
        // The AMF knows who comes.
        if let Some(phone) = self.by_id.get_mut(&new_id) {
            phone.is_new = false;
            phone.is_second = true;
        }
    }

    pub(crate) fn end_handover(&mut self, id: AmfUeNgapId) -> Option<Handover> {
        let handover = self.by_id.get_mut(&id)?.handover.take()?;
        self.moving.remove(&handover.new_id());
        Some(*handover)
    }

    /// The phone is at its new gNB, in this tracking area if the gNB said so, with these
    /// sessions. Returns the sessions that only the old gNB has.
    pub(crate) fn move_connection(
        &mut self,
        id: AmfUeNgapId,
        new_id: AmfUeNgapId,
        area: Option<Tai>,
        sessions: &[PduSessionId],
    ) -> Vec<PduSessionId> {
        let Some(mut old) = self.by_id.remove(&id) else {
            return Vec::new();
        };
        let mut left = Vec::new();
        if let Some(new) = self.by_id.get_mut(&new_id) {
            left = old.radio.take();
            left.retain(|session| !sessions.contains(session));
            new.radio = RadioSessions::with(sessions);
            new.connection.tracking_area = area.unwrap_or(new.connection.tracking_area);
            new.urgency = old.urgency;
            new.step = core::mem::replace(&mut old.step, Step::Release);
            new.supi = old.supi.take();
            new.numbers = core::mem::take(&mut old.numbers);
            new.security = old.security.take();
            new.held = core::mem::take(&mut old.held);
            new.move_rest = old.move_rest.take();
            old.move_rest = Some(Box::new(MoveRest {
                moved_to: Some(new_id),
                ..MoveRest::default()
            }));
            new.activation = old.activation.take();
            new.keys = old.keys.take().map(KeyChain::in_use);
            new.profile = old.profile.take();
            new.entitlement = old.entitlement.take();
            new.slice_change = old.slice_change.take();
            new.has_context = true;
            new.is_second = false;
            old.is_second = true;
            if let Some(supi) = new.supi {
                self.by_supi.insert(supi, new_id);
            }
        }
        self.by_id.insert(id, old);
        left
    }

    /// A gNB got this key for the phone.
    pub(crate) fn use_key(&mut self, id: AmfUeNgapId, key: KGnb) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.keys = Some(KeyChain::Start(key));
        }
    }

    /// The phone has new keys, from which this one is made. Its gNB does not get it.
    pub(crate) fn change_key(&mut self, id: AmfUeNgapId, key: KGnb) {
        let phone = self.by_id.get_mut(&id);
        if let Some(keys) = phone.and_then(|phone| phone.keys.as_mut()) {
            *keys = KeyChain::Changed(key);
        }
    }

    /// What the new gNB of a phone makes its key from (TS 33.501 §6.9.2.3.3), and whether the
    /// phone has to start with a new key of the AMF for that. Otherwise, no two gNBs get the
    /// same, even if one of them does not get the phone.
    pub(crate) fn key_for_next_gnb(
        &mut self,
        id: AmfUeNgapId,
    ) -> Option<(ngap::SecurityContext, bool)> {
        let phone = self.by_id.get_mut(&id)?;
        let k_amf = &phone.security.as_ref()?.k_amf;
        let (count, key) = match phone.keys.as_ref()? {
            // The key with the count 1 is never used (TS 33.501 §6.9.2.1.1,
            // note 3).
            KeyChain::Start(k_gnb) => {
                let first = NextHop::first(k_amf, k_gnb);
                (ChainingCount::default().next(), first.next(k_amf))
            }
            KeyChain::Link(count, next_hop) => (*count, next_hop.next(k_amf)),
            KeyChain::Changed(k_gnb) => {
                let context = ngap::SecurityContext {
                    chaining_count: ChainingCount::default(),
                    next_hop: ngap::KGnb::from_bytes(*k_gnb.as_bytes()),
                };
                return Some((context, true));
            }
        };
        let chaining_count = count.next();
        let next_hop = ngap::KGnb::from_bytes(*key.as_bytes());
        phone.keys = Some(KeyChain::Link(chaining_count, key));
        let context = ngap::SecurityContext {
            chaining_count,
            next_hop,
        };
        Some((context, false))
    }

    /// The gNB of the phone has the last key of [`Self::key_for_next_gnb`] now.
    pub(crate) fn key_is_in_use(&mut self, id: AmfUeNgapId) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.keys = phone.keys.take().map(KeyChain::in_use);
        }
    }

    /// Keeps what decides the slices of a phone.
    pub(crate) fn set_entitlement(&mut self, id: AmfUeNgapId, entitlement: Entitlement) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.entitlement = Some(Box::new(entitlement));
        }
    }

    pub(crate) fn entitlement(&mut self, id: AmfUeNgapId) -> Option<&mut Entitlement> {
        self.by_id.get_mut(&id)?.entitlement.as_deref_mut()
    }

    /// The change of slices that a phone has not confirmed yet, if there is one.
    pub(crate) fn slice_change(
        &mut self,
        id: AmfUeNgapId,
    ) -> Option<&mut Option<Box<SliceChange>>> {
        Some(&mut self.by_id.get_mut(&id)?.slice_change)
    }

    /// What the gNB was told about how much the sessions of a phone may use together, if it was.
    pub(crate) fn told_limit(&mut self, id: AmfUeNgapId) -> Option<&mut ToldLimit> {
        Some(&mut self.by_id.get_mut(&id)?.told_limit)
    }

    /// The connected phones whose slices can change.
    pub(crate) fn with_entitlement(&self) -> Vec<AmfUeNgapId> {
        let phones = self.by_id.iter();
        let entitled = phones.filter(|(_, phone)| phone.entitlement.is_some());
        entitled.map(|(id, _)| *id).collect()
    }

    /// What a registered phone may have.
    pub(crate) fn profile(&self, id: AmfUeNgapId) -> Option<Profile> {
        Profile::of(&self.by_id.get(&id)?.step)
    }

    /// The connection of a phone.
    pub(crate) fn id_of(&self, supi: Supi) -> Option<AmfUeNgapId> {
        self.by_supi.get(&supi).copied()
    }

    /// The phone waits for the answer to this question, and no longer for that to the last one.
    pub(crate) fn ask(&mut self, id: AmfUeNgapId, question: Question) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            self.by_question.insert(question.id, id);
            if let Some(old) = phone.question.replace(Box::new(question)) {
                self.by_question.remove(&old.id);
            }
        }
    }

    /// The question whose answer this phone waits for.
    pub(crate) fn question(&self, id: AmfUeNgapId) -> Option<&Question> {
        self.by_id.get(&id)?.question.as_deref()
    }

    /// The phone that waits for this answer. Each question has one answer.
    pub(crate) fn answered(&mut self, question: RequestId) -> Option<AmfUeNgapId> {
        let id = self.by_question.remove(&question)?;
        self.by_id.get_mut(&id)?.question = None;
        Some(id)
    }

    /// The keys of the phone that has this temporary number, if they are the ones that it
    /// names. Keys from another system are never known here. The phone may still have an older
    /// connection.
    pub(crate) fn security_of(
        &mut self,
        tmsi: Option<Tmsi>,
        key_set: Option<KeySet>,
    ) -> Option<&mut Security> {
        let key_set = key_set.filter(|key_set| !key_set.is_mapped())?.id();
        let supi = self.by_tmsi.get(&tmsi?)?;
        let security = if let Some(absent) = self.absent.get_mut(supi) {
            &mut absent.security
        } else {
            let phone = self.by_id.get_mut(self.by_supi.get(supi)?)?;
            phone.security.as_mut()?
        };
        (security.key_set == key_set).then_some(security)
    }

    /// Whether the phone with this connection sent this message before, under its keys.
    pub(crate) fn has_accepted(&self, id: AmfUeNgapId, octets: &[u8]) -> bool {
        let security = self.by_id.get(&id).and_then(|it| it.security.as_ref());
        security.is_some_and(|it| it.context.has_accepted(octets))
    }

    /// The connection of the phone that uses this temporary number.
    pub(crate) fn connected_with(&self, tmsi: Tmsi) -> Option<AmfUeNgapId> {
        let supi = self.by_tmsi.get(&tmsi)?;
        self.by_supi.get(supi).copied()
    }

    /// Gives a new connection to the phone that uses this temporary number, with its
    /// keys.
    pub(crate) fn resume(&mut self, id: AmfUeNgapId, tmsi: Tmsi) {
        let Some(&supi) = self.by_tmsi.get(&tmsi) else {
            return;
        };
        let (security, numbers, profile, entitlement);
        if let Some(absent) = self.absent.remove(&supi) {
            (security, numbers) = (Some(absent.security), absent.numbers);
            (profile, entitlement) = (absent.profile, absent.entitlement);
        } else {
            let old = self.by_supi.get(&supi);
            let Some(phone) = old.and_then(|old| self.by_id.get_mut(old)) else {
                return;
            };
            phone.remember();
            (security, numbers) = (phone.security.take(), core::mem::take(&mut phone.numbers));
            (profile, entitlement) = (phone.profile.take(), phone.entitlement.take());
        }
        // Now it is clear which number the phone has.
        self.free(numbers);
        self.by_tmsi.insert(tmsi, supi);
        self.by_supi.insert(supi, id);
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.supi = Some(supi);
            phone.numbers.confirmed = Some(tmsi);
            phone.security = security;
            phone.profile = profile;
            phone.entitlement = entitlement;
        }
        self.no_longer_new(id);
    }

    /// Records who a phone is. Returns the connection that the same phone had before.
    ///
    /// Keys that it had elsewhere are of no use any more. Its temporary numbers stay
    /// until it confirms a new one. Its slices stay too, because it does not ask for those that
    /// it was refused.
    pub(crate) fn authenticated(&mut self, id: AmfUeNgapId, supi: Supi) -> Option<AmfUeNgapId> {
        if self.by_id.get(&id)?.supi == Some(supi) {
            return None;
        }
        let old = self.by_supi.insert(supi, id);
        let mut numbers = Numbers::default();
        let (mut profile, mut entitlement) = (None, None);
        if let Some(absent) = self.absent.remove(&supi) {
            numbers = absent.numbers;
            (profile, entitlement) = (absent.profile, absent.entitlement);
        }
        if let Some(phone) = old.and_then(|old| self.by_id.get_mut(&old)) {
            phone.remember();
            numbers = core::mem::take(&mut phone.numbers);
            phone.security = None;
            (profile, entitlement) = (phone.profile.take(), phone.entitlement.take());
            if let (Some(entitlement), Some(_)) = (&mut entitlement, &phone.slice_change) {
                entitlement.is_in_doubt = true;
            }
        }
        let phone = self.by_id.get_mut(&id)?;
        phone.supi = Some(supi);
        phone.numbers = numbers;
        // Without an NSSF, nobody would take the old slices out again when the phone is accepted.
        phone.profile = profile.filter(|_| entitlement.is_some());
        phone.entitlement = entitlement;
        old
    }

    pub(crate) fn supi(&self, id: AmfUeNgapId) -> Option<Supi> {
        self.by_id.get(&id)?.supi
    }

    /// Gives a phone a temporary number that no other phone has, out of `numbers`.
    /// Returns `None` if the phone is not connected or not authenticated.
    pub(crate) fn assign_tmsi(
        &mut self,
        id: AmfUeNgapId,
        mut numbers: impl FnMut() -> u32,
    ) -> Option<Tmsi> {
        let phone = self.by_id.get_mut(&id)?;
        let supi = phone.supi?;
        let tmsi = loop {
            let tmsi = Tmsi(numbers());
            if let Entry::Vacant(free) = self.by_tmsi.entry(tmsi) {
                free.insert(supi);
                break tmsi;
            }
        };
        if let Some(old) = phone.numbers.given.replace(tmsi) {
            self.by_tmsi.remove(&old);
        }
        Some(tmsi)
    }

    /// The phone has the number that it was given last, so an older one is free.
    pub(crate) fn confirm_tmsi(&mut self, id: AmfUeNgapId) {
        if let Some(phone) = self.by_id.get_mut(&id)
            && let Some(given) = phone.numbers.given.take()
            && let Some(old) = phone.numbers.confirmed.replace(given)
        {
            self.by_tmsi.remove(&old);
        }
    }

    /// Whether the phone of this subscriber can get a message.
    pub(crate) fn reach(&self, supi: Supi) -> Reach {
        let idle_if = |is_known| {
            if is_known && self.registered.contains(&supi) {
                Reach::Idle
            } else {
                Reach::Unknown
            }
        };
        if self.absent.contains_key(&supi) {
            return idle_if(true);
        }
        let id = self.by_supi.get(&supi);
        let Some((id, phone)) = id.and_then(|id| Some((*id, self.by_id.get(id)?))) else {
            return Reach::Unknown;
        };
        if phone.released.is_some() {
            // The same condition decides in `disconnect` whether the phone stays known.
            let stays_known = phone.security.is_some() && phone.numbers.all().next().is_some();
            return idle_if(stays_known);
        }
        match phone.step {
            Step::Removal(_) => Reach::Unknown,
            Step::Accepted { .. } => Reach::Accepted(id),
            _ if phone.step.registration().is_none() => Reach::Registering(id),
            Step::SecurityMode { .. } => Reach::ChangingKeys(id),
            _ if phone.handover.is_some() || phone.path_switch.is_some() => Reach::HandingOver(id),
            _ => Reach::Registered(id),
        }
    }

    /// Whether the NSACF is asked about a phone that registers or updates its registration.
    pub(crate) fn is_being_admitted(&self, id: AmfUeNgapId) -> bool {
        let phone = self.by_id.get(&id);
        phone.is_some_and(|phone| matches!(phone.step, Step::Admission { .. }))
    }

    /// How to call a phone without a connection: the temporary numbers that it may have, and the
    /// tracking area where it was last. That is its whole registration area, because the AMF
    /// gives a phone no other areas.
    pub(crate) fn to_page(&self, supi: Supi) -> Option<(impl Iterator<Item = Tmsi> + use<>, Tai)> {
        let (numbers, area) = if let Some(absent) = self.absent.get(&supi) {
            (absent.numbers, absent.tracking_area)
        } else {
            let phone = self.by_id.get(self.by_supi.get(&supi)?)?;
            (phone.numbers, phone.connection.tracking_area)
        };
        Some((numbers.all(), area))
    }

    /// Whether what is left of the counts of a phone's keys is for the messages that give it
    /// new ones (TS 24.501 §4.4.3.5).
    pub(crate) fn saves_counts(&self, id: AmfUeNgapId) -> bool {
        let security = self
            .by_id
            .get(&id)
            .and_then(|phone| phone.security.as_ref());
        security.is_some_and(|security| security.context.sends_left() <= RESERVE)
    }

    /// Keeps something for a phone until [`Self::take_held`]. Gives it back if too much
    /// waits already.
    pub(crate) fn hold(&mut self, id: AmfUeNgapId, held: Delivery) -> Option<Delivery> {
        match self.by_id.get_mut(&id) {
            Some(phone) if phone.held.len() < MAX_HELD => {
                phone.held.push(held);
                None
            }
            _ => Some(held),
        }
    }

    /// Whether a phone just left this gNB, where it had this number, and kept the number of the AMF.
    pub(crate) fn has_left(
        &self,
        id: AmfUeNgapId,
        (gnb, ran_id): (NodeId, RanUeNgapId),
        now: Time,
    ) -> bool {
        let phone = self.by_id.get(&id);
        let rest = phone.and_then(|phone| phone.move_rest.as_ref());
        rest.is_some_and(|rest| {
            let mut left = rest.left.iter();
            left.any(|&(other, number, since)| {
                (other, number) == (gnb, ran_id) && is_recent(since, now)
            })
        })
    }

    /// The number that a phone has now, if this is an old one that is not released yet.
    pub(crate) fn moved_to(&self, mut id: AmfUeNgapId) -> Option<AmfUeNgapId> {
        let next = |id| self.by_id.get(&id)?.move_rest.as_ref()?.moved_to;
        let mut newest = None;
        while let Some(new) = next(id) {
            id = new;
            newest = Some(new);
        }
        newest
    }

    /// Keeps a message that did not reach the phone, until it is at its new gNB. Returns whether it does: it has
    /// to be one that the AMF sent for the first time and that is not reported yet, and there must be room for it.
    pub(crate) fn hold_not_delivered(&mut self, id: AmfUeNgapId, nas: NasPdu, now: Time) -> bool {
        let phone = self.by_id.get_mut(&id);
        let Some(phone) = phone.filter(|phone| phone.released.is_none()) else {
            return false;
        };
        let Some(security) = &mut phone.security else {
            return false;
        };
        let Ok((count, _)) = security.context.open_own(&nas.0) else {
            return false;
        };
        let rest = phone.move_rest.get_or_insert_default();
        let count = count.into();
        if security.not_again.contains(&count) || rest.not_delivered.len() >= MAX_HELD {
            return false;
        }
        security.only_once(count);
        let is_moving = phone.handover.is_some() || phone.path_switch.is_some();
        let waits = &mut rest.not_delivered;
        let place = waits.partition_point(|it| it.count < count);
        let since = (!is_moving).then_some(now);
        waits.insert(place, NotDelivered { count, nas, since });
        true
    }

    /// Forgets the messages that wait for a phone to move, and that has not begun in time. By then, the AMF has sent
    /// again whatever needs an answer. Returns how many there were.
    pub(crate) fn drop_not_delivered(&mut self, id: AmfUeNgapId, now: Time) -> usize {
        let phone = self.by_id.get_mut(&id);
        let Some(rest) = phone.and_then(|phone| phone.move_rest.as_mut()) else {
            return 0;
        };
        let before = rest.not_delivered.len();
        rest.not_delivered
            .retain(|it| it.since.is_none_or(|since| is_recent(since, now)));
        before - rest.not_delivered.len()
    }

    /// A phone begins to move, so what waits for that does so until its end.
    pub(crate) fn keep_not_delivered(&mut self, id: AmfUeNgapId) {
        let phone = self.by_id.get_mut(&id);
        if let Some(rest) = phone.and_then(|phone| phone.move_rest.as_mut()) {
            for it in &mut rest.not_delivered {
                it.since = None;
            }
        }
    }

    /// Whether the phone was told to leave and has not answered yet.
    pub(crate) fn is_being_removed(&self, id: AmfUeNgapId) -> bool {
        let phone = self.by_id.get(&id);
        phone
            .is_some_and(|phone| matches!(phone.step, Step::Removal(_)) && phone.released.is_none())
    }

    /// Whether the phone was told to use new keys and has not confirmed them yet.
    pub(crate) fn is_changing_keys(&self, id: AmfUeNgapId) -> bool {
        let phone = self.by_id.get(&id);
        phone.is_some_and(|phone| matches!(phone.step, Step::SecurityMode { .. }))
    }

    /// Takes the messages that did not reach the phone, in the order in which they were sent. There is `None` for
    /// each that the phone can't get any more, because it has other keys or got many others since.
    pub(crate) fn take_not_delivered(&mut self, id: AmfUeNgapId) -> Vec<Option<nas::Message>> {
        let Some(phone) = self.by_id.get_mut(&id) else {
            return Vec::new();
        };
        let Some(rest) = &mut phone.move_rest else {
            return Vec::new();
        };
        let waited = core::mem::take(&mut rest.not_delivered);
        let security = phone.security.as_ref();
        let messages = waited.into_iter().map(|it| {
            let (_, message) = security?.context.open_own(&it.nas.0).ok()?;
            Some(message)
        });
        messages.collect()
    }

    /// The last message to a phone was a copy of one that did not reach it. That is not sent again if it does not
    /// reach the phone either.
    pub(crate) fn sent_a_copy(&mut self, id: AmfUeNgapId) {
        let phone = self.by_id.get_mut(&id);
        if let Some(security) = phone.and_then(|phone| phone.security.as_mut())
            && let Some(count) = security.context.last_sent()
        {
            security.only_once(count.into());
        }
    }

    /// Whether a registered phone has not confirmed an update of its registration yet.
    pub(crate) fn is_updating(&self, id: AmfUeNgapId) -> bool {
        let phone = self.by_id.get(&id);
        phone.is_some_and(|phone| {
            matches!(phone.step, Step::Accepted { .. }) && phone.step.registration().is_some()
        })
    }

    /// Whether something waits for [`Self::take_held`].
    pub(crate) fn holds_something(&self, id: AmfUeNgapId) -> bool {
        let phone = self.by_id.get(&id);
        phone.is_some_and(|phone| !phone.held.is_empty())
    }

    /// Whether an SMF has the gNB release this session, which waits for [`Self::take_held`].
    pub(crate) fn holds_release(&self, id: AmfUeNgapId, session: PduSessionId) -> bool {
        let phone = self.by_id.get(&id);
        phone.is_some_and(|phone| phone.held.iter().any(|held| held.releases(session)))
    }

    pub(crate) fn take_held(&mut self, id: AmfUeNgapId) -> Vec<Delivery> {
        let phone = self.by_id.get_mut(&id);
        phone.map_or_else(Vec::new, |phone| core::mem::take(&mut phone.held))
    }

    /// Whether the phone completed its registration, on this connection or before.
    pub(crate) fn is_served(&self, id: AmfUeNgapId) -> bool {
        let phone = self.by_id.get(&id);
        phone.is_some_and(|phone| phone.step.registration().is_some())
    }

    /// The identity that the phone got last on this connection or before.
    pub(crate) fn guti(&self, id: AmfUeNgapId) -> Option<Guti> {
        let step = &self.by_id.get(&id)?.step;
        let accepted = match step {
            Step::Accepted { registration, .. } => Some(registration),
            other => other.registration(),
        };
        accepted.map(|it| it.guti)
    }

    /// What the phone got, if it completed its registration.
    pub(crate) fn registration_at(&mut self, id: AmfUeNgapId) -> Option<&mut Registration> {
        self.by_id.get_mut(&id)?.step.registration_mut()
    }

    pub(crate) fn registration(&self, supi: Supi) -> Option<&Registration> {
        let id = self.by_supi.get(&supi)?;
        self.by_id.get(id)?.step.registration()
    }
}

#[cfg(test)]
mod tests {
    use std::format;

    use rusty_core_codec::sbi;

    use super::*;

    fn connect(phones: &mut Phones) -> AmfUeNgapId {
        let connection = Connection {
            gnb: NodeId::new(2, 0),
            ran_id: RanUeNgapId(0),
            tracking_area: "999-70-000001".parse().unwrap(),
        };
        phones.connect(connection, Step::Release)
    }

    fn supi(number: u8) -> Supi {
        format!("imsi-99970000000000{number}").parse().unwrap()
    }

    #[test]
    fn numbers_wrap_around_and_skip_those_in_use() {
        let mut phones = Phones::default();
        assert_eq!(connect(&mut phones).get(), 1);
        phones.last_id = (1 << 40) - 2;
        assert_eq!(connect(&mut phones).get(), (1 << 40) - 1);
        assert_eq!(connect(&mut phones).get(), 2);
    }

    #[test]
    fn a_temporary_number_belongs_to_one_phone_until_it_leaves() {
        let mut phones = Phones::default();
        let (first, second) = (connect(&mut phones), connect(&mut phones));
        assert_eq!(
            phones.assign_tmsi(first, || 7),
            None,
            "nobody knows who it is"
        );
        phones.authenticated(first, supi(1));
        phones.authenticated(second, supi(2));
        assert_eq!(phones.assign_tmsi(first, || 7), Some(Tmsi(7)));
        let mut numbers = 7..;
        let next = || numbers.next().unwrap();
        assert_eq!(phones.assign_tmsi(second, next), Some(Tmsi(8)));
        assert!(phones.disconnect(first));
        assert_eq!(phones.assign_tmsi(second, || 7), Some(Tmsi(7)));
        assert_eq!(phones.by_tmsi, BTreeMap::from([(Tmsi(7), supi(2))]));
    }

    #[test]
    fn nothing_is_left_of_a_phone_that_leaves_without_keys() {
        let mut phones = Phones::default();
        let id = connect(&mut phones);
        phones.authenticated(id, supi(1));
        phones.assign_tmsi(id, || 7);
        let question = phones.new_question();
        phones.ask(
            id,
            Question {
                id: question,
                to: NodeId::new(2, 0),
                asked: Asked::Nudm(nudm::Message::GetAccessData(sbi::Request {
                    id: question,
                    operation: nudm::GetAccessData { supi: supi(1) },
                })),
            },
        );

        assert!(phones.disconnect(id));

        assert_eq!(phones.answered(question), None);
        let empty = Phones {
            last_id: phones.last_id,
            next_question: phones.next_question,
            ..Phones::default()
        };
        assert_eq!(phones, empty);
    }
}
