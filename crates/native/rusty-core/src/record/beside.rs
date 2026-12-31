//! Records a run on a thread of its own, so that the run does not have to wait for it.

use std::panic::resume_unwind;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::thread::{self, JoinHandle};

use rusty_core_dataset::{Missing, Needed, News};
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{EventId, EventKind, OwnedEvent, RunEvent};
use rusty_core_setup::{Event, Message, Timer};

use super::{Keeper, Place};

/// Events are handed over so many at a time, because each time costs both threads something,
const EVENTS: usize = 4096;
/// or fewer, if their messages have this many octets.
const OCTETS: usize = 1 << 20;

/// What a run does if its events come faster than they are recorded, once no more of them can wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Behind {
    /// It waits, so that the recording has everything.
    Wait,
    /// It goes on, because its clock does too, and events are missing.
    Skip,
}

/// What can wait to be recorded.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Queue {
    /// How many batches. Each has up to about 2 MiB. The thread takes no more while it writes a
    /// group of rows to the event table, which has as many events as eight batches.
    room: usize,
    behind: Behind,
}

impl Queue {
    /// Takes little memory, because a simulation can wait for a slow disk.
    pub(crate) const SIMULATION: Self = Self {
        room: 8,
        behind: Behind::Wait,
    };

    /// Of a core in real time, which should not notice a short pause of the disk. After a longer
    /// one, events are missing if gaps are allowed, and otherwise the core waits.
    #[cfg_attr(
        not(any(target_os = "linux", test)),
        expect(dead_code, reason = "only Linux has a core in real time")
    )]
    pub(crate) const fn live(allow_gaps: bool) -> Self {
        let behind = if allow_gaps {
            Behind::Skip
        } else {
            Behind::Wait
        };
        Self { room: 32, behind }
    }
}

enum Item {
    Event(OwnedEvent<Message, Timer, Event>),
    Missing(Missing),
    /// What was added to the run. `None` once it is recorded.
    News(Option<News>),
}

/// The end of the run. At the other end is a thread with the [`Keeper`].
pub(super) struct Beside {
    behind: Behind,
    room: usize,
    batches: SyncSender<Vec<Item>>,
    /// How many batches were handed over and are not recorded yet.
    waiting: Arc<AtomicUsize>,
    /// Batches that are recorded, to be emptied here. If the other thread did it, both would wait
    /// for each other in most memory allocators, which made a run take twice as long.
    done: Receiver<Vec<Item>>,
    thread: JoinHandle<Option<Keeper>>,
    /// What is not handed over yet.
    batch: Vec<Item>,
    /// How many octets its messages have.
    octets: usize,
    needed: Needed,
    /// What has been missing since there was no room, if there still is none.
    gap: Option<Missing>,
    /// Whether the thread takes nothing more.
    has_ended: bool,
}

impl Beside {
    /// Records on this thread if the system does not let the program start another one, for example
    /// in a container that limits them.
    ///
    /// `joined` is the first event, if the recording starts in the middle of a run.
    pub(super) fn start(
        keeper: Keeper,
        queue: Queue,
        joined: Option<EventId>,
        stack: usize,
    ) -> Place {
        let Queue { room, behind } = queue;
        // It would be lost if the thread took it before anybody knows that there is one.
        let (give, given) = channel();
        let (batches, receiver) = sync_channel(room);
        let (give_back, done) = channel();
        let waiting = Arc::<AtomicUsize>::default();
        let left = Arc::clone(&waiting);
        let builder = thread::Builder::new().name("recording".to_owned());
        let thread = builder
            .stack_size(stack)
            .spawn(move || Some(record(given.recv().ok()?, &receiver, &give_back, &left)));
        let Ok(thread) = thread else {
            return Place::Here(keeper);
        };
        drop(give.send(keeper)); // The thread waits for it.
        let mut needed = Needed::default();
        if let Some(first) = joined {
            // What was sent before can still arrive.
            needed.missed(first);
        }
        Place::Beside(Self {
            behind,
            room,
            batches,
            waiting,
            done,
            thread,
            batch: Vec::with_capacity(EVENTS),
            octets: 0,
            needed,
            gap: None,
            has_ended: false,
        })
    }

