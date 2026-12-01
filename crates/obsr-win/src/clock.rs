//! Monotonic ns clock shared by video and audio (os_gettime_ns equivalent).

use std::sync::OnceLock;
use std::time::{Duration, Instant};

static START: OnceLock<Instant> = OnceLock::new();

pub fn now_ns() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Sleep until the given clock time (video_sleep equivalent).
pub fn sleep_until_ns(target: u64) {
    loop {
        let now = now_ns();
        if now >= target {
            return;
        }
        let left = target - now;
        if left > 2_000_000 {
            std::thread::sleep(Duration::from_nanos(left - 1_000_000));
        } else {
            std::thread::yield_now();
        }
    }
}
