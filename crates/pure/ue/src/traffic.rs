//! The test traffic of a phone: streams of packets that it exchanges with a host, one for each of its
//! apps.
//!
//! A stream runs while the phone has the data session that it uses. When it opens that again, the
//! stream starts over. A change can put other streams in the place of its own for a while.
//!
//! What it does by itself is always the same, or the [turn](crate::habits) that it is in decides.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::net::{Ipv4Addr, SocketAddrV4};
use core::ops::Range;
use core::time::Duration;

use rusty_core_codec::{
    load::{self, Burst, LoadPacket, port_of, stream_of},
    stream::{Key, ORDER_PORT, Order, Place, Schedule},
    traffic::{Amount, IpPacket, Ipv4Header},
    udp::UDP,
};
use rusty_core_node::{Time, TimerId};
use rusty_core_types::{PduSessionId, Qfi, mix};
use serde::{Deserialize, Serialize};

use crate::arrivals::{Arrival, Arrivals};
use crate::habits::{Habits, Turn};
use crate::unsent::{MAX_WAITING, What};
use crate::{App, Ctx, Event, Misbehavior, NewTraffic, Phone, SendFailure, State, Timer, Traffic};

/// How much traffic a phone had since it was created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficCounts {
    /// What it sent.
    pub sent: Amount,
    /// What it asked hosts to send, also what they will send later. Of a long stream that a host begins, it
    /// has at least what came until now.
    pub wanted: Amount,
    /// What came, without copies.
    pub received: Amount,
    /// What came again.
    pub repeated: Amount,
    /// What came so late that it does not know whether it came before.
    pub too_late: Amount,
    /// How many bursts it could not send.
    pub bursts_not_sent: u64,
}

/// The traffic of a phone, and what it did so far.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct OwnTraffic {
    /// What it does by itself, if nothing changes that. With habits, that is what it does in the turn that
    /// showed last.
    own: Layer,
    /// Which turn that is, if it has habits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    doing: Option<Box<Doing>>,
    /// What changes put in place of that, the newest last. Only the last one is sent. The others go on
    /// hidden: each knows where it is, and works out where it would be when it shows again.
    changes: Vec<(u32, Layer)>,
    /// How often another one was shown, so that nothing is sent that an earlier one still wanted to.
    shown: u64,
    /// How many changes there were, so that the same one is not the same again.
    begun: u64,
    /// What arrives at each port, also for streams that ended. The first ones are for its own streams.
    lines: Vec<Line>,
    /// Streams of hosts that ended, as long as they do not begin again.
    ending: Vec<Ending>,
    /// Bursts of streams that a change hid while these waited for a connection.
    left: Vec<Left>,
    /// How many there were so far.
    all_left: u64,
    counts: TrafficCounts,
}

/// The habits of a phone, and where it is in them.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Doing {
    habits: Habits,
    /// The turn whose streams it has. It can be over if it does not show.
    turn: Turn,
    /// The end of the turn. `None` if it does not show, because of a change or without a data session.
    ends: Option<TimerId>,
    /// Its open data sessions, and since when.
    open: Vec<(PduSessionId, Duration)>,
    /// Goes off at once when a session has opened or an attack can begin, so that what the phone does from then on is no
    /// part of a fault that had delayed that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    begins: Option<TimerId>,
    /// Whether it also goes on then with the streams that a change had hidden.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    returns: bool,
    /// Whether it misbehaves in some turns.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    misbehaves: bool,
}

/// Streams of which all or none are sent.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Layer {
    traffic: Traffic,
    /// The behavior that a change chose, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    behavior: Option<Arc<str>>,
    /// Of each stream, in the same order.
    progress: Box<[Progress]>,
}

/// Where a phone is in one of its streams.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Progress {
    key: Key,
    runs: bool,
    /// The next burst of the phone. Of a stream that a host begins, where it was when the phone last
    /// ordered it.
    place: Place,
    /// `None` if the stream does not run or is hidden, or if there are no more bursts. If the host sends by itself,
    /// it is the time to [look](Phone::order_again) whether something came.
    next: Option<TimerId>,
    /// How often it doubled the time to look, because something came late.
    patience: u8,
    /// What had arrived for its line when it was ordered last.
    heard: u64,
    /// Its place in [`OwnTraffic::lines`], as long as it is shown.
    line: u8,
    /// How often it was ordered or ended since it runs.
    revision: u64,
    /// What it still has to count of a stream that it ordered.
    ordered: Option<Box<Ordered>>,
}

/// What arrives for a stream at the port that it has.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Line {
    name: Arc<str>,
    session: PduSessionId,
    host: Ipv4Addr,
    /// The number of the first packet of this stream. Those before it were for another one.
    first: u64,
    /// How many packets it asked for, together with those before the first one. Each line numbers its
    /// own, or those of a stream that a host begins would leave gaps between those of the others.
    wanted: u64,
    /// Packets that a host sent before it knew that the stream had ended, or that it was ordered anew. They were
    /// asked for too, but nobody knows how many these are until they come.
    late: Vec<Range<u64>>,
    arrivals: Arrivals,
    /// When its stream was hidden. It says nothing as long as that is shown.
    hidden_at: Time,
}

/// A stream that a host begins.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Ordered {
    schedule: Schedule,
    /// When it was ordered.
    at: Time,
    /// The part that was counted last begins here, and has so many packets.
    from: Place,
    counted: Amount,
    /// Where the next part begins, and when that is counted. `None` if everything is.
    rest: Option<(Place, TimerId)>,
}

/// A burst that waits, with all that the phone needs to send it. Its stream may be gone.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Left {
    /// No other one has the same.
    number: u64,
    app: App,
    key: Key,
    burst: u64,
    host: Ipv4Addr,
    line: u8,
    /// Of its line, to see whether that belongs to another stream by now.
    first: u64,
}

/// The end of a stream that a host begins, which that has to know. The phone keeps it also when it wants the
/// stream again, because it never knows at once whether a new order arrives.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Ending {
    session: PduSessionId,
    host: Ipv4Addr,
    /// Without anything to send. No order before it is newer.
    schedule: Schedule,
    told: Told,
    /// All lines that the stream had since the phone last knew by which order the host goes, the newest one last,
    /// with the numbers of its packets there. The host can go by an old order if everything after that was lost.
    places: Vec<(u8, Range<u64>)>,
    /// Whether there were more lines than it remembers. A packet that belongs to no stream that is shown can then be
    /// of this one.
    has_more: bool,
}

/// Whether a phone told a host that a stream has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Told {
    /// It need not know, because the phone wants the stream, and has ordered it anew or is about to. If a change
    /// comes, it has to.
    Unneeded,
    /// It does when the data session is open.
    NotYet,
    /// It is about to.
    Due,
    /// It could not. It tries again if the host still sends, but never at once, or it would ask for a
    /// connection again and again while there is none.
    Failed,
    /// It did then. That can get lost, so it says it again if the host still sends much later.
    At(Time),
}

/// How long packets of a stream may still come before a phone tells the host again that it has ended. This is
/// our choice.
const STILL_COMES: Duration = Duration::from_secs(1);

/// How long after the first burst of a stream is due a phone waits for it before it orders the stream anew. If
/// something of an earlier order came meanwhile, the way may only be slow, and it waits twice as long the next time.
/// This is our choice.
const NOTHING_CAME: Duration = Duration::from_secs(10);

