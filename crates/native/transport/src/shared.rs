//! What the user of a transport and its threads share.
//!
//! One thread, the keeper, handles timeouts and looks for the module of the kernel. Each
//! socket has another one that reads it. Whoever has something to do locks the state, so
//! nothing has to be passed between them.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use getrandom::SysRng;
use rand_core::UnwrapErr;
use rusty_core_sctp::{
    AssociationId, CloseReason, Ctx, Endpoint, Event, InvalidConfig, Message, SendError,
};

use crate::choice::{self, Choice, Kind, Opened, Reason, Unavailable};
use crate::kernel::Kernel;
use crate::user_space::UserSpace;
use crate::{OpenError, Report, Settings, Status, kernel, user_space};

/// How often to look for the module of the kernel.
const CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// How long a thread waits before it looks whether it is still needed.
pub(crate) const PATIENCE: Duration = Duration::from_millis(200);

/// Octets of reports that can wait before nothing more is read. Each counts a bit more than
/// its message.
const MAX_WAITING: usize = 4 * 1024 * 1024;
const REPORT_COST: usize = 128;

pub(crate) struct Shared {
    pub(crate) settings: Settings,
    state: Mutex<State>,
    /// Wakes the keeper.
    due: Condvar,
    /// Wakes the user.
    news: Condvar,
    /// Wakes threads that wait until the user has taken some reports.
    room: Condvar,
}

pub(crate) struct State {
    pub(crate) backend: Backend,
    /// Counts the backends. A thread of an earlier one has to end.
    pub(crate) generation: u32,
    reports: VecDeque<Report>,
    waiting: usize,
    ended: bool,
    /// When the keeper wakes up by itself.
    wakes_at: Instant,
}

pub(crate) enum Backend {
    UserSpace(Box<UserSpace>),
    Kernel(Kernel),
    /// Nothing works at the moment.
    Broken(Unavailable),
}

impl State {
    pub(crate) fn report(&mut self, report: Report) {
        self.waiting += cost(&report);
        self.reports.push_back(report);
    }

    pub(crate) fn event(&mut self, event: Event) {
        self.report(Report::Event(event));
    }

    /// Calls our own SCTP and reports what comes of it. Returns nothing if it is not in use.
    pub(crate) fn call<R>(
        &mut self,
        call: impl FnOnce(&mut Endpoint, &mut Ctx<'_>) -> R,
    ) -> Option<R> {
        let Backend::UserSpace(user_space) = &mut self.backend else {
            return None;
        };
        let (result, events) = user_space.call(call);
        for event in events {
            self.event(event);
        }
        Some(result)
    }

    /// When our own SCTP has something to do.
    fn due(&self) -> Option<Instant> {
        match &self.backend {
            Backend::UserSpace(user_space) => user_space.due(),
            _ => None,
        }
    }

    /// Whether a thread of that generation is still needed.
    pub(crate) fn needs(&self, generation: u32) -> bool {
        !self.ended && self.generation == generation
    }

    /// Returns those that it had.
    fn abort_all(&mut self) -> Vec<AssociationId> {
        match &mut self.backend {
            Backend::UserSpace(user_space) => user_space.abort_all(),
            Backend::Kernel(kernel) => kernel.abort_all(),
            Backend::Broken(_) => Vec::new(),
        }
    }
}

fn cost(report: &Report) -> usize {
    REPORT_COST
        + match report {
            Report::Event(Event::Received { message, .. }) => message.payload.len(),
            _ => 0,
        }
}

impl Shared {
    pub(crate) fn open(settings: Settings) -> Result<Arc<Self>, OpenError> {
        // This checks the settings for the kernel too.
        new_endpoint(&settings).map_err(OpenError::Config)?;
        let shared = Arc::new(Self::new(settings));
        let started = shared.start(&mut shared.lock(), None);
        let started = started.map_err(OpenError::Unavailable).and_then(|()| {
            let keeper = Arc::clone(&shared);
            spawn("n2-keeper", move || keeper.keep()).map_err(OpenError::Thread)
        });
        if let Err(error) = started {
            shared.end(); // Some threads may run already.
            return Err(error);
        }
        Ok(shared)
    }

    fn new(settings: Settings) -> Self {
        Self {
            settings,
            state: Mutex::new(State {
                backend: Backend::Broken(Unavailable::default()),
                generation: 0,
                reports: VecDeque::new(),
                waiting: 0,
                ended: false,
                wakes_at: Instant::now(),
            }),
            due: Condvar::new(),
            news: Condvar::new(),
            room: Condvar::new(),
        }
    }

