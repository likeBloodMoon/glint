use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::thread;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(100);

/// Runs `work` on every item, on several threads, and returns the results in order.
///
/// `work` reports how many files it handled through its second argument. `tick` receives those numbers on
/// the calling thread, and 0 when nothing happened for a while; returning false stops, with `None`.
pub fn parallel<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T, &dyn Fn(usize)) -> R + Sync,
    tick: &mut dyn FnMut(usize) -> bool,
) -> Option<Vec<R>> {
    let threads = thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8)).min(items.len());
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let (sender, receiver) = channel();

    let mut results = thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                let sender = sender.clone();
                let (next, stop, work) = (&next, &stop, &work);
                scope.spawn(move || {
                    let report = |files| {
                        let _ = sender.send(files);
                    };
                    let mut done = Vec::new();
                    while !stop.load(Ordering::Relaxed) {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        done.push((i, work(item, &report)));
                    }
                    done
                })
            })
            .collect();
        drop(sender);
        loop {
            let files = match receiver.recv_timeout(POLL) {
                Ok(files) => files,
                Err(RecvTimeoutError::Timeout) => 0,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if !stop.load(Ordering::Relaxed) && !tick(files) {
                stop.store(true, Ordering::Relaxed);
            }
        }
        workers.into_iter().filter_map(|w| w.join().ok()).flatten().collect::<Vec<_>>()
    });
    results.sort_unstable_by_key(|(i, _)| *i);
    (!stop.into_inner() && results.len() == items.len()).then(|| results.into_iter().map(|(_, r)| r).collect())
}
