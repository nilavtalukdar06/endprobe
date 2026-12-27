use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use crate::error::{Error, Result};
use crate::models::Id;

const STOP_WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Finished {
    done: Mutex<bool>,
    changed: Condvar,
}

impl Finished {
    fn set(&self) {
        *lock(&self.done) = true;
        self.changed.notify_all();
    }

    fn wait(&self, longest: Duration) {
        let done = lock(&self.done);
        let _ = self
            .changed
            .wait_timeout_while(done, longest, |done| !*done);
    }
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

static JOBS: Mutex<Option<HashMap<Id, Arc<Finished>>>> = Mutex::new(None);

pub fn start(
    id: Id,
    name: &'static str,
    wait_seconds: f64,
    work: impl FnOnce() -> Result<()> + Send + 'static,
    mark_failed: impl FnOnce() -> Result<()> + Send + 'static,
) {
    let finished = Arc::new(Finished::default());
    lock(&JOBS)
        .get_or_insert_default()
        .insert(id, finished.clone());

    let done = finished.clone();
    std::thread::spawn(move || {
        let result = catch_unwind(AssertUnwindSafe(work));
        let result = result.unwrap_or_else(|_| Err(Error::Internal("it panicked".into())));
        if let Err(error) = result {
            eprintln!("{name} {id} broke off: {error}");
            if let Err(error) = mark_failed() {
                eprintln!("Its status could not be saved: {error}");
            }
        }
        lock(&JOBS).get_or_insert_default().remove(&id);
        done.set();
    });
    finished.wait(Duration::from_secs_f64(wait_seconds));
}

pub fn wait_for_stop(id: Id) {
    let job = lock(&JOBS).get_or_insert_default().get(&id).cloned();
    if let Some(job) = job {
        job.wait(STOP_WAIT);
    }
}
