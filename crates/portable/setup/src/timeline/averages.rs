//! Phones and gNBs that come and go by themselves, so that an average number of them is there.

use std::time::Duration;

use rusty_core_node::{EventId, FaultEffect, HideKeys, NodeId, Time};
use rusty_core_scenario::{Average, NamedStep, Part, chance};
use rusty_core_sim::Nodes;
use rusty_core_types::unit;
use rusty_core_ue::Command;
use serde::{Deserialize, Serialize};

use super::{
    Happens, Order, Place, Timeline, Turn,
    course::{Course, share},
    people::Dice,
    steps::{Does, Members},
};
use crate::{AnyNode, Expected};

/// What a step does to keep an average. See [`Average`].
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Keeps {
    from: Part,
    to: Part,
    stay: Duration,
    abrupt: u8,
    pub(super) ramp: Duration,
}

impl From<&Average> for Keeps {
    fn from(average: &Average) -> Self {
        Self {
            from: average.from,
            to: average.to,
            stay: average.stay,
            abrupt: average.abrupt,
            ramp: average.ramp,
        }
    }
}

/// The newest round of a step that keeps an average.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Kept {
    course: Course,
    round: u32,
    abrupt: u8,
    /// The event that says that it begins, once it has a number.
    cause: Option<EventId>,
}

/// A phone or gNB with an average.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Member {
    /// The step whose average counts for it.
    step: u32,
    /// Whether it is there, or would be if nothing else held it back.
    is_there: bool,
    /// How many times it has changed sides or been asked to since the round began.
    changes: u32,
    /// Its next change, as the place of that in the queue.
    next: Option<Place>,
    /// Whether another step says for now whether it is there.
    is_held: bool,
    /// The event in which it failed last, if it has not started since.
    failed: Option<EventId>,
}

impl Timeline {
    /// A round of the step begins with these. Returns the average that they keep from now on, if it is
    /// such a step.
    pub(super) fn keep(
        &mut self,
        number: u32,
        round: u32,
        members: &Members,
        nodes: &dyn Nodes<AnyNode>,
    ) -> Option<Part> {
        let step = self.step(number)?;
        let Does::KeepOnline(keeps) = step.does else {
            return None;
        };
        let members = members.nodes();
        let average = (keeps.from).draw(keeps.to, self.seed, &step.name.step, round);
        // All of them had the same average before, if they had any.
        let known = members.first().and_then(|first| self.members.get(first));
        let before = known.and_then(|member| self.kept.get(&member.step));
        let before = if let Some(before) = before {
            before.course.share(self.now)
        } else {
            let mut there = 0_u32;
            for &node in &members {
                let is_there = self.is_on(node, nodes);
                there += u32::from(is_there);
                let member = Member {
                    step: number,
                    is_there,
                    changes: 0,
                    next: None,
                    is_held: false,
                    failed: None,
                };
                self.members.insert(node, member);
            }
            share(Part::Count(there), members.len())
        };
        let after = share(average, members.len());
        let course = Course::new(self.now, [before, after], keeps.ramp, keeps.stay);
        let kept = Kept {
            course,
            round,
            abrupt: keeps.abrupt,
            cause: None,
        };
        self.kept.insert(number, kept);
        Some(average)
    }

    /// Whether this gNB is on. Phones are away before their first average.
    fn is_on(&self, node: NodeId, nodes: &dyn Nodes<AnyNode>) -> bool {
        matches!(nodes.node(node), Some(AnyNode::Gnb(_))) && !self.is_going_off(node)
    }

    /// The average of this member is another one from now on. It can change sides at once, and draws
    /// anew when it does so next.
    pub(super) fn follow_average(
        &mut self,
        node: NodeId,
        step: u32,
        cause: Option<EventId>,
        nodes: &dyn Nodes<AnyNode>,
        expected: &mut Expected,
    ) {
        let (Some(member), Some(kept)) = (self.members.get_mut(&node), self.kept.get_mut(&step))
        else {
            return;
        };
        member.step = step;
        member.changes = 0;
        kept.cause = cause;
        let chance = kept.course.chance_at_start(member.is_there);
        if self.draw(node, "now") < chance {
            self.change_sides(node, nodes, expected);
        }
        self.plan(node);
    }

    /// It is time for this member to change sides.
    pub(super) fn turn(
        &mut self,
        node: NodeId,
        nodes: &dyn Nodes<AnyNode>,
        expected: &mut Expected,
    ) {
        self.change_sides(node, nodes, expected);
        self.plan(node);
    }

    /// A random number between 0 and 1 for the member. Each one is for one thing.
    fn draw(&self, node: NodeId, what: &str) -> f64 {
        unit(self.bits(node, what))
    }

    fn bits(&self, node: NodeId, what: &str) -> u64 {
        let member = self.members.get(&node);
        let found = member.and_then(|member| {
            let step = self.step(member.step)?;
            Some((step, self.kept.get(&member.step)?.round, member.changes))
        });
        found.map_or_default(|(step, round, changes)| {
            let dice: Dice<'_> = step.dice(self.seed);
            dice.bits(format_args!("{what}/{round}/{changes}"), node)
        })
    }