/// How many numbers a phone leaves out if it orders a stream anew before it has counted all of the old
/// one, which the host goes on with until it knows. This is our choice, more than can come until then.
const LEFT_OUT: u64 = 1 << 32;

/// How many lines of a stream a phone remembers, and of each line, how many orders that it took back. If there are
/// more while nothing gets through, it leaves out the oldest ones after the first. For lines, it notes that it did.
/// This is our choice.
const MOST_PLACES: usize = 32;

/// How long a phone keeps a port for what still comes after a stream was hidden, if it does not know that all
/// of it came. This is our choice.
const LATEST: Duration = Duration::from_secs(10);

/// A burst of the phone, or an order for a stream that the host begins.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) enum Due {
    /// The burst with this number, or the order.
    Burst { shown: u64, stream: u8, burst: u64 },
    /// A burst of a stream that is hidden, with this number of its own.
    Left(u64),
    /// The end of the stream with this [key](Key::stream).
    End(u64),
}

impl Layer {
    /// `turn` is the first one of its streams.
    fn new(traffic: Traffic, turn: u64) -> Self {
        let progress = (0..).zip(&*traffic.apps).map(|(line, app)| {
            let key = Key::new(traffic.key, app.key);
            Progress {
                key: Key { turn, ..key },
                runs: false,
                place: Place::default(),
                next: None,
                patience: 0,
                heard: 0,
                line,
                revision: 0,
                ordered: None,
            }
        });
        Self {
            progress: progress.collect(),
            traffic,
            behavior: None,
        }
    }

    fn get(&self, stream: u8) -> Option<(&App, &Progress)> {
        let stream = usize::from(stream);
        Some((self.traffic.apps.get(stream)?, self.progress.get(stream)?))
    }

    /// Sets the timer for the next burst of a stream, if there is one before the end.
    fn plan(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let until = self.traffic.until;
        let Some((app, progress)) = self.get(stream) else {
            return;
        };
        let at = progress.next_burst(app);
        let next = (at < until).then(|| {
            let timer = Timer::Burst(stream);
            ctx.set_timer(at.since(ctx.now()), timer)
        });
        if let Some(progress) = self.progress.get_mut(usize::from(stream)) {
            progress.next = next;
        }
    }
}

impl Doing {
    fn new(habits: Habits) -> Self {
        Self {
            turn: habits.first(),
            misbehaves: habits.misbehave(|_| true),
            habits,
            ends: None,
            open: Vec::new(),
            begins: None,
            returns: false,
        }
    }

    /// The streams of its turn.
    fn apps(&self) -> Arc<[App]> {
        let behavior = self.habits.behavior(self.turn);
        behavior.map_or_else(Arc::default, |behavior| Arc::clone(&behavior.apps))
    }

    /// When a stream of its turn begins or began, if it uses this session.
    fn begins(&self, session: PduSessionId) -> Option<Duration> {
        let mut open = self.open.iter();
        let (_, since) = open.find(|(id, _)| *id == session)?;
        Some(self.turn.begins.max(*since))
    }
}

impl OwnTraffic {
    /// With habits, `traffic` has no streams of its own.
    pub(crate) fn new(traffic: Traffic, habits: Option<Habits>) -> Self {
        let doing = habits.map(|habits| Box::new(Doing::new(habits)));
        let traffic = match &doing {
            Some(doing) => Traffic {
                apps: doing.apps(),
                ..traffic
            },
            None => traffic,
        };
        let line = |app: &App| Line::new(app, traffic.host);
        Self {
            lines: traffic.apps.iter().map(line).collect(),
            own: Layer::new(traffic, 0),
            doing,
            changes: Vec::new(),
            shown: 0,
            begun: 0,
            ending: Vec::new(),
            left: Vec::new(),
            all_left: 0,
            counts: TrafficCounts::default(),
        }
    }

    pub(crate) const fn counts(&self) -> TrafficCounts {
        self.counts
    }

    /// How many streams and bursts that a change left waiting it has, and how much it remembers of what is missing in all of them.
    pub(crate) fn size(&self) -> [usize; 2] {
        let layers = core::iter::once(&self.own).chain(self.changes.iter().map(|(_, it)| it));
        let streams: usize = layers.map(|layer| layer.progress.len()).sum();
        let missing = self.lines.iter().map(|it| it.arrivals.len());
        let streams = streams.max(self.lines.len());
        [streams.saturating_add(self.left.len()), missing.sum()]
    }

    /// The number of the first packet that each line ever gets. Another phone that had its address
    /// before has another one, so that what is still on its way to that one does not count here. The
    /// upper half of the numbers stays free, or they could end.
    const fn first_number(&self) -> u64 {
        mix(self.own.traffic.key) >> 17
    }

    /// What is sent.
    fn layer(&self) -> &Layer {
        self.changes.last().map_or(&self.own, |(_, layer)| layer)
    }

    fn layer_mut(&mut self) -> &mut Layer {
        let last = self.changes.last_mut();
        last.map_or(&mut self.own, |(_, layer)| layer)
    }

    /// To which host something goes, from which line, and whether it is an order.
    fn way_of(&self, due: Due) -> Option<(Ipv4Addr, u8, bool)> {
        match due {
            Due::Burst { stream, .. } => {
                let layer = self.layer();
                let (app, progress) = layer.get(stream)?;
                Some((
                    layer.traffic.host,
                    progress.line,
                    app.stream.uplink.is_none(),
                ))
            }
            Due::Left(number) => {
                let left = self.left.iter().find(|left| left.number == number)?;
                Some((left.host, left.line, false))
            }
            Due::End(stream) => {
                let mut ending = self.ending.iter();
                let ending = ending.find(|ending| ending.schedule.key.stream == stream)?;
                Some((ending.host, ending.line(), true))
            }
        }
    }

    /// Whether this tells a host something, and is nothing of a stream. Orders that a change hides do not wait any more.
    pub(crate) fn is_order(&self, due: Due) -> bool {
        self.way_of(due).is_some_and(|(.., is_order)| is_order)
    }

    /// The streams of a behavior that a change chooses.
    fn chosen(&self, name: &str, key: u64) -> Traffic {
        let doing = self.doing.iter();
        let mut behaviors = doing.flat_map(|doing| &doing.habits.plan.behaviors);
        let behavior = behaviors.find(|behavior| &*behavior.name == name);
        let apps = behavior.into_iter().flat_map(|behavior| &*behavior.apps);
        let apps = apps.map(|app| App {
            key: mix(app.key ^ key),
            ..app.clone()
        });
        Traffic {
            apps: apps.collect(),
            ..self.own.traffic.clone()
        }
    }

    /// The turn that it is in and how it misbehaves in that, if it does what its habits say and these say so.
    fn misbehavior(&self) -> Option<(Turn, (Misbehavior, Duration))> {
        let doing = self.doing.as_ref().filter(|_| self.changes.is_empty())?;
        let how = doing.habits.behavior(doing.turn)?.misbehaves?;
        Some((doing.turn, how))
    }

    /// Whether the phone does what its habits say.
    fn follows_habits(&self) -> bool {
        self.doing.is_some() && self.changes.is_empty()
    }

