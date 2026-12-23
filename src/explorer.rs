//! Calls into Explorer, which may stop answering: cancelled after a while, then left alone for a moment.

use std::time::{Duration, Instant};

/// How long a call may take. A new Explorer's first answers take up to a second or two.
const WAIT: Duration = Duration::from_secs(2);
/// While Explorer does not answer: wingspan's thread is held up a third of the time at most.
const WAIT_AGAIN: Duration = Duration::from_millis(500);
const PAUSE: Duration = Duration::from_secs(1);

/// Whether Explorer answers, by the calls made.
#[derive(Debug, Default, Clone, Copy)]
pub struct Patience {
    /// When the last call ran out of time.
    late: Option<Instant>,
}

impl Patience {
    pub const fn new() -> Patience {
        Patience { late: None }
    }

    /// How long a call may take now; `None`: none is made yet.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        match self.late {
            None => Some(WAIT),
            Some(late) => (now.saturating_duration_since(late) >= PAUSE).then_some(WAIT_AGAIN),
        }
    }

    pub fn ended(&mut self, late: bool, now: Instant) {
        self.late = late.then_some(now);
    }
}

#[cfg(windows)]
pub use asking::{ask, fresh, guard_this_thread, ran_late, silent};

#[cfg(windows)]
mod asking {
    use std::cell::Cell;
    use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};

    use windows::Win32::System::Com::{
        CoCancelCall, CoDisableCallCancellation, CoEnableCallCancellation,
    };
    use windows::Win32::System::Threading::GetCurrentThreadId;

    use super::Patience;
    use crate::log;

    /// One [`ask`] may hold several COM calls: each next one is cancelled too.
    const CANCEL_EVERY: Duration = Duration::from_millis(50);

    /// The call under way.
    struct Call {
        thread: u32,
        until: Instant,
        logged: bool,
    }

    static CALL: Mutex<Option<Call>> = Mutex::new(None);
    static CHANGED: Condvar = Condvar::new();

    thread_local! {
        /// `None`: this thread waits as long as it takes (the keeper).
        static PATIENCE: Cell<Option<Patience>> = const { Cell::new(None) };
    }

    fn call_now() -> MutexGuard<'static, Option<Call>> {
        CALL.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// From now on this thread's calls are cancelled when Explorer does not answer; for one thread only.
    pub fn guard_this_thread() {
        let spawned = std::thread::Builder::new()
            .name("explorer".to_owned())
            .spawn(watch);
        match spawned {
            Ok(_) => PATIENCE.set(Some(Patience::new())),
            Err(e) => log!("explorer: no thread to cancel calls: {e}"),
        }
    }

    /// `None`: not asked, Explorer did not answer a moment ago.
    pub fn ask<T>(call: impl FnOnce() -> T) -> Option<T> {
        let Some(mut patience) = PATIENCE.get() else {
            return Some(call());
        };
        let begun = Instant::now();
        let until = begun + patience.wait(begun)?;
        let was_silent = patience.late.is_some();
        // SAFETY: plain calls on this thread, in the MTA (`main`); disabled again below.
        let enabled = unsafe {
            *call_now() = Some(Call {
                thread: GetCurrentThreadId(),
                until,
                logged: was_silent,
            });
            CoEnableCallCancellation(None)
        };
        CHANGED.notify_one();
        let answer = call();
        *call_now() = None;
        if enabled.is_ok() {
            // SAFETY: as above.
            let _ = unsafe { CoDisableCallCancellation(None) };
        }
        let now = Instant::now();
        patience.ended(now >= until, now);
        PATIENCE.set(Some(patience));
        if was_silent && now < until {
            log!("explorer: answers again");
        }
        Some(answer)
    }

    /// Explorer did not answer a moment ago: [`ask`] would not ask it.
    pub fn silent() -> bool {
        PATIENCE
            .get()
            .is_some_and(|p| p.wait(Instant::now()).is_none())
    }

    /// As if a call had just run out of time (the tests' `WINGSPAN_TEST_NO_ANSWER`).
    pub fn ran_late() {
        if let Some(mut patience) = PATIENCE.get() {
            patience.ended(true, Instant::now());
            PATIENCE.set(Some(patience));
        }
    }

    /// A new Explorer: nothing known against it.
    pub fn fresh() {
        PATIENCE.set(PATIENCE.get().map(|_| Patience::new()));
    }

    fn watch() {
        let mut call = call_now();
        loop {
            let Some(late) = call.as_mut() else {
                call = CHANGED.wait(call).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let mut wait = late.until.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                // SAFETY: a plain call; under the lock, so never for a later call of that thread.
                let cancelled = unsafe { CoCancelCall(late.thread, 0) };
                if !std::mem::replace(&mut late.logged, true) {
                    log!(
                        "explorer: no answer in {} ms; cancelled: {}",
                        super::WAIT.as_millis(),
                        cancelled.map_or_else(|e| e.to_string(), |()| "yes".to_owned())
                    );
                }
                wait = CANCEL_EVERY;
            }
            (call, _) = CHANGED
                .wait_timeout(call, wait)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_explorer_holds_wingspan_up_once_then_a_third_of_the_time() {
        let now = Instant::now();
        let mut patience = Patience::new();
        assert_eq!(patience.wait(now), Some(WAIT));
        patience.ended(false, now);
        assert_eq!(patience.wait(now), Some(WAIT));
        patience.ended(true, now);
        // The other windows of the same change do not wait too.
        assert_eq!(patience.wait(now), None);
        assert_eq!(patience.wait(now + PAUSE / 2), None);
        assert_eq!(patience.wait(now + PAUSE), Some(WAIT_AGAIN));
        patience.ended(true, now + PAUSE + WAIT_AGAIN);
        assert_eq!(patience.wait(now + PAUSE + WAIT_AGAIN), None);
        assert_eq!(
            patience.wait(now + 2 * PAUSE + WAIT_AGAIN),
            Some(WAIT_AGAIN)
        );
        assert!(WAIT_AGAIN * 3 <= PAUSE + WAIT_AGAIN);
    }

    #[test]
    fn an_answer_ends_the_pause() {
        let now = Instant::now();
        let mut patience = Patience::new();
        patience.ended(true, now);
        patience.ended(false, now + PAUSE);
        assert_eq!(patience.wait(now + PAUSE), Some(WAIT));
    }
}
