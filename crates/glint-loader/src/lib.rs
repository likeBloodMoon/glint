//! Background worker pool that decodes off the UI thread, newest and most important request first.

use std::collections::{BTreeMap, HashMap};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How urgently a job is needed; `Current` is highest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Thumbnail,
    Neighbor,
    Current,
}

/// A finished job.
#[derive(Clone, Debug)]
pub struct Completed<R> {
    /// The value `Loader::request` returned.
    pub ticket: u64,
    pub path: PathBuf,
    /// Highest priority the job was requested with, including while it ran.
    pub priority: Priority,
    pub result: R,
    /// Time spent in the work closure, excluding queueing.
    pub elapsed: Duration,
}

struct Queued {
    ticket: u64,
    priority: Priority,
    seq: u64,
}

struct Running {
    ticket: u64,
    priority: Priority,
    path: Arc<Path>,
}

struct State<R> {
    queued: HashMap<Arc<Path>, Queued>,
    /// Same jobs as `queued`; the last key is the next to run.
    order: BTreeMap<(Priority, u64), Arc<Path>>,
    running: Vec<Running>,
    done: Vec<Completed<R>>,
    /// Source of both tickets and recency stamps.
    counter: u64,
    shutdown: bool,
    /// Size of the pool.
    workers: usize,
    /// Only `Current` jobs may start (see [`Loader::hold_background`]).
    held: bool,
}