    /// Chooses a backend and puts it into use, with threads that read its sockets.
    fn start(
        self: &Arc<Self>,
        state: &mut State,
        reason: Option<Reason>,
    ) -> Result<(), Unavailable> {
        let (opened, why) = choice::open(&self.settings)?;
        state.generation += 1;
        let generation = state.generation;
        let kind = match opened {
            Opened::UserSpace(sockets) => {
                let problem = |error| Unavailable {
                    user_space: Some(error),
                    ..Unavailable::default()
                };
                let sockets: Vec<_> = sockets.into_iter().map(Arc::new).collect();
                for socket in &sockets {
                    let (shared, socket) = (Arc::clone(self), Arc::clone(socket));
                    let read = move || user_space::read(&shared, generation, &socket);
                    spawn("n2-raw", read).map_err(|error| problem(error.into()))?;
                }
                let endpoint = new_endpoint(&self.settings);
                let endpoint = endpoint.map_err(|error| problem(io::Error::other(error).into()))?;
                let user_space = UserSpace::new(endpoint, sockets);
                state.backend = Backend::UserSpace(Box::new(user_space));
                Kind::UserSpace
            }
            Opened::Kernel(listener) => {
                let shared = Arc::clone(self);
                let accept = move || kernel::accept(&shared, generation, &listener);
                spawn("n2-listen", accept).map_err(|error| Unavailable {
                    kernel: Some(error.into()),
                    has_module: true,
                    ..Unavailable::default()
                })?;
                state.backend = Backend::Kernel(Kernel::default());
                Kind::Kernel
            }
        };
        let reason = reason.unwrap_or(why);
        state.report(Report::Status(Status::Uses(kind, reason)));
        self.news.notify_all();
        Ok(())
    }

    /// A thread that panicked has left the state as it was between two steps at worst, and
    /// the others are of more use than none.
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Locks the state for a thread that reads a socket, once there is room for more.
    /// Returns nothing if the thread has to end.
    pub(crate) fn lock_for_reading(&self, generation: u32) -> Option<MutexGuard<'_, State>> {
        let mut state = self.lock();
        while state.needs(generation) && state.waiting >= MAX_WAITING {
            state = wait(&self.room, state, PATIENCE);
        }
        state.needs(generation).then_some(state)
    }

    /// Call it after changing the state, before unlocking it.
    pub(crate) fn wake(&self, state: &State) {
        if !state.reports.is_empty() {
            self.news.notify_all();
        }
        if state.due().is_some_and(|due| due < state.wakes_at) {
            self.due.notify_all();
        }
    }

    pub(crate) fn next(&self, timeout: Option<Duration>) -> Option<Report> {
        let end = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
        let mut state = self.lock();
        loop {
            if let Some(report) = state.reports.pop_front() {
                let was_full = state.waiting >= MAX_WAITING;
                state.waiting -= cost(&report);
                if was_full && state.waiting < MAX_WAITING {
                    self.room.notify_all();
                }
                return Some(report);
            }
            let now = Instant::now();
            let pause = end.map_or(Duration::MAX, |end| end.saturating_duration_since(now));
            if pause.is_zero() {
                return None;
            }
            state = wait(&self.news, state, pause);
        }
    }

    pub(crate) fn send(
        &self,
        association: AssociationId,
        message: Message,
    ) -> Result<(), SendError> {
        let mut state = self.lock();
        if let Backend::Kernel(kernel) = &state.backend {
            let link = kernel.link(association).ok_or(SendError::NotOpen)?;
            drop(state); // It may take a moment.
            return link.send(&message, &self.settings.config);
        }
        let sent = state.call(|endpoint, ctx| endpoint.send(association, message, ctx));
        self.wake(&state);
        sent.unwrap_or(Err(SendError::NotOpen))
    }

    pub(crate) fn shut_down(&self, association: AssociationId) {
        let mut state = self.lock();
        if let Backend::Kernel(kernel) = &mut state.backend {
            kernel.shut_down(association);
        }
        state.call(|endpoint, ctx| endpoint.shut_down(association, ctx));
        self.wake(&state);
    }

