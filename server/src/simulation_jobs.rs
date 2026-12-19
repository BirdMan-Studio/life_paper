use std::{
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

// Each world already has a commit thread. Only lend out extra threads, never
// wait for another world to release one. Both simulation phases share the cap.
static HELPERS: LazyLock<AtomicUsize> = LazyLock::new(|| {
    AtomicUsize::new(
        thread::available_parallelism()
            .map_or(1, usize::from)
            .min(6)
            - 1,
    )
});

struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        HELPERS.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn for_each<T: Send>(
    jobs: impl ExactSizeIterator<Item = T> + Send,
    run: impl Fn(T) + Sync,
) {
    if jobs.len() < 2 || HELPERS.load(Ordering::Relaxed) == 0 {
        jobs.for_each(run);
        return;
    }
    let count = jobs.len().min(6);
    let queue = Mutex::new(jobs);
    let drain = || loop {
        let job = queue.lock().unwrap().next();
        let Some(job) = job else { break };
        run(job);
    };
    thread::scope(|scope| {
        for _ in 1..count {
            if HELPERS
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_err()
            {
                break;
            }
            let permit = Permit;
            let drain = &drain;
            if thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let _permit = permit;
                    drain();
                })
                .is_err()
            {
                break;
            }
        }
        drain();
    });
}