impl<R> State<R> {
    fn next_id(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    fn request(&mut self, path: PathBuf, priority: Priority) -> (u64, bool) {
        let seq = self.next_id();
        if let Some(job) = self.queued.get_mut(path.as_path()) {
            if let Some(shared) = self.order.remove(&(job.priority, job.seq)) {
                job.priority = job.priority.max(priority);
                job.seq = seq;
                self.order.insert((job.priority, seq), shared);
            }
            return (job.ticket, false);
        }
        if let Some(job) = self.running.iter_mut().find(|j| *j.path == *path && covers(j.priority, priority)) {
            job.priority = job.priority.max(priority);
            return (job.ticket, false);
        }
        let path: Arc<Path> = path.into();
        self.order.insert((priority, seq), path.clone());
        self.queued.insert(path, Queued { ticket: seq, priority, seq });
        (seq, true)
    }

    /// The next job that may start now, by these rules:
    /// - the picture on screen never waits and never shares the machine with a job started after it: while
    ///   a `Current` job runs, nothing else starts. A big picture is decoded on every core, so a second
    ///   decode beside it only slows both down.
    /// - at most [`NEIGHBORS_AT_ONCE`] neighbours are decoded ahead at a time, for the same reason;
    ///   thumbnails are small and fill the workers that are left,
    /// - except one, which stays free so that the next picture the user turns to starts at once.
    fn start_next(&mut self) -> Option<(u64, Priority, Arc<Path>)> {
        let (&(best, _), _) = self.order.last_key_value()?;
        let key = if best == Priority::Current {
            *self.order.last_key_value()?.0
        } else {
            if self.held || self.running.iter().any(|job| job.priority == Priority::Current) {
                return None;
            }
            if self.workers > 1 && self.running.len() + 1 >= self.workers {
                return None;
            }
            let neighbors = self.running.iter().filter(|job| job.priority == Priority::Neighbor).count();
            if best == Priority::Neighbor && neighbors >= NEIGHBORS_AT_ONCE {
                *self.order.range(..(Priority::Neighbor, 0)).next_back()?.0
            } else {
                *self.order.last_key_value()?.0
            }
        };
        let (priority, path) = (key.0, self.order.remove(&key)?);
        let ticket = self.queued.remove(&path)?.ticket;
        self.running.push(Running { ticket, priority, path: path.clone() });
        Some((ticket, priority, path))
    }

    fn finish(&mut self, ticket: u64) -> Option<Running> {
        let i = self.running.iter().position(|j| j.ticket == ticket)?;
        Some(self.running.swap_remove(i))
    }
}

/// How many neighbouring pictures are decoded ahead at the same time.
pub const NEIGHBORS_AT_ONCE: usize = 2;

/// Whether a job running at `running` also satisfies a request at `wanted`.
/// Neighbours and the current image are both full decodes; a thumbnail is not.
fn covers(running: Priority, wanted: Priority) -> bool {
    running >= wanted || running != Priority::Thumbnail
}

type Work<R> = dyn Fn(&Path, Priority) -> R + Send + Sync;
type Waker = Arc<dyn Fn() + Send + Sync>;

struct Shared<R> {
    state: Mutex<State<R>>,
    available: Condvar,
    waker: Mutex<Option<Waker>>,
    work: Box<Work<R>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<R> Shared<R> {
    fn run_worker(&self) {
        while let Some((ticket, priority, path)) = self.wait_for_job() {
            let start = Instant::now();
            let outcome = catch_unwind(AssertUnwindSafe(|| (self.work)(&path, priority)));
            let elapsed = start.elapsed();

            let mut state = lock(&self.state);
            let job = state.finish(ticket);
            let (Ok(result), Some(job)) = (outcome, job) else {
                drop(state);
                self.available.notify_all();
                continue;
            };
            // Same critical section as `finish`: a job is always either pending or pollable.
            state.done.push(Completed { ticket, path: job.path.to_path_buf(), priority: job.priority, result, elapsed });
            let shutdown = state.shutdown;
            drop(state);
            // Jobs that were held back while this one ran may start now.
            self.available.notify_all();
            if !shutdown {
                self.wake();
            }
        }
    }

    fn wait_for_job(&self) -> Option<(u64, Priority, Arc<Path>)> {
        let mut state = lock(&self.state);
        loop {
            if state.shutdown {
                return None;
            }
            if let Some(job) = state.start_next() {
                return Some(job);
            }
            state = self.available.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn wake(&self) {
        // Cloned so the waker runs unlocked and may call back into the loader.
        let waker = lock(&self.waker).clone();
        if let Some(waker) = waker {
            let _ = catch_unwind(AssertUnwindSafe(|| waker()));
        }
    }
}

/// Priority worker pool running one work closure over paths.
pub struct Loader<R: Send + 'static> {
    shared: Arc<Shared<R>>,
    workers: Vec<JoinHandle<()>>,
}

impl<R: Send + 'static> Loader<R> {
    /// Starts `threads` workers (at least one) that run `work` for each request.
    pub fn new(threads: usize, work: impl Fn(&Path, Priority) -> R + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                queued: HashMap::new(),
                order: BTreeMap::new(),
                running: Vec::new(),
                done: Vec::new(),
                counter: 0,
                shutdown: false,
                workers: threads.max(1),
                held: false,
            }),
            available: Condvar::new(),
            waker: Mutex::new(None),
            work: Box::new(work),
        });
        let workers = (0..threads.max(1))
            .filter_map(|i| {
                let shared = shared.clone();
                thread::Builder::new().name(format!("glint-loader-{i}")).spawn(move || shared.run_worker()).ok()
            })
            .collect();
        Self { shared, workers }
    }

    /// Sets the callback a worker invokes each time a result is queued.
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        let old = lock(&self.shared.waker).replace(Arc::new(waker));
        drop(old);
    }

    /// Queues `path` and returns its ticket. A path already queued is raised to `priority` and made most recent;
    /// a path already running is joined, unless it runs as a thumbnail and more is wanted now.
    pub fn request(&self, path: PathBuf, priority: Priority) -> u64 {
        let (ticket, added) = lock(&self.shared.state).request(path, priority);
        if added {
            self.shared.available.notify_one();
        }
        ticket
    }

    /// True while `path` is queued or running.
    pub fn is_pending(&self, path: &Path) -> bool {
        let state = lock(&self.shared.state);
        state.queued.contains_key(path) || state.running.iter().any(|j| *j.path == *path)
    }

    /// Drops queued (not running) jobs for which `keep` is false. `keep` must not call back into the loader.
    pub fn cancel_queued(&self, keep: &dyn Fn(&Path, Priority) -> bool) {
        let mut guard = lock(&self.shared.state);
        let State { queued, order, .. } = &mut *guard;
        order.retain(|&(priority, _), path| {
            let kept = keep(path, priority);
            if !kept {
                queued.remove(path);
            }
            kept
        });
    }

    /// Takes all finished jobs, oldest first, without waiting for work.
    pub fn poll(&self) -> Vec<Completed<R>> {
        std::mem::take(&mut lock(&self.shared.state).done)
    }

    /// While held, only `Current` jobs start; neighbours and thumbnails queue up. For the moments when the
    /// picture on screen is being decoded somewhere else and should have the machine to itself.
    pub fn hold_background(&self, hold: bool) {
        lock(&self.shared.state).held = hold;
        if !hold {
            self.shared.available.notify_all();
        }
    }

    /// Number of queued and running jobs.
    pub fn pending(&self) -> usize {
        let state = lock(&self.shared.state);
        state.queued.len() + state.running.len()
    }
}