    pub(crate) fn abort(&self, association: AssociationId) {
        let mut state = self.lock();
        if let Backend::Kernel(kernel) = &mut state.backend {
            kernel.abort(association);
        }
        state.call(|endpoint, ctx| endpoint.abort(association, ctx));
    }

    pub(crate) fn end(&self) {
        let mut state = self.lock();
        state.ended = true;
        state.abort_all();
        self.due.notify_all();
        self.room.notify_all();
    }

    /// What the keeper does.
    fn keep(self: &Arc<Self>) {
        let mut next_check = Instant::now() + CHECK_INTERVAL;
        let mut warned = false;
        let mut state = self.lock();
        while !state.ended {
            if Instant::now() >= next_check {
                self.check(&mut state, &mut warned);
                next_check = Instant::now() + CHECK_INTERVAL;
            }
            if state.due().is_some_and(|due| due <= Instant::now()) {
                state.call(Endpoint::expire);
                self.wake(&state);
            }
            let wakes_at = state.due().map_or(next_check, |due| due.min(next_check));
            state.wakes_at = wakes_at;
            let pause = wakes_at.saturating_duration_since(Instant::now());
            state = wait(&self.due, state, pause);
        }
    }

    /// Goes over to the kernel if its module has appeared, and tries again what did not work.
    fn check(self: &Arc<Self>, state: &mut State, warned: &mut bool) {
        let reason = match &state.backend {
            Backend::Kernel(_) => return,
            Backend::UserSpace(_) if !choice::has_module() => {
                *warned = false;
                return;
            }
            Backend::UserSpace(_) if self.settings.choice != Choice::Auto => {
                if !*warned {
                    *warned = true;
                    state.report(Report::Status(Status::Disturbed));
                    self.news.notify_all();
                }
                return;
            }
            Backend::UserSpace(_) => Reason::ModuleAppeared,
            Backend::Broken(_) => Reason::Recovered,
        };
        for association in state.abort_all() {
            // The user needs to know, and nobody can reach the peer through it any more.
            state.event(Event::Closed {
                association,
                reason: CloseReason::Unreachable,
            });
        }
        if let Err(problem) = self.start(state, Some(reason)) {
            let is_known = matches!(&state.backend, Backend::Broken(known) if *known == problem);
            if !is_known {
                state.report(Report::Status(Status::Unavailable(problem.clone())));
            }
            state.generation += 1;
            state.backend = Backend::Broken(problem);
        }
        self.news.notify_all();
    }
}

fn new_endpoint(settings: &Settings) -> Result<Endpoint, InvalidConfig> {
    let (addresses, config) = (settings.addresses.clone(), settings.config.clone());
    Endpoint::new(addresses, settings.port, config, &mut UnwrapErr(SysRng))
}

fn wait<'a>(
    condition: &Condvar,
    state: MutexGuard<'a, State>,
    timeout: Duration,
) -> MutexGuard<'a, State> {
    let waited = condition.wait_timeout(state, timeout);
    waited.unwrap_or_else(PoisonError::into_inner).0
}

pub(crate) fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let thread = thread::Builder::new().name(name.to_owned());
    thread.spawn(run).map(drop)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use rusty_core_sctp::Config;

    use super::*;

    #[test]
    fn reading_stops_while_the_user_takes_nothing() {
        let shared = Arc::new(Shared::new(Settings {
            choice: Choice::Auto,
            addresses: Vec::new(),
            port: 38412,
            config: Config::default(),
        }));
        let message = Message {
            stream: 0,
            protocol: 60,
            unordered: false,
            payload: vec![0; MAX_WAITING / 4],
        };
        let mut state = shared.lock();
        for _ in 0..4 {
            state.event(Event::Received {
                association: AssociationId::default(),
                message: message.clone(),
            });
        }
        drop(state);

        let (sender, locked) = channel();
        let reader = Arc::clone(&shared);
        let thread = thread::spawn(move || {
            drop(reader.lock_for_reading(0));
            sender.send(()).unwrap();
        });
        assert!(locked.recv_timeout(PATIENCE * 2).is_err());
        assert!(shared.next(None).is_some());
        locked.recv_timeout(Duration::from_secs(10)).unwrap();
        thread.join().unwrap();

        for _ in 0..3 {
            assert!(shared.next(None).is_some());
        }
        assert_eq!(shared.lock().waiting, 0);
        assert_eq!(shared.next(Some(Duration::from_millis(1))), None);
    }
}
