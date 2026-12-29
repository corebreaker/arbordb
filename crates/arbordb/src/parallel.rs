//! Spreading a batch of independent, CPU-bound jobs across threads — the `parallel` feature.
//!
//! The only batches worth it seal a-nodes under `permissions`, an Ed25519 signature each,
//! so this module is compiled only with both features.
//!
//! A batch runs on threads spawned for it and joined before it returns, never on a pool shared with the application.
//! Every batch runs while its transaction holds the database's write lock, and the application's writers,
//! waiting on that lock as jobs of such a pool, could take every one of its threads and leave the batch none.
//! A spawned thread costs some tens of microseconds, so a batch takes only as many as its jobs keep busy.

use std::{
    num::NonZeroUsize,
    panic,
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
    thread,
};

/// How many threads the machine runs at once, read once: asking may cost a system call or a cgroup lookup.
fn available() -> usize {
    static AVAILABLE: OnceLock<usize> = OnceLock::new();

    *AVAILABLE.get_or_init(|| thread::available_parallelism().map_or(1, NonZeroUsize::get))
}

/// Applies `job` to each of `items` and returns the results in `items` order.
///
/// The batch is spread across as many threads as give each at least `per_thread` items, the calling thread among them;
/// one too small for two threads runs on the calling thread alone. A `per_thread` of 0 counts as 1.
/// A thread the system refuses to spawn leaves its share to the others, so the batch always completes,
/// and a panicking job resumes its panic on the calling thread.
pub(crate) fn map<T, R>(items: &[T], per_thread: usize, job: impl Fn(&T) -> R + Sync) -> Vec<R>
where
    T: Sync,
    R: Send, {
    let threads = available().min(items.len() / per_thread.max(1));
    if threads < 2 {
        return items.iter().map(job).collect();
    }

    // Each thread claims the next unclaimed item until none is left, so a faster core simply takes more of them.
    //
    // `work` captures shared references alone, which makes it `Copy`: each helper thread is handed a copy by value,
    // and the calling thread then runs the original (clippy wants the value rather than a borrow while it is `Copy`).
    // Should `work` ever own some state, lend it to the helpers as `&work` instead of handing each a clone,
    // which would give every thread a state of its own.
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else {
                break done;
            };

            done.push((index, job(item)));
        }
    };

    let parts = thread::scope(|scope| {
        let mut helpers = Vec::with_capacity(threads - 1);
        // Stop spawning once every item is claimed: a thread started now would find nothing left to do.
        // Whether that happens is a race: a `break` on its own line would be covered in some runs of the tests alone.
        for _ in (1..threads).take_while(|_| next.load(Ordering::Relaxed) < items.len()) {
            // Hands this helper a copy of `work`: see why it must stay `Copy` where it is defined.
            // One the system refuses to start leaves its share to the others.
            helpers.extend(thread::Builder::new().spawn_scoped(scope, work).ok());
        }

        let mut parts = vec![work()];
        for helper in helpers {
            parts.push(helper.join().unwrap_or_else(|payload| panic::resume_unwind(payload)));
        }

        parts
    });

    let mut results: Vec<Option<R>> = items.iter().map(|_| None).collect();
    for (index, result) in parts.into_iter().flatten() {
        results[index] = Some(result);
    }

    results
        .into_iter()
        .map(|result| result.expect("every item is claimed by exactly one thread"))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, sync::Mutex, time::Duration};

    use super::*;

    #[test]
    fn results_come_back_in_item_order_whatever_the_batch_size() {
        // An empty batch, one too small for two threads, and one spread across every thread the machine runs.
        for len in [0usize, 1, 7, 1_000] {
            let items: Vec<usize> = (0..len).collect();

            assert_eq!(
                map(&items, 4, |item| item * 3),
                (0..len).map(|item| item * 3).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn every_item_is_processed_exactly_once() {
        let items: Vec<usize> = (0..500).collect();
        let seen = Mutex::new(Vec::new());

        map(&items, 1, |item| seen.lock().unwrap().push(*item));

        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.len(), items.len());
        assert_eq!(seen.into_iter().collect::<HashSet<_>>().len(), items.len());
    }

    #[test]
    fn a_large_batch_is_spread_across_threads() {
        // Each job takes long enough for the spawned threads to start before the calling thread drains the batch.
        let items: Vec<u64> = (0..64).collect();
        let threads = Mutex::new(HashSet::new());

        map(&items, 1, |_| {
            threads.lock().unwrap().insert(thread::current().id());
            thread::sleep(Duration::from_millis(2));
        });

        // A machine running a single thread at once keeps the whole batch on the calling thread.
        let expected = available().min(2);
        assert!(threads.into_inner().unwrap().len() >= expected);
    }

    #[test]
    #[should_panic(expected = "a failing job")]
    fn a_panicking_job_panics_the_caller() {
        let items: Vec<usize> = (0..64).collect();

        map(&items, 1, |item| {
            if *item == 40 {
                panic!("a failing job");
            }
        });
    }
}