impl<R: Send + 'static> Drop for Loader<R> {
    fn drop(&mut self) {
        {
            let mut state = lock(&self.shared.state);
            state.shutdown = true;
            state.queued.clear();
            state.order.clear();
        }
        self.shared.available.notify_all();
        let me = thread::current().id();
        for worker in self.workers.drain(..) {
            // A waker owning the last handle drops the loader on a worker, which cannot join itself.
            if worker.thread().id() != me {
                let _ = worker.join();
            }
        }
    }
}

/// Worker count that leaves a core for the UI: `available_parallelism - 1`, clamped to `2..=8`.
pub fn default_threads() -> usize {
    thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(1)).clamp(2, 8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{channel, Receiver, Sender};
    use Priority::*;

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    fn collect<R: Send>(loader: &Loader<R>, n: usize) -> Vec<Completed<R>> {
        let start = Instant::now();
        let mut out = Vec::new();
        while out.len() < n {
            assert!(start.elapsed() < TIMEOUT, "got {} of {n} results", out.len());
            out.extend(loader.poll());
            thread::sleep(Duration::from_millis(1));
        }
        out
    }

    fn wait_idle<R: Send>(loader: &Loader<R>) {
        let start = Instant::now();
        while loader.pending() > 0 {
            assert!(start.elapsed() < TIMEOUT, "loader never went idle");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// One worker, already busy with "gate" (at `priority`) until the returned sender fires or is dropped.
    fn gated(priority: Priority) -> (Loader<Priority>, Sender<()>, u64) {
        let (open, gate): (Sender<()>, Receiver<()>) = channel();
        let (started_tx, started) = channel();
        let sync = Mutex::new((gate, started_tx));
        let loader = Loader::new(1, move |path, prio| {
            if path == Path::new("gate") {
                let sync = lock(&sync);
                let _ = sync.1.send(());
                let _ = sync.0.recv_timeout(TIMEOUT);
            }
            prio
        });
        let ticket = loader.request(p("gate"), priority);
        started.recv_timeout(TIMEOUT).unwrap();
        (loader, open, ticket)
    }

    fn names<R>(done: &[Completed<R>]) -> Vec<&str> {
        done.iter().map(|c| c.path.to_str().unwrap()).collect()
    }

    /// Workers that hold every job until told to go on, and report how many ran at once.
    struct Held {
        loader: Loader<()>,
        release: Sender<()>,
        started: Receiver<String>,
        peak: Arc<AtomicUsize>,
    }

    fn held(threads: usize) -> Held {
        let (release, gate) = channel::<()>();
        let (started_tx, started) = channel();
        let sync = Mutex::new(started_tx);
        let gate = Mutex::new(gate);
        let (now, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let peak_seen = peak.clone();
        let loader = Loader::new(threads, move |path: &Path, _| {
            peak_seen.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            let _ = lock(&sync).send(path.to_string_lossy().into_owned());
            // One release lets one job finish.
            let waited = Instant::now();
            while lock(&gate).try_recv().is_err() && waited.elapsed() < TIMEOUT {
                thread::sleep(Duration::from_millis(1));
            }
            now.fetch_sub(1, Ordering::SeqCst);
        });
        Held { loader, release, started, peak }
    }

    #[test]
    fn nothing_starts_beside_the_picture_on_screen() {
        let h = held(4);
        h.loader.request(p("shown"), Current);
        assert_eq!(h.started.recv_timeout(TIMEOUT).unwrap(), "shown");
        for name in ["next", "previous", "thumb"] {
            h.loader.request(p(name), if name == "thumb" { Thumbnail } else { Neighbor });
        }
        // Three idle workers, three queued jobs, and still nothing may start.
        assert!(h.started.recv_timeout(Duration::from_millis(150)).is_err());
        h.release.send(()).unwrap();
        let mut after: Vec<_> = (0..3).map(|_| h.started.recv_timeout(TIMEOUT).unwrap()).collect();
        after.sort();
        assert_eq!(after, ["next", "previous", "thumb"]);
        (0..3).for_each(|_| h.release.send(()).unwrap());
        wait_idle(&h.loader);
    }

    #[test]
    fn neighbours_are_decoded_a_few_at_a_time_and_thumbnails_fill_the_rest() {
        let h = held(8);
        for i in 0..6 {
            h.loader.request(p(&format!("n{i}")), Neighbor);
        }
        let first: Vec<_> = (0..NEIGHBORS_AT_ONCE).map(|_| h.started.recv_timeout(TIMEOUT).unwrap()).collect();
        assert!(h.started.recv_timeout(Duration::from_millis(150)).is_err(), "a third neighbour started: {first:?}");
        // A thumbnail is not held back by the neighbours.
        h.loader.request(p("thumb"), Thumbnail);
        assert_eq!(h.started.recv_timeout(TIMEOUT).unwrap(), "thumb");
        // The picture the user turns to goes first, whatever is waiting.
        h.loader.request(p("shown"), Current);
        assert_eq!(h.started.recv_timeout(TIMEOUT).unwrap(), "shown");
        (0..9).for_each(|_| h.release.send(()).unwrap());
        wait_idle(&h.loader);
        assert_eq!(h.loader.poll().len(), 8);
        assert!(h.peak.load(Ordering::SeqCst) <= NEIGHBORS_AT_ONCE + 2);
    }

    #[test]
    fn one_worker_stays_free_for_the_picture_the_user_turns_to() {
        let h = held(4);
        for i in 0..6 {
            h.loader.request(p(&format!("t{i}")), Thumbnail);
        }
        (0..3).for_each(|_| drop(h.started.recv_timeout(TIMEOUT).unwrap()));
        assert!(h.started.recv_timeout(Duration::from_millis(150)).is_err(), "thumbnails took every worker");
        h.loader.request(p("shown"), Current);
        assert_eq!(h.started.recv_timeout(TIMEOUT).unwrap(), "shown");
        (0..7).for_each(|_| h.release.send(()).unwrap());
        wait_idle(&h.loader);
        assert_eq!(h.loader.poll().len(), 7);
    }

    #[test]
    fn held_background_jobs_wait_and_the_shown_picture_does_not() {
        let h = held(4);
        h.loader.hold_background(true);
        h.loader.request(p("next"), Neighbor);
        h.loader.request(p("thumb"), Thumbnail);
        assert!(h.started.recv_timeout(Duration::from_millis(150)).is_err());
        h.loader.request(p("shown"), Current);
        assert_eq!(h.started.recv_timeout(TIMEOUT).unwrap(), "shown");
        h.release.send(()).unwrap();
        assert!(h.started.recv_timeout(Duration::from_millis(150)).is_err());
        h.loader.hold_background(false);
        let mut rest = [h.started.recv_timeout(TIMEOUT).unwrap(), h.started.recv_timeout(TIMEOUT).unwrap()];
        rest.sort();
        assert_eq!(rest, ["next", "thumb"]);
        (0..2).for_each(|_| h.release.send(()).unwrap());
        wait_idle(&h.loader);
    }

    #[test]
    fn a_neighbour_the_user_turns_to_holds_the_others_back() {
        let h = held(4);
        h.loader.request(p("a"), Neighbor);
        assert_eq!(h.started.recv_timeout(TIMEOUT).unwrap(), "a");
        // The user lands on the picture that is already decoding: it now counts as the one on screen.
        h.loader.request(p("a"), Current);
        h.loader.request(p("b"), Neighbor);
        assert!(h.started.recv_timeout(Duration::from_millis(150)).is_err());
        h.release.send(()).unwrap();
        assert_eq!(h.started.recv_timeout(TIMEOUT).unwrap(), "b");
        h.release.send(()).unwrap();
        wait_idle(&h.loader);
    }

    #[test]
    fn results_arrive_with_their_tickets() {
        let loader = Loader::new(4, |path: &Path, _| path.to_string_lossy().len());
        let mut tickets: Vec<_> =
            (0..50).map(|i| p(&"x".repeat(i + 1))).map(|n| (loader.request(n.clone(), Neighbor), n)).collect();
        let mut done: Vec<_> = collect(&loader, 50)
            .into_iter()
            .map(|c| {
                assert_eq!(c.result, c.path.to_str().unwrap().len());
                (c.ticket, c.path)
            })
            .collect();
        tickets.sort();
        done.sort();
        assert_eq!(done, tickets);
        assert_eq!(loader.pending(), 0);
        assert!(loader.poll().is_empty());
    }

    #[test]
    fn highest_priority_then_newest_first() {
        let (loader, open, _) = gated(Current);
        for (name, prio) in
            [("t1", Thumbnail), ("n1", Neighbor), ("c1", Current), ("t2", Thumbnail), ("n2", Neighbor), ("c2", Current)]
        {
            loader.request(p(name), prio);
        }
        open.send(()).unwrap();
        assert_eq!(names(&collect(&loader, 7)), ["gate", "c2", "c1", "n2", "n1", "t2", "t1"]);
    }

    #[test]
    fn queued_duplicates_merge_and_raise_priority() {
        let (loader, open, _) = gated(Current);
        let a = loader.request(p("a"), Thumbnail);
        let b = loader.request(p("b"), Neighbor);
        assert_ne!(a, b);
        assert_eq!(loader.request(p("a"), Current), a);
        assert_eq!(loader.request(p("a"), Thumbnail), a);
        assert_eq!(loader.pending(), 3);
        open.send(()).unwrap();
        let done = collect(&loader, 3);
        assert_eq!(names(&done), ["gate", "a", "b"]);
        assert_eq!((done[1].ticket, done[1].priority, done[1].result), (a, Current, Current));
    }

    #[test]
    fn repeating_a_request_makes_it_most_recent() {
        let (loader, open, _) = gated(Current);
        for name in ["a", "b", "a"] {
            loader.request(p(name), Neighbor);
        }
        open.send(()).unwrap();
        assert_eq!(names(&collect(&loader, 3)), ["gate", "a", "b"]);
    }

    #[test]
    fn running_full_decode_is_joined() {
        let (loader, open, ticket) = gated(Neighbor);
        assert_eq!(loader.request(p("gate"), Current), ticket);
        assert_eq!(loader.pending(), 1);
        open.send(()).unwrap();
        assert_eq!(collect(&loader, 1)[0].priority, Current);
        assert_ne!(loader.request(p("gate"), Current), ticket);
        drop(open);
    }

    #[test]
    fn running_thumbnail_does_not_swallow_a_full_decode() {
        let (loader, open, ticket) = gated(Thumbnail);
        assert_eq!(loader.request(p("gate"), Thumbnail), ticket);
        let full = loader.request(p("gate"), Current);
        assert_ne!(full, ticket);
        assert_eq!(loader.pending(), 2);
        drop(open);
        let done = collect(&loader, 2);
        assert_eq!((done[0].ticket, done[0].result), (ticket, Thumbnail));
        assert_eq!((done[1].ticket, done[1].result), (full, Current));
    }

    #[test]
    fn cancel_drops_only_queued_jobs() {
        let (loader, open, _) = gated(Thumbnail);
        loader.request(p("a"), Thumbnail);
        loader.request(p("b"), Thumbnail);
        loader.request(p("c"), Neighbor);
        loader.cancel_queued(&|path, prio| prio > Thumbnail || path == Path::new("b"));
        assert!(!loader.is_pending(Path::new("a")));
        assert!(loader.is_pending(Path::new("b")));
        assert!(loader.is_pending(Path::new("gate")));
        assert_eq!(loader.pending(), 3);
        open.send(()).unwrap();
        assert_eq!(names(&collect(&loader, 3)), ["gate", "c", "b"]);
        loader.request(p("a"), Thumbnail);
        assert_eq!(names(&collect(&loader, 1)), ["a"]);
    }

    #[test]
    fn waker_runs_after_the_result_is_pollable() {
        let loader = Arc::new(Loader::new(1, |_: &Path, _| ()));
        let (tx, rx) = channel();
        let weak = Arc::downgrade(&loader);
        loader.set_waker(move || {
            let polled = weak.upgrade().map_or(0, |l| l.poll().len());
            let _ = tx.send(polled);
        });
        for name in ["a", "b"] {
            loader.request(p(name), Current);
            assert_eq!(rx.recv_timeout(TIMEOUT), Ok(1));
        }
    }

    #[test]
    fn drop_skips_the_queue_and_does_not_hang() {
        let ran = Arc::new(AtomicUsize::new(0));
        let counter = ran.clone();
        let (started_tx, started) = channel();
        let started_tx = Mutex::new(started_tx);
        let loader = Loader::new(2, move |_: &Path, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            let _ = lock(&started_tx).send(());
            thread::sleep(Duration::from_millis(100));
        });
        for i in 0..200 {
            loader.request(p(&i.to_string()), Thumbnail);
        }
        started.recv_timeout(TIMEOUT).unwrap();
        let start = Instant::now();
        drop(loader);
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(ran.load(Ordering::SeqCst) < 100);
        drop(Loader::new(8, |_: &Path, _| ()));
    }

    #[test]
    fn panics_in_work_and_waker_are_survived() {
        let loader = Loader::new(1, |path: &Path, _| {
            assert!(path != Path::new("bad"), "expected test panic");
        });
        loader.set_waker(|| panic!("expected test panic"));
        loader.request(p("bad"), Current);
        wait_idle(&loader);
        assert!(!loader.is_pending(Path::new("bad")));
        assert!(loader.poll().is_empty());
        for name in ["a", "b"] {
            loader.request(p(name), Current);
            assert_eq!(names(&collect(&loader, 1)), [name]);
        }
    }

    #[test]
    fn zero_threads_still_works() {
        let loader = Loader::new(0, |_: &Path, _| 7);
        loader.request(p("a"), Current);
        assert_eq!(collect(&loader, 1)[0].result, 7);
        assert!((2..=8).contains(&default_threads()));
    }
}
