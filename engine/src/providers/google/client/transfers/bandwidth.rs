//! Aggregate pacing of media bytes, shared by every clone of one client.
//!
//! Each direction keeps a virtual clock: a block of `n` bytes advances it by
//! `n / rate`, and the next block waits until the clock is reached. Concurrent
//! transfers therefore share one rate. Waiting happens between blocks of an
//! active transfer; metadata and authentication requests never pass here.
use std::{
    num::NonZeroU64,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::Duration,
};
use tokio::time::Instant;

#[derive(Debug, Default)]
pub(crate) struct Bandwidth {
    pub(crate) download: Pacer,
    pub(crate) upload: Pacer,
}

#[derive(Debug, Default)]
pub(crate) struct Pacer {
    /// Bytes per second; zero means unlimited.
    rate: AtomicU64,
    next: Mutex<Option<Instant>>,
}

impl Pacer {
    /// Applies a new rate to the next block; a running transfer is not restarted.
    pub(crate) fn set(&self, rate: Option<NonZeroU64>) {
        let mut next = self.next.lock().unwrap();
        self.rate
            .store(rate.map_or(0, NonZeroU64::get), Ordering::Relaxed);
        *next = None;
    }

    /// Waits until `bytes` may pass under the current rate.
    pub(crate) async fn take(&self, bytes: usize) {
        let wait = {
            let mut next = self.next.lock().unwrap();
            let rate = self.rate.load(Ordering::Relaxed);
            if rate == 0 || bytes == 0 {
                return;
            }
            let now = Instant::now();
            let start = next.map_or(now, |scheduled| scheduled.max(now));
            *next = Some(start + Duration::from_secs_f64(bytes as f64 / rate as f64));
            start - now
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn concurrent_blocks_share_one_rate() {
        let pacer = std::sync::Arc::new(Pacer::default());
        pacer.set(NonZeroU64::new(1024));
        let started = Instant::now();
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let pacer = pacer.clone();
                tokio::spawn(async move { pacer.take(1024).await })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
        // The first block passes immediately; three more wait one second each.
        assert_eq!(started.elapsed(), Duration::from_secs(3));
    }

    #[tokio::test(start_paused = true)]
    async fn unlimited_and_changed_rates_apply_to_the_next_block() {
        let pacer = Pacer::default();
        let started = Instant::now();
        pacer.take(1 << 30).await;
        assert_eq!(started.elapsed(), Duration::ZERO);
        pacer.set(NonZeroU64::new(1));
        pacer.take(1000).await;
        pacer.set(None);
        pacer.take(1000).await;
        assert_eq!(started.elapsed(), Duration::ZERO);
    }
}
