//! The phones that are connected, how far each one got, and the keys of those that
//! left.

use alloc::{
    collections::{BTreeMap, btree_map::Entry},
    vec::Vec,
};

use rusty_core_codec::{
    nas::{SecurityContext, UeSecurityCapability},
    ngap::{AmfUeNgapId, CauseRadioNetwork, RanUeNgapId},
    sbi::{RequestId, nausf::Authentication},
};
use rusty_core_crypto::key::{KAmf, KGnb, exposed};
use rusty_core_node::NodeId;
use rusty_core_types::{Guti, Snssai, Supi, Tai, Tmsi};
use serde::{Deserialize, Serialize};

/// Where a phone is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Connection {
    pub gnb: NodeId,
    /// The number that the gNB gave the phone.
    pub ran_id: RanUeNgapId,
    pub tracking_area: Tai,
}

/// A phone that is connected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Phone {
    connection: Connection,
    step: Step,
    /// The question to another function that this phone waits for.
    question: Option<RequestId>,
    /// Who it is, once it proved that.
    supi: Option<Supi>,
    /// The temporary number that it got.
    tmsi: Option<Tmsi>,
}

/// How far a phone got with its registration (TS 23.502 §4.2.2.2.2), and what is
/// needed to go on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Step {
    /// The phone was asked for its SUCI.
    Identity(Request),
    /// The AUSF was asked for a challenge.
    Challenge(Request),
    /// The phone was given the challenge.
    Answer {
        request: Request,
        authentication: Authentication,
    },
    /// The AUSF was asked whether the answer is right.
    Confirmation(Request),
    /// The phone was told to protect its messages.
    SecurityMode {
        request: Request,
        security: Security,
    },
    /// The UDM was told that this AMF serves the phone.
    UdmRegistration { request: Request, keys: Keys },
    /// The UDM was asked what the phone may do.
    AccessData { request: Request, keys: Keys },
    /// The phone was accepted, and has to say that it got its temporary identity.
    Accepted {
        registration: Registration,
        security: Security,
    },
    /// The phone is registered.
    Registered {
        registration: Registration,
        security: Security,
    },
    /// The gNB was told to let the phone go.
    Release,
}

impl Step {
    /// The keys that the phone and the AMF share, once the phone uses them.
    const fn security(&mut self) -> Option<&mut Security> {
        match self {
            Self::UdmRegistration { keys, .. } | Self::AccessData { keys, .. } => {
                Some(&mut keys.security)
            }
            Self::Accepted { security, .. } | Self::Registered { security, .. } => Some(security),
            Self::Identity(_)
            | Self::Challenge(_)
            | Self::Answer { .. }
            | Self::Confirmation(_)
            | Self::SecurityMode { .. }
            | Self::Release => None,
        }
    }

    fn into_security(self) -> Option<Security> {
        match self {
            Self::UdmRegistration { keys, .. } | Self::AccessData { keys, .. } => {
                Some(keys.security)
            }
            Self::Accepted { security, .. } | Self::Registered { security, .. } => Some(security),
            _ => None,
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
    /// Whether it has to send the request again, because this one was protected with
    /// keys that the AMF does not have.
    pub resend: bool,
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
}

impl Security {
    /// The key for the gNB. Derive it right after the message that completed the
    /// security mode control or, without one, started the connection
    /// (TS 33.501 §6.8.1.2.2).
    pub fn k_gnb(&self) -> KGnb {
        let count = self.context.last_received().map_or(0, u32::from);
        KGnb::derive(&self.k_amf, count)
    }
}

/// What protects the connection of a phone that is authenticated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Keys {
    pub security: Security,
    /// For the gNB.
    #[serde(with = "exposed")]
    pub k_gnb: KGnb,
}

/// What a phone got when it was registered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    /// Its temporary identity.
    pub guti: Guti,
    /// The slices that it may use, 1 to 8.
    pub allowed_slices: Vec<Snssai>,
}

/// A phone that left, and can come back with its temporary identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Absent {
    tmsi: Tmsi,
    security: Security,
}

/// All phones that the AMF knows. An authenticated phone has one connection at most.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Phones {
    next_id: u64,
    next_question: u64,
    by_id: BTreeMap<AmfUeNgapId, Phone>,
    by_question: BTreeMap<RequestId, AmfUeNgapId>,
    by_supi: BTreeMap<Supi, AmfUeNgapId>,
    /// Who has each temporary number, connected or not.
    by_tmsi: BTreeMap<Tmsi, Supi>,
    /// Those without a connection. There is one entry at most for each subscriber.
    absent: BTreeMap<Supi, Absent>,
}

impl Phones {
    /// How many are connected.
    pub fn connected(&self) -> usize {
        self.by_id.len()
    }

    /// Adds a phone and gives it a number.
    ///
    /// Numbers count up, so that one is not used again soon after it became free
    /// (TS 38.413 §10.6).
    pub fn connect(&mut self, connection: Connection, step: Step) -> AmfUeNgapId {
        let id = loop {
            let Ok(id) = AmfUeNgapId::try_from(self.next_id) else {
                self.next_id = 0;
                continue;
            };
            self.next_id += 1;
            if !self.by_id.contains_key(&id) {
                break id;
            }
        };
        let phone = Phone {
            connection,
            step,
            question: None,
            supi: None,
            tmsi: None,
        };
        self.by_id.insert(id, phone);
        id
    }