    /// Goes on to the turn of its habits at this time. What the one before still sent has to be hidden.
    /// Returns whether it is another one.
    fn find_turn(&mut self, now: Time) -> bool {
        let Some(doing) = &mut self.doing else {
            return false;
        };
        let turn = doing.habits.at(doing.turn, now.since(Time::ZERO));
        if turn == doing.turn {
            return false;
        }
        doing.turn = turn;
        let traffic = Traffic {
            apps: doing.apps(),
            ..self.own.traffic.clone()
        };
        self.own = Layer::new(traffic, 0);
        true
    }

    fn progress(&mut self, stream: u8) -> Option<&mut Progress> {
        self.layer_mut().progress.get_mut(usize::from(stream))
    }

    /// Counts what a stream asked for.
    fn want(&mut self, line: u8, amount: Amount) {
        self.counts.wanted = self.counts.wanted.plus(amount);
        if let Some(line) = self.lines.get_mut(usize::from(line)) {
            line.wanted = line.wanted.saturating_add(amount.packets);
        }
    }

    /// Counts what a host sends from this place on, or a part of it, and goes on in time.
    fn count(
        &mut self,
        stream: u8,
        (schedule, at): (Schedule, Time),
        from: Place,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(line) = self.progress(stream).map(|progress| progress.line) else {
            return;
        };
        let (counted, rest) = schedule.count(from);
        self.want(line, counted);
        let rest = rest.map(|place| {
            let wait = Time::ZERO.after(place.at).since(ctx.now());
            (place, ctx.set_timer(wait, Timer::Count(stream)))
        });
        if let Some(progress) = self.progress(stream) {
            progress.ordered = Some(Box::new(Ordered {
                schedule,
                at,
                from,
                counted,
                rest,
            }));
        }
    }

    /// Gives each stream that is shown from now on a line that neither these nor the ones before use, and
    /// for which nothing is still on its way, or that would count for the new one.
    ///
    /// The phone's own streams keep theirs, which no other one gets: the core knows them by these ports if they
    /// have a flow of their own. Those of habits have none. What still comes by an earlier order is theirs too, and has other numbers.
    fn give_lines(&mut self, before: &[u8], now: Time) {
        for line in before {
            if let Some(line) = self.lines.get_mut(usize::from(*line)) {
                line.hidden_at = now;
            }
        }
        // Streams of habits come and go too.
        let kept = match self.doing {
            Some(_) => 0,
            None if self.changes.is_empty() => return,
            None => self.own.progress.len(),
        };
        let last = self.changes.last();
        let layer = last.map_or(&self.own, |(_, layer)| layer);
        let others = (0..=u8::MAX).zip(&self.lines);
        let mut others: Vec<_> = others
            .skip(kept)
            .filter(|(number, _)| !before.contains(number))
            .map(|(number, line)| {
                let is_free = line.is_free(now) && self.left.iter().all(|left| left.line != number);
                (!is_free, line.hidden_at, number)
            })
            .collect();
        // If there are too few, those which were hidden the longest ago are at the end of all.
        others.sort_unstable();
        let is_free = |(is_busy, ..): &&(bool, Time, u8)| !is_busy;
        let free = others.iter().filter(is_free);
        let busy = others.iter().filter(|other| !is_free(other));
        let number = |(.., number): &(bool, Time, u8)| *number;
        let new = (0..=u8::MAX).skip(self.lines.len());
        let mut numbers = free.map(number).chain(new).chain(busy.map(number));
        let mut given = Vec::with_capacity(layer.traffic.apps.len());
        for app in &*layer.traffic.apps {
            let Some(number) = numbers.next() else { break };
            given.push(number);
            let old = self.lines.get(usize::from(number));
            let first = old.map_or(0, |old| old.wanted.saturating_add(LEFT_OUT));
            let line = Line {
                first,
                wanted: first,
                ..Line::new(app, layer.traffic.host)
            };
            match self.lines.get_mut(usize::from(number)) {
                Some(old) => *old = line,
                None => self.lines.push(line),
            }
        }
        for (progress, line) in self.layer_mut().progress.iter_mut().zip(given) {
            progress.line = line;
        }
    }
}

impl Line {
    fn new(app: &App, host: Ipv4Addr) -> Self {
        Self {
            name: Arc::clone(&app.name),
            session: app.session,
            host,
            first: 0,
            wanted: 0,
            late: Vec::new(),
            arrivals: Arrivals::default(),
            hidden_at: Time::ZERO,
        }
    }

    /// Whether nothing comes for it any more, if it is hidden.
    fn is_free(&self, now: Time) -> bool {
        let wanted = self.wanted.saturating_sub(self.first);
        self.arrivals.are_all(wanted) || now.since(self.hidden_at) >= LATEST
    }
}

impl Progress {
    fn stop(&mut self, ctx: &mut Ctx<'_>) {
        self.runs = false;
        self.place = Place::default();
        self.revision = 0;
        self.patience = 0;
        self.key.turn = self.key.turn.saturating_add(1);
        if let Some(next) = self.next.take() {
            ctx.cancel_timer(next);
        }
    }

    /// When the next burst is due.
    fn next_burst(&self, app: &App) -> Time {
        let wait = app.stream.wait(self.key, self.place.burst);
        Time::ZERO.after(self.place.at).after(wait)
    }

    /// Goes on to where the stream would be by now if it had not been hidden. Returns whether it got there
    /// at once.
    fn catch_up(&mut self, app: &App, now: Time) -> bool {
        let (place, is_there) = app.stream.skip(self.key, self.place, now.since(Time::ZERO));
        self.place = place;
        is_there
    }
}

impl OwnTraffic {
    /// Sends nothing more of what is shown. Returns the lines that it had.
    fn hide(&mut self, ctx: &mut Ctx<'_>) -> Vec<u8> {
        let ends = self.doing.as_mut().and_then(|doing| doing.ends.take());
        if let Some(ends) = ends {
            ctx.cancel_timer(ends);
        }
        let now = ctx.now().since(Time::ZERO);
        let layer = self.changes.last_mut();
        let layer = layer.map_or(&mut self.own, |(_, layer)| layer);
        let mut before = Vec::with_capacity(layer.progress.len());
        for (app, progress) in layer.traffic.apps.iter().zip(layer.progress.iter_mut()) {
            before.push(progress.line);
            progress.patience = 0;
            if let Some(next) = progress.next.take() {
                ctx.cancel_timer(next);
            }
            let Some(ordered) = progress.ordered.take() else {
                // The phone did not get to order it anew, but the host may still go by the old order.
                let stream = progress.key.stream;
                for ending in &mut self.ending {
                    if ending.schedule.key.stream == stream && ending.told == Told::Unneeded {
                        ending.told = Told::NotYet;
                    }
                }
                continue;
            };
            if let Some((_, timer)) = ordered.rest {
                ctx.cancel_timer(timer);
            }
            if now >= ordered.schedule.until {
                continue;
            }
            let line = self.lines.get_mut(usize::from(progress.line));
            // Of its own streams, all orders were for the same line anyway.
            let is_known = line.as_ref().is_some_and(|line| line.arrivals.end() > 0);
            let packets = ordered.take_back(line, &mut self.counts, ctx.now());
            let whose = (app.session, layer.traffic.host);
            let place = (progress.line, packets);
            let ending = Ending::new(whose, ordered.schedule, (Told::NotYet, place), now);
            if progress.runs {
                progress.revision = ending.schedule.revision.saturating_add(1);
            }
            ending.replace_in(&mut self.ending, is_known);
        }
        before
    }
}

