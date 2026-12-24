//! Ends a robind whose main loop is stuck. One thread does all the work, so a loop that never ends would leave Robin
//! deaf until the user quits it. The app starts robind again after any exit.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The longest known work on the main thread takes well under a second.
pub const EVERY: Duration = Duration::from_secs(1);
pub const MISSED: u32 = 15;

/// Calls `stuck` once when the calling thread's tasks did not run for `missed` checks in a row, one check per `every`.
/// Checks are counted, not time: they stop with the Mac asleep. Call it inside a `LocalSet`.
pub fn start(every: Duration, missed: u32, stuck: impl FnOnce() + Send + 'static) {
    let beats = Arc::new(AtomicU64::new(0));
    let seen = Arc::downgrade(&beats);
    tokio::task::spawn_local(async move {
        loop {
            beats.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(every / 2).await;
        }
    });
    std::thread::spawn(move || {
        let (mut last, mut still) = (0, 0);
        loop {
            std::thread::sleep(every);
            // The loop ended: robind is on its way out.
            let Some(now) = seen.upgrade().map(|b| b.load(Ordering::Relaxed)) else { return };
            still = if now == last { still + 1 } else { 0 };
            last = now;
            if still >= missed {
                return stuck();
            }
        }
    });
}

/// Leaves at once: whatever the stuck thread holds (a lock, the board) cannot be waited for.
pub fn exit() {
    crate::sign_in::end_running();
    let m = b"robind: the main loop is stuck, exiting so the app starts a new one\n";
    // SAFETY: writes a static buffer to stderr, then ends the process without running exit handlers.
    unsafe {
        libc::write(2, m.as_ptr().cast(), m.len());
        libc::_exit(70);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[tokio::test(flavor = "current_thread")]
    async fn a_blocked_loop_is_reported_and_a_busy_one_is_not() {
        tokio::task::LocalSet::new().run_until(async {
            let (tx, rx) = mpsc::channel();
            start(Duration::from_millis(20), 5, move || tx.send(()).unwrap());
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(10));
                tokio::task::yield_now().await;
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            assert!(rx.try_recv().is_err(), "busy, but not stuck");
            assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok(), "this blocks the thread");
        }).await;
    }
}