    pub(super) const fn wants_events(&self) -> bool {
        !self.has_ended
    }

    /// Takes an event. Returns whether it will be recorded, as far as anybody knows now.
    pub(super) fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> bool {
        // Totals would be wrong without one of these, and they are few.
        let is_measured = matches!(event.kind, EventKind::Reported(Event::Measured(_)));
        if self.behind == Behind::Skip && !is_measured && self.has_gap(event) {
            return false;
        }
        let is_needed = self.needed.message(event);
        let copy = event.to_owned_with(|message| {
            if is_needed {
                self.octets += octets(message);
                message.clone()
            } else {
                Message::N2Lost // Any will do, and this one is small.
            }
        });
        self.batch.push(Item::Event(copy));
        if self.batch.len() >= EVENTS || self.octets >= OCTETS {
            self.hand_over();
        }
        true
    }

    /// Takes what was added to the run, in its place between the events.
    pub(super) fn learn(&mut self, news: News) {
        self.batch.push(Item::News(Some(news)));
    }

    /// Whether this event is missing. A gap only begins between two batches, and only ends once
    /// there is much room again, so that there are few long ones and not many short ones.
    fn has_gap(&mut self, event: &RunEvent<'_, Message, Timer, Event>) -> bool {
        let waiting = self.waiting.load(Ordering::Relaxed);
        match &mut self.gap {
            Some(gap) if waiting > self.room / 2 => gap.add(event),
            Some(gap) => {
                self.needed.missed(gap.last_event());
                self.batch.push(Item::Missing(*gap));
                self.gap = None;
            }
            // There was room when the batch began, unless it only has what was measured. Once the
            // thread has ended, nothing is missing.
            None if waiting >= self.room && !self.thread.is_finished() => {
                self.gap = Some(Missing::new(event));
            }
            None => {}
        }
        self.gap.is_some()
    }

    /// Whether the next batch would have to wait.
    pub(super) fn is_behind(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) >= self.room && !self.has_ended()
    }

    /// Hands over what there is if the thread has nothing else to do.
    pub(super) fn flush(&mut self) {
        if !self.batch.is_empty() && self.waiting.load(Ordering::Relaxed) == 0 {
            self.hand_over();
        }
    }

    fn hand_over(&mut self) {
        // Only what is measured can be here if there is no room, and it can wait.
        if self.behind == Behind::Skip && self.waiting.load(Ordering::Relaxed) >= self.room {
            return;
        }
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let next = self.done.try_iter().map(|mut batch| {
            batch.clear();
            batch
        });
        let next = next.last().unwrap_or_else(|| Vec::with_capacity(EVENTS));
        let batch = std::mem::replace(&mut self.batch, next);
        self.octets = 0;
        self.has_ended = self.batches.send(batch).is_err();
    }

    /// Whether the thread has ended by itself, because the recording failed or is full.
    pub(super) fn has_ended(&self) -> bool {
        self.thread.is_finished()
    }

    /// Waits until everything is recorded.
    pub(super) fn into_keeper(mut self) -> Option<Keeper> {
        self.batch.extend(self.gap.take().map(Item::Missing));
        // If the thread has ended already, the keeper knows why.
        drop(self.batches.send(self.batch));
        drop(self.batches);
        // It panics only through a bug, which should look as if there was one thread.
        self.thread
            .join()
            .unwrap_or_else(|panic| resume_unwind(panic))
    }
}

/// Records what arrives until nothing more does, or nothing more can be recorded.
fn record(
    mut keeper: Keeper,
    batches: &Receiver<Vec<Item>>,
    done: &Sender<Vec<Item>>,
    waiting: &AtomicUsize,
) -> Keeper {
    for mut batch in batches {
        for item in &mut batch {
            match item {
                Item::Event(event) => keeper.event(&event.get()),
                Item::Missing(missing) => keeper.missed(*missing),
                Item::News(news) => {
                    if let Some(news) = news.take() {
                        keeper.learn(news);
                    }
                }
            }
        }
        keeper.measure();
        // At the end of the run, nobody wants it any more.
        drop(done.send(batch));
        waiting.fetch_sub(1, Ordering::Relaxed);
        if !keeper.is_open() {
            break;
        }
    }
    keeper
}