impl OwnTraffic {
    /// Keeps a burst that waits although its stream is hidden, as long as that is still in the list. `None` if it
    /// is only an order, which nobody needs any more, or if there is no place for it. Such a burst is added to
    /// `lost`.
    fn leave(&mut self, due: Due, lost: &mut Vec<(PduSessionId, Arc<str>)>) -> Option<Due> {
        let Due::Burst { stream, burst, .. } = due else {
            return Some(due);
        };
        let left = self.burst(stream, burst)?;
        left.app.stream.uplink?;
        if self.left.len() >= MAX_WAITING {
            lost.push((left.app.session, left.app.name));
            return None;
        }
        self.all_left = self.all_left.saturating_add(1);
        let due = Due::Left(left.number);
        self.left.push(left);
        Some(due)
    }

    /// A burst of a stream that is shown.
    fn burst(&self, stream: u8, burst: u64) -> Option<Left> {
        let layer = self.layer();
        let (app, progress) = layer.get(stream)?;
        Some(Left {
            number: self.all_left,
            app: app.clone(),
            key: progress.key,
            burst,
            host: layer.traffic.host,
            line: progress.line,
            first: self.lines.get(usize::from(progress.line))?.first,
        })
    }

    /// Forgets all bursts that were left, because nothing waits any more.
    pub(crate) fn forget_left(&mut self) {
        self.left.clear();
    }

    fn take_left(&mut self, number: u64) -> Option<Left> {
        let place = self.left.iter().position(|left| left.number == number)?;
        Some(self.left.swap_remove(place))
    }
}

impl Ending {
    /// The end of what was ordered like this.
    fn new(
        (session, host): (PduSessionId, Ipv4Addr),
        ordered: Schedule,
        (told, place): (Told, (u8, Range<u64>)),
        now: Duration,
    ) -> Self {
        let schedule = Schedule {
            start: now,
            until: now,
            burst: 0,
            revision: ordered.revision.saturating_add(1),
            ..ordered
        };
        Self {
            session,
            host,
            schedule,
            told,
            places: Vec::from([place]),
            has_more: false,
        }
    }

    /// Takes the place of an earlier end of the same stream. It keeps the lines of that, unless something came for
    /// the newest one, so that the host goes by no order for another one any more.
    fn replace_in(mut self, all: &mut Vec<Self>, is_known: bool) {
        let stream = self.schedule.key.stream;
        let old = all.iter().position(|it| it.schedule.key.stream == stream);
        if let Some(old) = old.map(|old| all.swap_remove(old))
            && !is_known
        {
            self.has_more |= old.has_more;
            let mut places = old.places;
            for (line, packets) in self.places {
                places.retain(|(its, own)| (*its, own.start) != (line, packets.start));
                if places.len() >= MOST_PLACES {
                    places.remove(1);
                    self.has_more = true;
                }
                places.push((line, packets));
            }
            self.places = places;
        }
        all.push(self);
    }

    /// The newest line of the stream.
    fn line(&self) -> u8 {
        self.places.last().map_or(0, |(line, _)| *line)
    }

    /// Whether the host sent a packet with this number to this line by an order for the stream.
    fn has_place(&self, line: u8, number: u64) -> bool {
        let mut places = self.places.iter();
        places.any(|(its, packets)| *its == line && packets.contains(&number))
    }
}

impl Ordered {
    /// What would have come from now on is not wanted any more. Returns the numbers of all packets of the line
    /// until then, with those that may still come.
    fn take_back(
        &self,
        line: Option<&mut Line>,
        counts: &mut TrafficCounts,
        now: Time,
    ) -> Range<u64> {
        let came = self.came(line.as_deref(), now);
        let too_much = self.counted.minus(came);
        counts.wanted = counts.wanted.minus(too_much);
        let Some(line) = line else { return 0..0 };
        let end = line.wanted.saturating_sub(too_much.packets);
        line.wanted = end.saturating_add(LEFT_OUT);
        if line.late.len() >= MOST_PLACES {
            line.late.remove(1);
        }
        line.late.push(end..line.wanted);
        line.first..line.wanted
    }

    /// What the host sent until now of the part that was counted last. If a change comes at the moment of a
    /// burst, only what arrived tells whether that was sent. It is the same with bursts that were overdue
    /// when they were ordered, if the change comes at that moment.
    fn came(&self, line: Option<&Line>, now: Time) -> Amount {
        let until_now = Schedule {
            until: now.since(Time::ZERO),
            ..self.schedule
        };
        let came = if self.at == now {
            Amount::default()
        } else {
            until_now.count(self.from).0
        };
        let arrived = line.map_or(0, |line| {
            let start = line.wanted.saturating_sub(self.counted.packets);
            let end = line.first.saturating_add(line.arrivals.end());
            end.saturating_sub(start)
        });
        if arrived > came.packets {
            self.schedule.count_packets(self.from, arrived)
        } else {
            came
        }
    }
}

impl Doing {
    fn begin_soon(&mut self, ctx: &mut Ctx<'_>) {
        if self.begins.is_none() {
            self.begins = Some(ctx.set_own_timer(Duration::ZERO, Timer::Begin));
        }
    }
}

/// What the phone does by its habits.
impl OwnTraffic {
    /// Lets the phone follow its turns from now on if it does not do that yet, and attack if that is what it does now.
    fn begin_if_needed(&mut self, ctx: &mut Ctx<'_>) {
        let attacks = self.misbehavior().is_some();
        let follows = self.follows_habits();
        let Some(doing) = self.doing.as_mut().filter(|_| follows) else {
            return;
        };
        if attacks || doing.ends.is_none() && doing.turn.ends < Duration::MAX {
            doing.begin_soon(ctx);
        }
    }

    /// Follows the turns as long as they show. If the phone misbehaves in some of them, they also do without a
    /// data session while it `is_there`. Returns whether another one shows now.
    fn show_turn(&mut self, is_there: bool, ctx: &mut Ctx<'_>) -> bool {
        let now = ctx.now();
        let Some(doing) = &mut self.doing else {
            return false;
        };
        if doing.open.is_empty() && !(is_there && doing.misbehaves) {
            if let Some(ends) = doing.ends.take() {
                ctx.cancel_timer(ends);
            }
            return false;
        }
        let is_over = doing.turn.ends <= now.since(Time::ZERO);
        if is_over {
            let before = self.hide(ctx);
            self.find_turn(now);
            self.shown = self.shown.saturating_add(1);
            self.give_lines(&before, now);
        }
        let Some(doing) = &mut self.doing else {
            return false;
        };
        if doing.ends.is_none() && doing.turn.ends < Duration::MAX {
            let wait = doing.turn.ends.saturating_sub(now.since(Time::ZERO));
            // Habits go on whatever happens, so they are no part of a fault.
            doing.ends = Some(ctx.set_own_timer(wait, Timer::Turn));
        }
        is_over
    }