    /// Works out when the member changes sides next, instead of what was planned before.
    fn plan(&mut self, node: NodeId) {
        let drawn = self.draw(node, "next");
        let Some(member) = self.members.get(&node) else {
            return;
        };
        let kept = self.kept.get(&member.step);
        let next = kept.and_then(|kept| kept.course.next(self.now, member.is_there, drawn));
        if let Some(old) = member.next {
            self.queue.remove(&old);
        }
        // What comes after the end of the run needs no memory.
        let next = next.filter(|next| *next < self.stop).map(|at| Place {
            at,
            turn: Turn::Habits,
            rank: 0,
            number: self.enqueue(at, Turn::Habits, 0, Happens::ChangesSides(node)),
        });
        if let Some(member) = self.members.get_mut(&node) {
            member.next = next;
            member.changes = member.changes.wrapping_add(1);
        }
    }

    fn change_sides(&mut self, node: NodeId, nodes: &dyn Nodes<AnyNode>, expected: &mut Expected) {
        let bits = self.bits(node, "abrupt");
        let Some(member) = self.members.get_mut(&node) else {
            return;
        };
        member.is_there = !member.is_there;
        if !member.is_held {
            let kept = self.kept.get(&member.step);
            // Nothing breaks before the run has started.
            let is_abrupt = self.now > Time::ZERO
                && kept.is_some_and(|kept| chance::is_in_share(kept.abrupt, bits));
            let cause = kept.and_then(|kept| kept.cause);
            self.go_where_it_belongs(node, cause, is_abrupt, nodes, expected);
        }
    }

    /// Lets the member come or go, as its average wants it.
    fn go_where_it_belongs(
        &mut self,
        node: NodeId,
        cause: Option<EventId>,
        is_abrupt: bool,
        nodes: &dyn Nodes<AnyNode>,
        expected: &mut Expected,
    ) {
        let Some(member) = self.members.get_mut(&node) else {
            return;
        };
        let (step, is_there) = (member.step, member.is_there);
        let failed = member.failed.take().filter(|_| is_there);
        let is_gnb = matches!(nodes.node(node), Some(AnyNode::Gnb(_)));
        match (is_gnb, is_there) {
            (true, true) => _ = self.start_gnb(node, step, failed.or(cause)),
            (true, false) if is_abrupt => _ = self.fail(node, step, cause),
            (true, false) => self.say_goodbye(node, step, cause),
            (false, _) => {
                let command = if is_there {
                    Command::Register
                } else if is_abrupt {
                    Command::Vanish { keeps_keys: false }
                } else {
                    Command::Deregister
                };
                self.tell(node, &Order::Phone(command), cause, (nodes, expected));
            }
        }
    }

    /// Another step does something to this node. If that decides whether a member is there for some
    /// time, the average waits, and the answer is how long. That can be until the end of the run.
    pub(super) fn hold(
        &mut self,
        node: NodeId,
        step: u32,
        lasts: Option<Duration>,
    ) -> Option<Duration> {
        if !self.members.contains_key(&node) {
            return lasts;
        }
        let until = match &self.step(step)?.does {
            Does::Tell(Order::Misbehave { times, every, .. }) => {
                times.map_or(Duration::MAX, |times| every.saturating_mul(times))
            }
            Does::Disconnect => return lasts,
            _ => lasts?,
        };
        if let Some(member) = self.members.get_mut(&node) {
            member.is_held = true;
        }
        // The newest step says when that is over.
        self.returning.remove(&node);
        Some(until)
    }

    /// What another step did to this member is over now. Returns whether the member has to come or go
    /// then. A phone that vanished is away.
    pub(super) fn release(&mut self, node: NodeId, step: u32) -> Option<bool> {
        if matches!(self.step(step)?.does, Does::Disconnect) {
            return None;
        }
        let is_on = !self.is_going_off(node);
        let is_gnb = self.gnbs.contains(&node);
        let member = self.members.get_mut(&node)?;
        member.is_held = false;
        Some(member.is_there != (is_gnb && is_on))
    }

    /// Something that held the member back is over. `cause` says so, or the average is the cause.
    pub(super) fn take_back(
        &mut self,
        node: NodeId,
        cause: Option<EventId>,
        nodes: &dyn Nodes<AnyNode>,
        expected: &mut Expected,
    ) {
        let member = self.members.get(&node);
        let kept = member.and_then(|member| self.kept.get(&member.step));
        let cause = cause.or_else(|| kept.and_then(|kept| kept.cause));
        self.go_where_it_belongs(node, cause, false, nodes, expected);
    }

    pub(crate) fn has_average(&self, node: NodeId) -> bool {
        self.members.contains_key(&node)
    }

    /// Whether this step can be for somebody who comes and goes by an average, so that only chance
    /// decides whether it finds them.
    pub(crate) fn is_left_to_chance(&self, step: u32) -> bool {
        let mut members = self.members.keys();
        let step = self.step(step);
        step.is_some_and(|step| members.any(|node| step.who.can_have(*node)))
    }

    /// A gNB failed because of this step, in this event.
    pub(super) fn remember_failure(&mut self, gnb: NodeId, step: u32, event: EventId) {
        if let Some(member) = self.members.get_mut(&gnb)
            && member.step == step
        {
            member.failed = Some(event);
        }
    }
}

/// Whether what a step did to a node is a fault. A gNB that fails while it comes and goes by an average is
/// one each time, although the step is none.
#[must_use]
pub fn is_fault<M: HideKeys>(step: Option<&NamedStep>, effect: &FaultEffect<'_, M>) -> bool {
    step.is_none_or(|step| {
        step.fault || step.keeps_average && matches!(effect, FaultEffect::Failed)
    })
}
