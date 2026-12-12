//! The editor supplies its own threads for large batches of independent
//! front-end questions. Small scripts and single-file loads stay on the
//! requesting worker. At most three extra threads serve the entire editor.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use gcsl2::{Jobs, Sequential};

pub(crate) struct EditorJobs;

static HELPERS: AtomicUsize = AtomicUsize::new(0);

/// Return the slot even if spawning fails or a worker unwinds.
struct Slot;

impl Drop for Slot {
    fn drop(&mut self) {
        HELPERS.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Jobs for EditorJobs {
    fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
        if count < 64 {
            return Sequential.run(count, job);
        }
        let limit = thread::available_parallelism()
            .map_or(1, usize::from)
            .min(4)
            - 1;
        let next = AtomicUsize::new(0);
        let work = || loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= count {
                break;
            }
            job(index);
        };
        thread::scope(|scope| {
            for _ in 0..limit {
                if HELPERS
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                        (n < limit).then_some(n + 1)
                    })
                    .is_err()
                {
                    break;
                }
                let slot = Slot;
                // The caller can always finish the batch if the OS
                // cannot supply another thread.
                if thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let _slot = slot;
                        work();
                    })
                    .is_err()
                {
                    break;
                }
            }
            work();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_batches_visit_each_index_once() {
        thread::scope(|scope| {
            for count in [0, 1, 63, 64, 128, 4096, 4096] {
                scope.spawn(move || {
                    let hits: Vec<_> = (0..count).map(|_| AtomicUsize::new(0)).collect();
                    EditorJobs.run(count, &|i| {
                        hits[i].fetch_add(1, Ordering::Relaxed);
                    });
                    assert!(hits.iter().all(|n| n.load(Ordering::Relaxed) == 1));
                });
            }
        });
    }
}