    /// Reports the behavior that shows, if there is one and the phone can do it.
    fn say_behavior(&self, ctx: &mut Ctx<'_>) {
        let doing = self.doing.as_ref();
        // If it misbehaves, it says so when it begins.
        if doing.is_some_and(|doing| !doing.open.is_empty()) && self.misbehavior().is_none() {
            self.say(ctx);
        }
    }

    fn say(&self, ctx: &mut Ctx<'_>) {
        let Some(doing) = &self.doing else { return };
        let (behavior, part) = if self.changes.is_empty() {
            let behavior = doing.habits.behavior(doing.turn).map(|it| &it.name);
            let part = doing.habits.part(doing.turn);
            (behavior, part.and_then(|part| part.name.clone()))
        } else {
            (self.layer().behavior.as_ref(), None)
        };
        if let Some(behavior) = behavior {
            ctx.emit(|| Event::Behaves {
                behavior: Arc::clone(behavior),
                part,
            });
        }
    }
}

impl Phone {
    /// The turn of the phone is over.
    pub(crate) fn turn_is_over(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(doing) = self.traffic.as_mut().and_then(|own| own.doing.as_mut()) {
            doing.ends = None;
        }
        self.follow(true, ctx);
    }

    /// Begins what had to wait, without what made it wait as the cause.
    pub(crate) fn begin_by_itself(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(own) = &mut self.traffic
            && let Some(doing) = &mut own.doing
        {
            doing.begins = None;
            if core::mem::take(&mut doing.returns) {
                own.say_behavior(ctx);
                self.go_on_with_all(ctx);
            }
        }
        self.follow(true, ctx);
    }

    /// Misbehaves if its habits say so. When that is over, it registers and opens its data sessions again. That takes no data session, but it
    /// begins only while the phone is registered, and `by_itself`. Returns whether another turn shows now.
    fn follow_misbehavior(&mut self, by_itself: bool, ctx: &mut Ctx<'_>) -> bool {
        let before = self.misbehaves_in();
        let is_there = before.is_some() || self.is_registered() && !self.was_told_to_misbehave();
        let Some(own) = &mut self.traffic else {
            return false;
        };
        if !is_there || !own.doing.as_ref().is_some_and(|doing| doing.misbehaves) {
            return false;
        }
        if before.is_none() && !by_itself {
            own.begin_if_needed(ctx);
            return false;
        }
        let is_next = own.follows_habits() && own.show_turn(true, ctx);
        match own.misbehavior() {
            Some((turn, how)) if before != Some(turn) => {
                own.say(ctx);
                self.misbehave_in(turn, how, ctx);
            }
            None if before.is_some() => {
                self.register_and_behave(ctx);
                // What it does from now on is no part of what it did before.
                self.open_all_once_registered(ctx);
            }
            Some(_) | None => {}
        }
        is_next
    }

    /// Starts the streams whose data session is open by now, and stops those that have none any more.
    pub(crate) fn follow_sessions(&mut self, ctx: &mut Ctx<'_>) {
        self.follow(false, ctx);
    }

    /// The same. With habits, it only begins something `by_itself`.
    fn follow(&mut self, by_itself: bool, ctx: &mut Ctx<'_>) {
        let now = ctx.now().since(Time::ZERO);
        let own = self.traffic.as_ref().filter(|own| own.follows_habits());
        let doing = own.and_then(|own| own.doing.as_ref());
        if doing.is_some_and(|doing| doing.turn.ends <= now) {
            self.leave_what_waits(ctx);
        }
        let was_next = self.follow_misbehavior(by_itself, ctx);
        let is_there = self.misbehaves_in().is_some() || self.is_registered();
        let Some(own) = &mut self.traffic else { return };
        let sessions = match &self.state {
            State::Registered(registered) => Some(&registered.sessions),
            State::Deregistered(_) | State::Registering(_) | State::Leaving(_) => None,
        };
        let is_there_now = |session: PduSessionId| {
            sessions.is_some_and(|sessions| sessions.open().any(|(id, _)| id == session))
        };
        let known = own.doing.as_ref().filter(|_| !by_itself);
        let known: Option<Vec<_>> =
            known.map(|doing| doing.open.iter().map(|(session, _)| *session).collect());
        // A new one only counts when the phone goes on by itself.
        let is_known = |session| known.as_ref().is_none_or(|known| known.contains(&session));
        let is_open = |session| is_there_now(session) && is_known(session);
        let mut is_first = false;
        if let Some(doing) = &mut own.doing {
            is_first = doing.open.is_empty();
            doing.open.retain(|(session, _)| is_open(*session));
            for (session, _) in sessions.iter().flat_map(|sessions| sessions.open()) {
                if !is_known(session) {
                    doing.begin_soon(ctx);
                } else if !doing.open.iter().any(|(other, _)| *other == session) {
                    doing.open.push((session, now));
                }
            }
            is_first &= !doing.open.is_empty();
        }
        // Before its streams start, because it did not follow its turns without a session.
        let is_next = own.follows_habits() && own.show_turn(is_there, ctx);
        if is_first || is_next || was_next {
            own.say_behavior(ctx);
        }
        // Then its streams start with those that go on.
        let waits = own.doing.as_ref().is_some_and(|doing| doing.returns);
        let mut started = Vec::new();
        let hidden = own.changes.len();
        let layers = own.changes.iter_mut().map(|(_, layer)| layer);
        for (place, layer) in core::iter::once(&mut own.own).chain(layers).enumerate() {
            let is_shown = place == hidden;
            for (stream, (app, progress)) in
                (0..).zip(layer.traffic.apps.iter().zip(layer.progress.iter_mut()))
            {
                match (progress.runs, is_open(app.session)) {
                    (false, true) if waits => {}
                    (false, true) => {
                        progress.runs = true;
                        let doing = own.doing.as_ref().filter(|_| place == 0);
                        let at = doing.and_then(|doing| doing.begins(app.session));
                        progress.place = Place {
                            burst: 0,
                            at: at.unwrap_or(now),
                        };
                        if let Some(at) = at {
                            // Turns that nobody saw do not count, so the time tells it from all before.
                            let turn = u64::try_from(at.as_nanos()).unwrap_or(u64::MAX);
                            progress.key.turn = progress.key.turn.max(turn);
                            // If it began before, it does not start over.
                            progress.revision = u64::from(at < now);
                        }
                        if is_shown {
                            started.push(stream);
                        }
                    }
                    (true, false) => progress.stop(ctx),
                    (true, true) | (false, false) => {}
                }
            }
        }
        let mut ends = Vec::new();
        for ending in &mut own.ending {
            if !is_open(ending.session) {
                // Also if it was said: with another address, the phone would not notice that this got lost.
                ending.told = Told::NotYet;
            } else if ending.told == Told::NotYet {
                ending.told = Told::Due;
                ends.push((ending.session, Due::End(ending.schedule.key.stream)));
            }
        }
        for stream in started {
            self.go_on(stream, ctx);
        }
        // After the others, because the end of a stream that began again is not worth a word.
        for (session, due) in ends {
            self.send_in(session, What::Traffic(due), ctx);
        }
    }