    /// Forgets a connection. Returns whether it was known.
    ///
    /// If the phone has a temporary identity and keys, those are kept.
    pub fn disconnect(&mut self, id: AmfUeNgapId) -> bool {
        let Some(phone) = self.by_id.remove(&id) else {
            return false;
        };
        if let Some(question) = phone.question {
            self.by_question.remove(&question);
        }
        if let Some(supi) = phone.supi
            && self.by_supi.get(&supi) == Some(&id)
        {
            self.by_supi.remove(&supi);
            if let (Some(tmsi), Some(security)) = (phone.tmsi, phone.step.into_security()) {
                self.absent.insert(supi, Absent { tmsi, security });
                return true;
            }
        }
        if let Some(tmsi) = phone.tmsi {
            self.by_tmsi.remove(&tmsi);
        }
        true
    }

    /// The phones that are connected to a gNB.
    pub fn at(&self, gnb: NodeId) -> Vec<AmfUeNgapId> {
        let there =
            |(id, phone): (&AmfUeNgapId, &Phone)| (phone.connection.gnb == gnb).then_some(*id);
        self.by_id.iter().filter_map(there).collect()
    }

    pub fn connection(&self, id: AmfUeNgapId) -> Option<Connection> {
        self.by_id.get(&id).map(|phone| phone.connection)
    }

    /// Checks that a message of a gNB is about a phone that is connected there.
    ///
    /// # Errors
    ///
    /// If the numbers do not belong together (TS 38.413 §10.6), with the cause to
    /// report.
    pub fn identify(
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
    pub fn take_step(&mut self, id: AmfUeNgapId) -> Option<Step> {
        let phone = self.by_id.get_mut(&id)?;
        Some(core::mem::replace(&mut phone.step, Step::Release))
    }

    pub fn set_step(&mut self, id: AmfUeNgapId, step: Step) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.step = step;
        }
    }

    /// A number for a question to another function about this phone. It replaces the
    /// last one.
    pub fn ask(&mut self, id: AmfUeNgapId) -> RequestId {
        let question = RequestId(self.next_question);
        self.next_question += 1;
        if let Some(phone) = self.by_id.get_mut(&id) {
            if let Some(old) = phone.question.replace(question) {
                self.by_question.remove(&old);
            }
            self.by_question.insert(question, id);
        }
        question
    }

    /// The phone that waits for this answer. Each question has one answer.
    pub fn answered(&mut self, question: RequestId) -> Option<AmfUeNgapId> {
        let id = self.by_question.remove(&question)?;
        self.by_id.get_mut(&id)?.question = None;
        Some(id)
    }

    /// The keys of the phone that has this temporary number, if they have the number
    /// `key_set`. The phone may still have an older connection.
    pub fn security_of(&mut self, tmsi: Tmsi, key_set: u8) -> Option<&mut Security> {
        let supi = self.by_tmsi.get(&tmsi)?;
        let security = if let Some(absent) = self.absent.get_mut(supi) {
            &mut absent.security
        } else {
            let phone = self.by_id.get_mut(self.by_supi.get(supi)?)?;
            if phone.tmsi != Some(tmsi) {
                return None;
            }
            phone.step.security()?
        };
        (security.key_set == key_set).then_some(security)
    }

    /// Gives a new connection to the phone that has this temporary number, with all that
    /// is known about it. Returns its keys, and the connection that it had before.
    pub fn resume(
        &mut self,
        id: AmfUeNgapId,
        tmsi: Tmsi,
    ) -> Option<(Security, Option<AmfUeNgapId>)> {
        let supi = *self.by_tmsi.get(&tmsi)?;
        let known = if let Some(absent) = self.absent.remove(&supi) {
            (absent.security, None)
        } else {
            let old = *self.by_supi.get(&supi)?;
            let security = self.take_step(old)?.into_security()?;
            // The number moves with the phone.
            self.by_id.get_mut(&old)?.tmsi = None;
            (security, Some(old))
        };
        let phone = self.by_id.get_mut(&id)?;
        phone.supi = Some(supi);
        phone.tmsi = Some(tmsi);
        self.by_supi.insert(supi, id);
        Some(known)
    }

    /// Records who a phone is. Returns the connection that the same phone had before.
    /// Keys from before that are of no use any more.
    pub fn authenticated(&mut self, id: AmfUeNgapId, supi: Supi) -> Option<AmfUeNgapId> {
        self.by_id.get_mut(&id)?.supi = Some(supi);
        if let Some(absent) = self.absent.remove(&supi) {
            self.by_tmsi.remove(&absent.tmsi);
        }
        self.by_supi.insert(supi, id)
    }

    pub fn supi(&self, id: AmfUeNgapId) -> Option<Supi> {
        self.by_id.get(&id)?.supi
    }

    /// Gives a phone a temporary number that no other phone has, out of `numbers`.
    /// Returns `None` if the phone is not connected or not authenticated.
    pub fn assign_tmsi(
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
        if let Some(old) = phone.tmsi.replace(tmsi) {
            self.by_tmsi.remove(&old);
        }
        Some(tmsi)
    }

    pub fn registration(&self, supi: Supi) -> Option<&Registration> {
        let id = self.by_supi.get(&supi)?;
        match &self.by_id.get(id)?.step {
            Step::Registered { registration, .. } => Some(registration),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::format;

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
        assert_eq!(connect(&mut phones).get(), 0);
        phones.next_id = (1 << 40) - 1;
        assert_eq!(connect(&mut phones).get(), (1 << 40) - 1);
        assert_eq!(connect(&mut phones).get(), 1);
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
        let question = phones.ask(id);

        assert!(phones.disconnect(id));

        assert_eq!(phones.answered(question), None);
        let empty = Phones {
            next_id: phones.next_id,
            next_question: phones.next_question,
            ..Phones::default()
        };
        assert_eq!(phones, empty);
    }
}