/// How many octets a message has, if it can have many.
fn octets(message: &Message) -> usize {
    match message {
        Message::N2(octets) | Message::Xn(octets) => octets.len(),
        Message::N3(datagram) | Message::N9(datagram) | Message::XnU(datagram) => {
            datagram.octets.len()
        }
        Message::N6(packet)
        | Message::Uplink(Uplink::Data { packet, .. })
        | Message::Downlink(Downlink::Data { packet, .. }) => packet.octets.len(),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use rusty_core_codec::traffic::TunnelDatagram;
    use rusty_core_dataset::{History, Known, Recorder};
    use rusty_core_node::{Observer, Time};
    use rusty_core_playback::{Playback, Rest, Until};
    use rusty_core_scenario::Scenario;
    use rusty_core_setup::{AnyNode, Simulation};
    use serde_json::Value;

    use super::super::{Options, Place, Readers, Recording, join};
    use super::*;

    const TRAFFIC: &str = include_str!("../../../../../scenarios/traffic.yaml");

    fn directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rusty-core-{name}-{}", std::process::id()))
    }

    /// A simulation, and a recording of it.
    fn start(directory: &Path, beside: Option<Queue>) -> (Simulation, Recording) {
        start_with(TRAFFIC, directory, beside)
    }

    fn start_with(yaml: &str, directory: &Path, beside: Option<Queue>) -> (Simulation, Recording) {
        let scenario = Scenario::parse(yaml).unwrap();
        let simulation = Simulation::new(&scenario).unwrap();
        let (names, addresses) = (simulation.names.clone(), simulation.addresses.clone());
        let options = Options {
            readers: Readers::Usual,
            limit: None,
            beside,
            joined: None,
            is_made: false,
        };
        let new = |create| Recorder::new(&scenario, yaml, names, addresses, create);
        let recording = Recording::start(directory, &options, new).unwrap();
        (simulation, recording)
    }

    fn beside(recording: &mut Recording) -> &mut Beside {
        match &mut recording.place {
            Some(Place::Beside(beside)) => beside,
            _ => panic!("it records on this thread"),
        }
    }

    const fn seconds(seconds: u64) -> Time {
        Time::from_nanos(seconds * 1_000_000_000)
    }

    /// Otherwise more of them wait than should.
    #[test]
    fn packets_in_tunnels_count_with_their_octets() {
        let datagram = TunnelDatagram::new(vec![0; 1000]);
        for message in [
            Message::N3(datagram.clone()),
            Message::N9(datagram.clone()),
            Message::XnU(datagram),
        ] {
            assert_eq!(octets(&message), 1000, "{message:?}");
        }
    }

    #[test]
    fn it_does_not_matter_which_thread_records() {
        let checksum = |name, beside| {
            let directory = directory(name);
            let (mut simulation, mut recording) = start(&directory, beside);
            for second in 0..=10 {
                simulation
                    .sim
                    .run_until(seconds(second), &mut recording.observer());
                recording.flush();
            }
            let checksum = recording.finish(None).unwrap().checksum;
            fs::remove_dir_all(directory).unwrap();
            checksum
        };
        let here = checksum("here", None);
        assert_eq!(checksum("beside", Some(Queue::SIMULATION)), here);
        assert_eq!(checksum("beside-wait", Some(Queue::live(false))), here);
        assert_eq!(checksum("beside-skip", Some(Queue::live(true))), here);
    }

    #[test]
    fn whichever_thread_records_learns_what_is_added() {
        const ADDED: &str = "
phones: {late: {supi: imsi-999700000000901, gnb: gnb-1}}
timeline: {late-registers: {at: 0s, who: late, do: register}}
";
        let recorded = |name, beside| {
            let directory = directory(name);
            let mut run = Playback::new(TRAFFIC).unwrap();
            let mut known = Known::new(run.simulation());
            let (_, mut recording) = start(&directory, beside);
            for second in 1..=3 {
                let until = Until::Time(seconds(second));
                run.advance(until, u64::MAX, &mut recording.observer());
                let added = ADDED.replace("late", &format!("late-{second}"));
                let added = added.replace("901", &format!("90{second}"));
                run.change(&added, &mut recording.observer()).unwrap();
                recording.learn(known.learn(run.simulation()).unwrap());
            }
            let until = Until::Time(Time::MAX);
            run.advance(until, u64::MAX, &mut recording.observer());
            run.describe(recording.recorder().unwrap(), Rest::Never)
                .unwrap();
            let completed = recording.finish(Some(run.simulation())).unwrap();
            fs::remove_dir_all(directory).unwrap();
            completed.checksum
        };
        let here = recorded("news-here", None);
        assert_eq!(recorded("news-beside", Some(Queue::SIMULATION)), here);
        assert_eq!(recorded("news-skip", Some(Queue::live(true))), here);
    }

    struct Follow<'a>(&'a mut History);

    impl Observer<AnyNode> for Follow<'_> {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            self.0.follow(event);
        }
    }

    #[test]
    fn whichever_thread_records_can_join_a_run() {
        let recorded = |name: String, after, beside| {
            let directory = directory(&name);
            let mut run = Playback::new(TRAFFIC).unwrap();
            let mut history = History::new(run.scenario(), run.simulation());
            run.advance(Until::Steps(after), u64::MAX, &mut Follow(&mut history));
            let options = Options {
                readers: Readers::Usual,
                limit: None,
                beside,
                joined: None,
                is_made: false,
            };
            let mut recording = join(&directory, options, &run, &history).unwrap();
            let until = Until::Steps(200);
            run.advance(until, u64::MAX, &mut recording.observer());
            let completed = recording.finish(None).unwrap();
            fs::remove_dir_all(directory).unwrap();
            completed.checksum
        };
        // After some of these steps, messages are under way whose sending was not recorded.
        for after in 100..110 {
            let here = recorded(format!("join-here-{after}"), after, None);
            let queue = Some(Queue::SIMULATION);
            let beside = recorded(format!("join-beside-{after}"), after, queue);
            assert_eq!(beside, here, "after {after} steps");
        }
    }

    /// Counts the events that should be in the recording.
    #[derive(Default)]
    struct Count {
        measured: u64,
        others: u64,
    }

    impl Observer<AnyNode> for Count {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            if matches!(event.kind, EventKind::Reported(Event::Measured(_))) {
                self.measured += 1;
            } else {
                self.others += 1;
            }
        }
    }

    #[test]
    fn a_run_goes_on_if_recording_is_too_slow() {
        let whole = directory("whole");
        let (mut simulation, mut recording) = start(&whole, None);
        simulation
            .sim
            .run_until(seconds(10), &mut recording.observer());
        recording.finish(None).unwrap();

        let gap = directory("gap");
        let (mut simulation, mut recording) = start(&gap, Some(Queue::live(true)));
        simulation
            .sim
            .run_until(seconds(4), &mut recording.observer());
        // As if the disk had stopped for three seconds.
        let beside_it = beside(&mut recording);
        beside_it.hand_over();
        let waiting = Arc::clone(&beside_it.waiting);
        let room = beside_it.room;
        waiting.fetch_add(room, Ordering::Relaxed);
        assert!(!recording.has_gaps);
        let mut count = Count::default();
        simulation
            .sim
            .run_until(seconds(7), &mut (&mut count, recording.observer()));
        assert!(recording.has_gaps);
        // What was measured waits here, because handing it over could take until the disk goes on.
        let beside = beside(&mut recording);
        let held = beside.batch.len();
        beside.hand_over();
        assert!(held > 0 && beside.batch.len() == held);
        waiting.fetch_sub(room, Ordering::Relaxed);
        simulation
            .sim
            .run_until(seconds(10), &mut recording.observer());
        recording.finish(None).unwrap();

        let read = |directory: &Path, name| fs::read(directory.join(name)).unwrap();
        let manifest: Value = serde_json::from_slice(&read(&gap, "manifest.json")).unwrap();
        let missing = manifest["missing"].as_array().unwrap();
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert_eq!(missing[0]["events"], count.others);
        assert!(count.others > 0 && count.measured > 0);
        // The totals are those of the whole run.
        assert_eq!(read(&gap, "metrics.txt"), read(&whole, "metrics.txt"));
        for directory in [whole, gap] {
            fs::remove_dir_all(directory).unwrap();
        }
    }

    /// Leaves no room from the first measurement on.
    struct FullWhenMeasured<'a> {
        recording: &'a mut Recording,
        is_full: bool,
    }

    impl Observer<AnyNode> for FullWhenMeasured<'_> {
        fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
            let is_measured = matches!(event.kind, EventKind::Reported(Event::Measured(_)));
            if is_measured && !self.is_full {
                self.is_full = true;
                let beside = beside(self.recording);
                beside.hand_over();
                beside.waiting.fetch_add(beside.room, Ordering::Relaxed);
            }
            self.recording.observer().event(event);
        }
    }

    /// Otherwise everything after it would wait in memory while the disk is busy.
    #[test]
    fn a_gap_can_begin_after_a_measurement() {
        let directory = directory("measured");
        let (mut simulation, mut recording) = start(&directory, Some(Queue::live(true)));
        let mut full = FullWhenMeasured {
            recording: &mut recording,
            is_full: false,
        };
        simulation.sim.run_until(seconds(10), &mut full);
        assert!(full.is_full);
        assert!(recording.has_gaps);
        let waits = beside(&mut recording).batch.iter();
        let is_measured = |item: &Item| match item {
            Item::Event(event) => {
                matches!(event.get().kind, EventKind::Reported(Event::Measured(_)))
            }
            Item::Missing(_) | Item::News(_) => false,
        };
        assert!(waits.clone().all(is_measured));
        recording.finish(None).unwrap();
        fs::remove_dir_all(directory).unwrap();
    }

    /// Lets the thread catch up after so many events.
    struct CatchesUp {
        after: usize,
        waiting: Arc<AtomicUsize>,
        room: usize,
    }

    impl Observer<AnyNode> for CatchesUp {
        fn event(&mut self, _: &RunEvent<'_, Message, Timer, Event>) {
            if self.after == 0 {
                self.waiting.fetch_sub(self.room, Ordering::Relaxed);
            }
            self.after = self.after.wrapping_sub(1);
        }
    }

    /// Messages can be under way when a gap ends. What is recorded of them is still right.
    #[test]
    fn everything_after_a_gap_is_as_without_one() {
        let yaml = TRAFFIC.replace("\ncapture:", "\ncapture:\n  tables: [jsonl]");
        let rows = |directory: &Path| {
            let rows = fs::read_to_string(directory.join("events.jsonl")).unwrap();
            fs::remove_dir_all(directory).unwrap();
            rows
        };
        let whole = directory("rows");
        let (mut simulation, mut recording) = start_with(&yaml, &whole, None);
        simulation
            .sim
            .run_until(seconds(5), &mut recording.observer());
        recording.finish(None).unwrap();
        let whole = rows(&whole);
        let whole: std::collections::HashSet<_> = whole.lines().collect();
        for after in 100..130 {
            let gap = directory("rows-gap");
            let queue = Some(Queue::live(true));
            let (mut simulation, mut recording) = start_with(&yaml, &gap, queue);
            let beside = beside(&mut recording);
            beside.waiting.fetch_add(beside.room, Ordering::Relaxed);
            let catches_up = CatchesUp {
                after,
                waiting: Arc::clone(&beside.waiting),
                room: beside.room,
            };
            simulation
                .sim
                .run_until(seconds(5), &mut (catches_up, recording.observer()));
            assert!(recording.has_gaps);
            recording.finish(None).unwrap();
            let rows = rows(&gap);
            assert!(rows.lines().count() > 100);
            let wrong = rows.lines().find(|row| !whole.contains(row));
            assert_eq!(wrong, None, "after {after} events");
        }
    }

    #[test]
    fn a_gap_can_last_until_the_end() {
        let directory = directory("open-gap");
        let (mut simulation, mut recording) = start(&directory, Some(Queue::live(true)));
        let beside = beside(&mut recording);
        beside.waiting.fetch_add(beside.room, Ordering::Relaxed);
        let mut count = Count::default();
        simulation
            .sim
            .run_until(seconds(4), &mut (&mut count, recording.observer()));
        recording.finish(None).unwrap();
        let manifest = fs::read(directory.join("manifest.json")).unwrap();
        let manifest: Value = serde_json::from_slice(&manifest).unwrap();
        assert_eq!(manifest["missing"][0]["events"], count.others);
        fs::remove_dir_all(directory).unwrap();
    }

    /// Otherwise a queue of large packets could take much memory.
    #[test]
    fn few_events_with_many_octets_are_handed_over_too() {
        let directory = directory("octets");
        let (mut simulation, mut recording) = start(&directory, Some(Queue::live(false)));
        beside(&mut recording).octets = OCTETS;
        simulation
            .sim
            .run_until(Time::ZERO, &mut recording.observer());
        assert!(beside(&mut recording).octets < OCTETS);
        recording.finish(None).unwrap();
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_run_waits_if_gaps_are_not_allowed() {
        let whole = directory("complete");
        let (mut simulation, mut recording) = start(&whole, Some(Queue::live(false)));
        let beside = beside(&mut recording);
        beside.waiting.fetch_add(beside.room, Ordering::Relaxed);
        simulation
            .sim
            .run_until(seconds(10), &mut recording.observer());
        assert!(!recording.has_gaps);
        recording.finish(None).unwrap();
        let manifest = fs::read(whole.join("manifest.json")).unwrap();
        let manifest: Value = serde_json::from_slice(&manifest).unwrap();
        assert_eq!(manifest.get("missing"), None);
        fs::remove_dir_all(whole).unwrap();
    }

    /// As in a container that has no more of them.
    #[test]
    fn it_records_on_this_thread_if_there_cannot_be_another() {
        let directory = directory("no-thread");
        let (mut simulation, mut recording) = start(&directory, None);
        let Some(Place::Here(keeper)) = recording.place.take() else {
            panic!("it records on another thread");
        };
        let place = Beside::start(keeper, Queue::SIMULATION, None, 1 << 60);
        assert!(matches!(place, Place::Here(_)));
        recording.place = Some(place);
        simulation
            .sim
            .run_until(seconds(1), &mut recording.observer());
        recording.finish(None).unwrap();
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_recording_is_behind_while_no_batch_has_room() {
        let directory = directory("behind");
        let (_, mut recording) = start(&directory, Some(Queue::SIMULATION));
        assert!(!recording.is_behind());
        let it = beside(&mut recording);
        let (waiting, room) = (Arc::clone(&it.waiting), it.room);
        waiting.fetch_add(room, Ordering::Relaxed);
        assert!(recording.is_behind());
        waiting.fetch_sub(1, Ordering::Relaxed);
        assert!(!recording.is_behind());
        waiting.fetch_add(1, Ordering::Relaxed);
        // Nobody would ever make room again once the thread has ended.
        let it = beside(&mut recording);
        let (batches, _) = sync_channel(1);
        it.batches = batches;
        while !it.has_ended() {
            thread::yield_now();
        }
        assert!(!recording.is_behind());
        fs::remove_dir_all(directory).unwrap();
    }

    /// As if the disk was full.
    #[test]
    fn a_failure_reaches_the_run() {
        let directory = directory("failure");
        let (mut simulation, mut recording) = start(&directory, Some(Queue::SIMULATION));
        fs::remove_dir_all(&directory).unwrap();
        simulation
            .sim
            .run_until(seconds(1), &mut recording.observer());
        recording.finish(None).map(|_| ()).unwrap_err();
    }

    #[test]
    fn nothing_is_missing_once_the_recording_has_failed() {
        let directory = directory("failed");
        let (mut simulation, mut recording) = start(&directory, Some(Queue::live(true)));
        fs::remove_dir_all(&directory).unwrap();
        // The thread notices it when it completes a file, or as here, when it is told to end.
        let ended = beside(&mut recording);
        let (batches, _) = sync_channel(1);
        ended.batches = batches;
        while !ended.has_ended() {
            thread::yield_now();
        }
        ended.waiting.fetch_add(ended.room, Ordering::Relaxed);
        simulation
            .sim
            .run_until(seconds(10), &mut recording.observer());
        assert!(!recording.has_gaps);
        let ended = beside(&mut recording);
        ended.waiting.store(0, Ordering::Relaxed);
        ended.hand_over();
        assert!(!ended.wants_events());
    }
}