    /// Begins with a stream that is shown and runs, or goes on with it.
    fn start_stream(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let shown = own.shown;
        let layer = own.changes.last_mut();
        let layer = layer.map_or(&mut own.own, |(_, layer)| layer);
        let until = layer.traffic.until;
        let Some((app, progress)) = layer.get(stream) else {
            return;
        };
        if app.stream.uplink.is_some() {
            layer.plan(stream, ctx);
        } else {
            let (session, burst) = (app.session, progress.place.burst);
            let at = progress.next_burst(app);
            let line = own.lines.get(usize::from(progress.line));
            let heard = line.map_or(0, |line| line.arrivals.end());
            // Without a change, it is an order as any other, and what gets lost is lost.
            if shown > 0
                && at < until
                && let Some(progress) = layer.progress.get_mut(usize::from(stream))
            {
                let patience = 1_u32.checked_shl(progress.patience.into());
                let patience = NOTHING_CAME.saturating_mul(patience.unwrap_or(u32::MAX));
                let wait = at.since(ctx.now()).saturating_add(patience);
                progress.heard = heard;
                progress.next = Some(ctx.set_timer(wait, Timer::OrderAgain(stream)));
            }
            let due = Due::Burst {
                shown,
                stream,
                burst,
            };
            self.send_in(session, What::Traffic(due), ctx);
        }
    }

    /// Has these streams in place of all others, or none, until that [ends](Self::end_traffic) or something
    /// newer takes their place.
    pub(crate) fn change_traffic(&mut self, change: u32, to: NewTraffic, ctx: &mut Ctx<'_>) {
        if let (None, NewTraffic::Streams(traffic)) = (&self.traffic, &to) {
            let nothing = Traffic {
                apps: Arc::default(),
                ..Traffic::clone(traffic)
            };
            self.traffic = Some(Box::new(OwnTraffic::new(nothing, None)));
        }
        let Some(own) = &mut self.traffic else { return };
        let (traffic, behavior) = match to {
            NewTraffic::Streams(traffic) => (*traffic, None),
            NewTraffic::Behavior { name, key } => (own.chosen(&name, key), Some(name)),
        };
        own.begun = own.begun.saturating_add(1);
        // It sends as much of it as of its own.
        let traffic = Traffic {
            real: own.own.traffic.real,
            ..traffic
        };
        // Each turn is another one than all before, or a host would take it for an old one.
        let layer = Layer {
            behavior,
            ..Layer::new(traffic, own.begun << 32)
        };
        self.show(
            |changes| {
                changes.retain(|(other, _)| *other != change);
                changes.push((change, layer));
            },
            ctx,
        );
    }

    /// Whether this [change](crate::Command::ChangeTraffic) of its traffic still holds, also if a newer one
    /// hides it.
    #[must_use]
    pub fn has_changed_traffic(&self, change: u32) -> bool {
        let own = self.traffic.as_ref();
        own.is_some_and(|own| own.changes.iter().any(|(other, _)| *other == change))
    }

    /// Ends a change, or all of them. The phone goes on with what came before it, where that would be by
    /// now.
    pub(crate) fn end_traffic(&mut self, change: Option<u32>, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let ends = |other: u32| change.is_none_or(|change| change == other);
        if own.changes.last().is_some_and(|(last, _)| ends(*last)) {
            self.show(|changes| changes.retain(|(it, _)| !ends(*it)), ctx);
        } else {
            // Nobody sees that.
            own.changes.retain(|(it, _)| !ends(*it));
        }
    }

    /// Keeps the bursts that wait for a connection although their streams are about to be hidden. An order would
    /// come too late.
    fn leave_what_waits(&mut self, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let mut lost = Vec::new();
        self.unsent.retain_mut(|unsent| {
            let Some(due) = unsent.traffic() else {
                return true;
            };
            let left = own.leave(*due, &mut lost);
            *due = left.unwrap_or(*due);
            left.is_some()
        });
        for which in lost {
            self.report_not_sent(which, SendFailure::NoUserPlane, ctx);
        }
    }

    /// Hides what is shown, changes the list, and shows what is last then.
    fn show(&mut self, change: impl FnOnce(&mut Vec<(u32, Layer)>), ctx: &mut Ctx<'_>) {
        self.leave_what_waits(ctx);
        let Some(own) = &mut self.traffic else { return };
        let before = own.hide(ctx);
        change(&mut own.changes);
        if own.follows_habits() {
            own.find_turn(ctx.now());
        }
        own.shown = own.shown.saturating_add(1);
        own.give_lines(&before, ctx.now());
        let layer = own.layer();
        ctx.emit(|| Event::TrafficChanged {
            streams: layer
                .traffic
                .apps
                .iter()
                .map(|app| Arc::clone(&app.name))
                .collect(),
        });
        let is_habit = own.follows_habits();
        if let Some(doing) = &mut own.doing {
            doing.returns = is_habit;
            if is_habit {
                // The end of a change is not the cause of them.
                doing.begin_soon(ctx);
            }
        }
        if !is_habit {
            own.say_behavior(ctx);
            self.go_on_with_all(ctx);
        }
        // Those that just opened start here, and ends are sent.
        self.follow_sessions(ctx);
    }

    /// Goes on with all streams that are shown.
    fn go_on_with_all(&mut self, ctx: &mut Ctx<'_>) {
        let count = self.traffic.as_ref().map(|own| own.layer().progress.len());
        for (stream, _) in (0..=u8::MAX).zip(0..count.unwrap_or(0)) {
            self.go_on(stream, ctx);
        }
    }

    /// Goes on with a stream that was hidden, as soon as it is known where.
    pub(crate) fn go_on(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let layer = own.layer_mut();
        let Some((app, progress)) = (layer.traffic.apps.get(usize::from(stream)))
            .zip(layer.progress.get_mut(usize::from(stream)))
        else {
            return;
        };
        progress.next = None;
        if !progress.runs {
            return;
        }
        if progress.catch_up(app, ctx.now()) {
            self.start_stream(stream, ctx);
        } else {
            progress.next = Some(ctx.set_timer(Duration::ZERO, Timer::GoOn(stream)));
        }
    }

    /// Orders a stream anew, from where it would be by now, if nothing came of it since it was ordered. The order
    /// may be lost, or the phone could not send it. Otherwise a change could end a stream for good.
    pub(crate) fn order_again(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let (shown, first_number) = (own.shown, own.first_number());
        let layer = own.changes.last_mut();
        let layer = layer.map_or(&mut own.own, |(_, layer)| layer);
        let (Some(app), Some(progress)) = (
            layer.traffic.apps.get(usize::from(stream)),
            layer.progress.get_mut(usize::from(stream)),
        ) else {
            return;
        };
        progress.next = None;
        let line = own.lines.get_mut(usize::from(progress.line));
        let (first, end) = line
            .as_ref()
            .map_or((0, 0), |line| (line.first, line.arrivals.end()));
        let came = first_number.saturating_add(first).saturating_add(end);
        if (progress.ordered.as_ref()).is_some_and(|ordered| came > ordered.schedule.number) {
            return;
        }
        if end > progress.heard {
            progress.patience = progress.patience.saturating_add(1);
        }
        if let Some(ordered) = progress.ordered.take() {
            if let Some((_, timer)) = ordered.rest {
                ctx.cancel_timer(timer);
            }
            let packets = ordered.take_back(line, &mut own.counts, ctx.now());
            // The host may know the old order, and must hear of its end if a change comes before the new one.
            let whose = (app.session, layer.traffic.host);
            let told = (Told::Unneeded, (progress.line, packets));
            let now = ctx.now().since(Time::ZERO);
            let ending = Ending::new(whose, ordered.schedule, told, now);
            progress.revision = ending.schedule.revision.saturating_add(1);
            ending.replace_in(&mut own.ending, end > 0);
        }
        // An order that still waits for a connection would come too late.
        self.unsent.retain_mut(|unsent| {
            !matches!(unsent.traffic(), Some(Due::Burst { shown: its, stream: it, .. })
                if (*its, *it) == (shown, stream))
        });
        self.go_on(stream, ctx);
    }

