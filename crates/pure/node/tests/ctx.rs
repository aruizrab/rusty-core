//! What `Ctx` hands to the runtime.

use std::{convert::Infallible, time::Duration};

use rand_core::TryRng;
use rusty_core_node::{Ctx, Effect, EventId, HideKeys, Input, Node, NodeId, Observed, Time};
use serde::{Deserialize, Serialize};

/// Returns the listed numbers in order.
struct Script<'a>(std::slice::Iter<'a, u64>);

impl TryRng for Script<'_> {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        unreachable!("Ctx does not use this")
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        Ok(*self.0.next().expect("the script has ended"))
    }

    fn try_fill_bytes(&mut self, _: &mut [u8]) -> Result<(), Infallible> {
        unreachable!("no test needs this")
    }
}

/// A message that is a key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Narrow(u8);

/// The same with a wider type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Wide(u32);

impl HideKeys for Narrow {
    fn without_keys(&self) -> Self {
        Self(0)
    }
}

impl HideKeys for Wide {
    fn without_keys(&self) -> Self {
        Self(0)
    }
}

impl From<Narrow> for Wide {
    fn from(message: Narrow) -> Self {
        Self(message.0.into())
    }
}

/// Requests one of everything.
#[derive(Clone, Serialize, Deserialize)]
struct Inner;

impl Node for Inner {
    type Message = Narrow;
    type Timer = u8;
    type Event = u8;

    fn handle(&mut self, _: Input<Narrow, u8>, ctx: &mut Ctx<'_, Self>) {
        ctx.send(NodeId::new(0, 2), Narrow(10));
        let timer = ctx.set_timer(Duration::from_nanos(5), 11);
        ctx.cancel_timer(timer);
        ctx.emit(|| 12);
    }
}

/// Wraps `Inner`, with wider types.
#[derive(Clone, Serialize, Deserialize)]
struct Outer(Inner);

impl Node for Outer {
    type Message = Wide;
    type Timer = u32;
    type Event = u32;

    fn handle(&mut self, _: Input<Wide, u32>, ctx: &mut Ctx<'_, Self>) {
        ctx.send(NodeId::new(0, 3), Wide(20));
        ctx.delegate(|ctx| self.0.handle(Input::Start, ctx));
        ctx.send(NodeId::new(0, 3), Wide(21));
    }
}

fn with_ctx<R>(
    random: &[u64],
    wants_events: bool,
    run: impl FnOnce(&mut Ctx<'_, Outer>) -> R,
) -> (R, Vec<Effect<Wide, u32, u32>>) {
    let mut rng = Script(random.iter());
    let mut next_id = EventId::default();
    let mut effects = Vec::new();
    let now = Time::from_nanos(100);
    let node = NodeId::new(0, 1);
    let mut ctx = Ctx::new(
        now,
        node,
        &mut rng,
        &mut next_id,
        &mut effects,
        wants_events,
    );
    let result = run(&mut ctx);
    (result, effects)
}

#[test]
fn a_delegated_node_builds_no_report_that_nobody_wants() {
    let ((), effects) = with_ctx(&[], false, |ctx| {
        ctx.delegate(|ctx: &mut Ctx<'_, Inner>| ctx.emit(|| panic!("nobody listens")));
    });
    assert_eq!(effects, []);
}

#[test]
fn a_delegated_node_acts_as_its_owner() {
    let ((), effects) = with_ctx(&[], true, |ctx| Outer(Inner).handle(Input::Start, ctx));

    let [
        Effect::Send {
            id: first,
            message: Wide(20),
            ..
        },
        Effect::Send {
            id: second,
            message: Wide(10),
            ..
        },
        Effect::SetTimer {
            id: timer,
            timer: 11,
            is_own: false,
        },
        Effect::CancelTimer {
            id: cancel,
            timer: cancelled,
        },
        Effect::Emit {
            id: report,
            event: 12,
        },
        Effect::Send {
            id: last,
            message: Wide(21),
            ..
        },
    ] = effects[..]
    else {
        panic!("unexpected effects: {effects:?}");
    };
    let ids = [first, second, timer.event(), cancel, report, last].map(EventId::as_u64);
    assert_eq!(ids, [0, 1, 2, 3, 4, 5]);
    assert_eq!(timer.at(), Time::from_nanos(105));
    assert_eq!(cancelled, timer);
}

#[test]
fn an_observed_message_shows_its_keys_only_on_request() {
    let message = Wide(7);
    let observed = Observed::new(&message);
    assert_eq!(format!("{observed:?}"), "Wide(0)");
    assert_eq!(observed.without_keys(), Wide(0));
    assert_eq!(observed.with_keys(), &message);
}

#[test]
fn events_are_not_built_when_nobody_listens() {
    let ((), effects) = with_ctx(&[], false, |ctx| ctx.emit(|| panic!("built an event")));
    assert_eq!(effects, []);
}

#[test]
fn random_below_is_unbiased() {
    // 2^64 is 1 more than a multiple of 3, so exactly one value must be dropped.
    let (value, _) = with_ctx(&[0, 1], true, |ctx| ctx.random_below(3));
    assert_eq!(value, 1);
    let (value, _) = with_ctx(&[u64::MAX], true, |ctx| ctx.random_below(3));
    assert_eq!(value, 0);
    let (value, _) = with_ctx(&[], true, |ctx| ctx.random_below(0));
    assert_eq!(value, 0);
}
