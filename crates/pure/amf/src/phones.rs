//! The phones that are connected, and how far each one got.

use alloc::{
    collections::{BTreeMap, BTreeSet},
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
        #[serde(with = "exposed")]
        k_amf: KAmf,
        security: SecurityContext,
    },
    /// The UDM was told that this AMF serves the phone.
    UdmRegistration { request: Request, keys: Keys },
    /// The UDM was asked what the phone may do.
    AccessData { request: Request, keys: Keys },
    /// The phone was accepted, and has to say that it got its temporary identity.
    Accepted {
        registration: Registration,
        security: SecurityContext,
    },
    /// The phone is registered.
    Registered {
        registration: Registration,
        security: SecurityContext,
    },
    /// The gNB was told to let the phone go.
    Release,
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

/// What protects the connection of a phone that is authenticated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Keys {
    pub security: SecurityContext,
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

/// All phones that are connected. An authenticated phone has one connection at most.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Phones {
    next_id: u64,
    next_question: u64,
    by_id: BTreeMap<AmfUeNgapId, Phone>,
    by_question: BTreeMap<RequestId, AmfUeNgapId>,
    by_supi: BTreeMap<Supi, AmfUeNgapId>,
    tmsis: BTreeSet<Tmsi>,
}

impl Phones {
    pub(crate) fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Adds a phone and gives it a number.
    ///
    /// Numbers count up, so that one is not used again soon after it became free
    /// (TS 38.413 §10.6).
    pub(crate) fn connect(&mut self, connection: Connection, step: Step) -> AmfUeNgapId {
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

    /// Forgets a phone. Returns whether it was known.
    pub(crate) fn remove(&mut self, id: AmfUeNgapId) -> bool {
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
        }
        if let Some(tmsi) = phone.tmsi {
            self.tmsis.remove(&tmsi);
        }
        true
    }

    /// The phones that are connected to a gNB.
    pub(crate) fn at(&self, gnb: NodeId) -> Vec<AmfUeNgapId> {
        let there =
            |(id, phone): (&AmfUeNgapId, &Phone)| (phone.connection.gnb == gnb).then_some(*id);
        self.by_id.iter().filter_map(there).collect()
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

    pub(crate) fn set_step(&mut self, id: AmfUeNgapId, step: Step) {
        if let Some(phone) = self.by_id.get_mut(&id) {
            phone.step = step;
        }
    }

    /// A number for a question to another function about this phone. It replaces the
    /// last one.
    pub(crate) fn ask(&mut self, id: AmfUeNgapId) -> RequestId {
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
    pub(crate) fn answered(&mut self, question: RequestId) -> Option<AmfUeNgapId> {
        let id = self.by_question.remove(&question)?;
        self.by_id.get_mut(&id)?.question = None;
        Some(id)
    }

    /// Records who a phone is. Returns the connection that the same phone had before.
    pub(crate) fn authenticated(&mut self, id: AmfUeNgapId, supi: Supi) -> Option<AmfUeNgapId> {
        self.by_id.get_mut(&id)?.supi = Some(supi);
        self.by_supi.insert(supi, id)
    }

    pub(crate) fn supi(&self, id: AmfUeNgapId) -> Option<Supi> {
        self.by_id.get(&id)?.supi
    }

    /// Gives a phone a temporary number that no other phone has, out of `numbers`.
    /// Returns `None` if the phone is not connected.
    pub(crate) fn assign_tmsi(
        &mut self,
        id: AmfUeNgapId,
        mut numbers: impl FnMut() -> u32,
    ) -> Option<Tmsi> {
        let phone = self.by_id.get_mut(&id)?;
        let tmsi = loop {
            let tmsi = Tmsi(numbers());
            if self.tmsis.insert(tmsi) {
                break tmsi;
            }
        };
        if let Some(old) = phone.tmsi.replace(tmsi) {
            self.tmsis.remove(&old);
        }
        Some(tmsi)
    }

    pub(crate) fn registration(&self, supi: Supi) -> Option<&Registration> {
        let id = self.by_supi.get(&supi)?;
        match &self.by_id.get(id)?.step {
            Step::Registered { registration, .. } => Some(registration),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connect(phones: &mut Phones) -> AmfUeNgapId {
        let connection = Connection {
            gnb: NodeId::new(2, 0),
            ran_id: RanUeNgapId(0),
            tracking_area: "999-70-000001".parse().unwrap(),
        };
        phones.connect(connection, Step::Release)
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
        assert_eq!(phones.assign_tmsi(first, || 7), Some(Tmsi(7)));
        let mut numbers = 7..;
        let next = || numbers.next().unwrap();
        assert_eq!(phones.assign_tmsi(second, next), Some(Tmsi(8)));
        assert!(phones.remove(first));
        assert_eq!(phones.assign_tmsi(second, || 7), Some(Tmsi(7)));
        assert_eq!(phones.tmsis, BTreeSet::from([Tmsi(7)]));
    }

    #[test]
    fn nothing_is_left_of_a_phone_that_was_removed() {
        let mut phones = Phones::default();
        let id = connect(&mut phones);
        phones.authenticated(id, "imsi-999700000000001".parse().unwrap());
        phones.assign_tmsi(id, || 7);
        let question = phones.ask(id);

        assert!(phones.remove(id));

        assert_eq!(phones.answered(question), None);
        let empty = Phones {
            next_id: phones.next_id,
            next_question: phones.next_question,
            ..Phones::default()
        };
        assert_eq!(phones, empty);
    }
}