    /// Counts the next part of a stream that a host begins.
    pub(crate) fn count_on(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let ordered = own.progress(stream).and_then(|it| it.ordered.take());
        if let Some(Ordered {
            schedule,
            at,
            rest: Some((place, _)),
            ..
        }) = ordered.map(|ordered| *ordered)
        {
            own.count(stream, (schedule, at), place, ctx);
        }
    }

    /// Sends the burst of a stream that is due, and plans the next one.
    pub(crate) fn burst_is_due(&mut self, stream: u8, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let shown = own.shown;
        let layer = own.layer_mut();
        let Some((app, progress)) = layer.get(stream) else {
            return;
        };
        let (session, burst) = (app.session, progress.place.burst);
        if let Some(progress) = layer.progress.get_mut(usize::from(stream)) {
            progress.place = Place {
                burst: burst.saturating_add(1),
                at: ctx.now().since(Time::ZERO),
            };
        }
        layer.plan(stream, ctx);
        let due = Due::Burst {
            shown,
            stream,
            burst,
        };
        self.send_in(session, What::Traffic(due), ctx);
    }

    /// Reports a burst or an order that the phone could not send.
    pub(crate) fn burst_not_sent(&mut self, due: Due, reason: SendFailure, ctx: &mut Ctx<'_>) {
        let Some(own) = &mut self.traffic else { return };
        let (shown, stream) = match due {
            Due::Burst { shown, stream, .. } => (shown, stream),
            Due::Left(number) => {
                if let Some(Left { app, .. }) = own.take_left(number) {
                    self.report_not_sent((app.session, app.name), reason, ctx);
                }
                return;
            }
            Due::End(stream) => {
                let ending = own.ending.iter_mut();
                for ending in ending.filter(|ending| ending.schedule.key.stream == stream) {
                    ending.told = Told::Failed;
                }
                return;
            }
        };
        if shown != own.shown {
            // An order for a stream that is hidden.
            return;
        }
        if let Some((app, _)) = own.layer().get(stream) {
            let which = (app.session, Arc::clone(&app.name));
            self.report_not_sent(which, reason, ctx);
        }
    }

    /// What a flow is chosen by for a burst, an order or the end of a stream.
    pub(crate) fn header_of(&self, due: Due) -> Ipv4Header {
        let way = self.traffic.as_ref().and_then(|own| own.way_of(due));
        // What is gone by now is not sent.
        let (host, line, is_order) = way.unwrap_or((Ipv4Addr::UNSPECIFIED, 0, false));
        let port = if is_order { ORDER_PORT } else { load::PORT };
        Ipv4Header {
            traffic_class: 0,
            protocol: UDP,
            source: Ipv4Addr::UNSPECIFIED,
            destination: host,
            ports: Some((port_of(line), port)),
        }
    }

    fn report_not_sent(
        &mut self,
        (session, stream): (PduSessionId, Arc<str>),
        reason: SendFailure,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(own) = &mut self.traffic else { return };
        let failed = &mut own.counts.bursts_not_sent;
        *failed = failed.saturating_add(1);
        ctx.emit(|| Event::BurstNotSent {
            session,
            stream,
            reason,
        });
    }

    /// Sends a burst, or tells the host to begin a stream or to end it.
    pub(crate) fn send_burst(
        &mut self,
        (session, due): (PduSessionId, Due),
        way: (Ipv4Addr, Qfi),
        ctx: &mut Ctx<'_>,
    ) {
        let Some(own) = &mut self.traffic else { return };
        let (stream, burst) = match due {
            Due::End(stream) => return self.send_end((session, stream), way, ctx),
            Due::Burst { shown, .. } if shown != own.shown => return,
            Due::Burst { stream, burst, .. } => (stream, own.burst(stream, burst)),
            Due::Left(number) => (0, own.take_left(number)),
        };
        let Some(burst) = burst else { return };
        let (from, flow) = way;
        let first_number = own.first_number();
        let real = own.own.traffic.real;
        let Left {
            app:
                App {
                    name,
                    stream: sends,
                    ..
                },
            key,
            burst,
            host,
            line,
            first,
            ..
        } = burst;
        let source = SocketAddrV4::new(from, port_of(line));
        let Some(uplink) = sends.uplink(key, burst) else {
            return self.order(stream, (session, source), flow, ctx);
        };
        let Some(its_line) = own.lines.get_mut(usize::from(line)) else {
            return;
        };
        if its_line.first != first {
            // It waited so long that all other ports were needed as well.
            return self.report_not_sent((session, name), SendFailure::NoUserPlane, ctx);
        }
        // If its stream is hidden, the answer has as long as any other.
        its_line.hidden_at = ctx.now();
        let downlink = sends.downlink(key, burst);
        let first = LoadPacket {
            source,
            destination: SocketAddrV4::new(host, load::PORT),
            wanted: downlink,
            number: first_number.saturating_add(its_line.wanted),
        };
        let packets = uplink.send(first, real);
        let mut sent = packets.map(|packet| self.send_packet(session, flow, packet, ctx));
        // Only the first packet asks for something. What is more than the session may send does not count.
        let first = sent.next().unwrap_or_default();
        let amount = sent.fold(first, Amount::plus);
        let wanted = downlink.filter(|_| first.packets > 0);
        if self.count_sent(line, amount, wanted.map(Burst::amount)) {
            ctx.emit(|| Event::BurstSent {
                session,
                stream: name,
                amount,
            });
        }
    }

    /// Tells the host to begin a stream, or to go on with it.
    fn order(
        &mut self,
        stream: u8,
        (session, source): (PduSessionId, SocketAddrV4),
        flow: Qfi,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(own) = &mut self.traffic else { return };
        let first_number = own.first_number();
        let is_habit = own.follows_habits();
        let layer = own.changes.last_mut();
        let layer = layer.map_or(&mut own.own, |(_, layer)| layer);
        let (Some(app), Some(progress)) = (
            layer.traffic.apps.get(usize::from(stream)),
            layer.progress.get_mut(usize::from(stream)),
        ) else {
            return;
        };
        let Some(line) = own.lines.get_mut(usize::from(progress.line)) else {
            return;
        };
        if let Some(before) = progress.ordered.take()
            && let Some((_, timer)) = before.rest
        {
            ctx.cancel_timer(timer);
            line.wanted = line.wanted.saturating_add(LEFT_OUT);
        }
        let schedule = Schedule {
            stream: app.stream,
            key: progress.key,
            start: progress.place.at,
            until: layer.traffic.until.since(Time::ZERO),
            real: layer.traffic.real,
            number: first_number.saturating_add(line.wanted),
            burst: progress.place.burst,
            revision: progress.revision,
            is_habit,
        };
        if schedule.count(schedule.beginning()).0 == Amount::default() {
            return;
        }
        let (number, name) = (progress.line, Arc::clone(&app.name));
        let order = Order {
            source,
            destination: SocketAddrV4::new(layer.traffic.host, ORDER_PORT),
            schedule,
        };
        let sent = self.send_packet(session, flow, order.encode(), ctx);
        // If it is more than the session may send, the host never begins.
        if self.count_sent(number, sent, None)
            && let Some(own) = &mut self.traffic
        {
            // The end of what it had ordered before is not worth a word any more, unless this gets lost.
            for ending in &mut own.ending {
                if ending.schedule.key.stream == schedule.key.stream {
                    ending.told = Told::Unneeded;
                }
            }
            own.count(stream, (schedule, ctx.now()), schedule.beginning(), ctx);
            ctx.emit(|| Event::TrafficOrdered {
                session,
                stream: name,
            });
        }
    }

    /// Tells the host that a stream has ended.
    fn send_end(
        &mut self,
        (session, stream): (PduSessionId, u64),
        (from, flow): (Ipv4Addr, Qfi),
        ctx: &mut Ctx<'_>,
    ) {
        let Some(own) = &mut self.traffic else { return };
        // It may have begun again meanwhile.
        let mut ending = own.ending.iter_mut();
        let ending =
            ending.find(|ending| ending.told == Told::Due && ending.schedule.key.stream == stream);
        let Some(ending) = ending else { return };
        let line = ending.line();
        let order = Order {
            source: SocketAddrV4::new(from, port_of(line)),
            destination: SocketAddrV4::new(ending.host, ORDER_PORT),
            schedule: ending.schedule,
        };
        // Unless it is more than the session may send.
        ending.told = Told::Failed;
        let sent = self.send_packet(session, flow, order.encode(), ctx);
        if !self.count_sent(line, sent, None) {
            return;
        }
        let ending = (self.traffic.iter_mut()).flat_map(|own| own.ending.iter_mut());
        for ending in ending.filter(|ending| ending.schedule.key.stream == stream) {
            ending.told = Told::At(ctx.now());
        }
    }

    /// Counts what went on of a burst or an order, and what that asked for. Returns whether it was anything.
    fn count_sent(&mut self, line: u8, sent: Amount, wanted: Option<Amount>) -> bool {
        if sent.packets > 0
            && let Some(own) = &mut self.traffic
        {
            own.counts.sent = own.counts.sent.plus(sent);
            if let Some(wanted) = wanted {
                own.want(line, wanted);
            }
        }
        sent.packets > 0
    }

    /// Tells the host again that a stream has ended if this packet shows that it does not know that. `is_ours` is
    /// whether the phone took the packet as traffic that it asked for.
    pub(crate) fn end_again(
        &mut self,
        session: PduSessionId,
        packet: &IpPacket,
        is_ours: bool,
        ctx: &mut Ctx<'_>,
    ) {
        let Some(own) = self.traffic.as_mut().filter(|own| !own.ending.is_empty()) else {
            return;
        };
        let first_number = own.first_number();
        let Some(load) = LoadPacket::decode(&packet.octets) else {
            return;
        };
        let (Some(line), Some(number)) = (
            stream_of(load.destination.port()),
            load.number.checked_sub(first_number),
        ) else {
            return;
        };
        // Then it is of a stream that is shown, unless a place says otherwise.
        let mut shown = own.layer().progress.iter();
        let is_shown = is_ours && shown.any(|progress| progress.line == line);
        let of_host =
            |ending: &&mut Ending| ending.session == session && ending.host == *load.source.ip();
        let mut found: Vec<_> = own.ending.iter_mut().filter(of_host).collect();
        if let Some(place) = found.iter().position(|it| it.has_place(line, number)) {
            found = Vec::from([found.swap_remove(place)]);
        } else {
            // It can be any of those whose line was left out, so the host has to know the end of each.
            found.retain(|ending| ending.has_more && !is_shown);
        }
        if found.is_empty() {
            return;
        }
        // As long as something comes, its port is not free for another stream.
        if let Some(line) = own.lines.get_mut(usize::from(line)) {
            line.hidden_at = ctx.now();
        }
        let mut again = Vec::new();
        for ending in found {
            let is_time = match ending.told {
                Told::Failed => true,
                Told::At(told) => ctx.now().since(told) >= STILL_COMES,
                Told::Unneeded | Told::NotYet | Told::Due => false,
            };
            if is_time {
                ending.told = Told::Due;
                again.push(ending.schedule.key.stream);
            }
        }
        for stream in again {
            self.send_in(session, What::Traffic(Due::End(stream)), ctx);
        }
    }

    /// Takes a packet if it is traffic that the phone asked for. If it came before, it only counts
    /// as repeated.
    pub(crate) fn receive_traffic(
        &mut self,
        session: PduSessionId,
        packet: &IpPacket,
        ctx: &mut Ctx<'_>,
    ) -> bool {
        let (Ok(address), Some(load)) = (self.way_out(session), LoadPacket::decode(&packet.octets))
        else {
            return false;
        };
        let Some(own) = &mut self.traffic else {
            return false;
        };
        let first_number = own.first_number();
        let Some(index) = stream_of(load.destination.port()).map(usize::from) else {
            return false;
        };
        let Some(line) = own.lines.get_mut(index) else {
            return false;
        };
        let is_ours = line.session == session
            && *load.destination.ip() == address
            && load.source == SocketAddrV4::new(line.host, load::PORT);
        let amount = packet.amount();
        let stream = Arc::clone(&line.name);
        let before = packet
            .stands_for
            .map_or(0, |example| u64::from(example.before));
        let start = load.number.checked_sub(first_number);
        let start = start.and_then(|start| start.checked_add(before));
        let packets = start.and_then(|start| Some(start..start.checked_add(amount.packets)?));
        let counts = &mut own.counts;
        let Some(packets) = packets.filter(|packets| {
            is_ours && { packets.start >= line.first && packets.end <= line.wanted }
        }) else {
            return false;
        };
        let of_line =
            packets.start.saturating_sub(line.first)..packets.end.saturating_sub(line.first);
        let arrival = line.arrivals.look(&of_line);
        if arrival == Arrival::First
            && (line.late.iter()).any(|late| late.start <= packets.start && packets.end <= late.end)
        {
            counts.wanted = counts.wanted.plus(amount);
        }
        let received = counts.received.plus(amount);
        match arrival {
            Arrival::Again => {
                counts.repeated = counts.repeated.plus(amount);
                ctx.emit(|| Event::TrafficRepeated {
                    session,
                    stream,
                    amount,
                });
            }
            Arrival::TooLate => {
                counts.too_late = counts.too_late.plus(amount);
                ctx.emit(|| Event::TrafficTooLate {
                    session,
                    stream,
                    amount,
                });
            }
            Arrival::First if received.octets <= counts.wanted.octets => {
                counts.received = received;
                line.arrivals.add(&of_line);
                ctx.emit(|| Event::TrafficReceived {
                    session,
                    stream,
                    amount,
                });
            }
            Arrival::First => return false,
        }
        true
    }
}
