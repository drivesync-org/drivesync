//! Capture epochs. A confirmed effect starts a new epoch, and evidence collected before it
//! cannot decide what follows it. An effect that only projects remote items locally leaves
//! the remote replica as it was, so remote evidence stays current across it: that spares
//! a remote round, and every item's redelivery, after each projected item.
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

/// Starts a new epoch and returns it. Unless the effect left the remote replica unchanged,
/// remote evidence collected before it stops being current too. The remote requirement is
/// raised before the epoch becomes visible, so whoever reads the new epoch also reads it.
pub(super) fn advance(capture: &AtomicU64, remote: &AtomicU64, remote_changed: bool) -> u64 {
    loop {
        let current = capture.load(SeqCst);
        let next = current + 1;
        if remote_changed {
            remote.fetch_max(next, SeqCst);
        }
        if capture
            .compare_exchange(current, next, SeqCst, SeqCst)
            .is_ok()
        {
            return next;
        }
    }
}

/// The newest epoch for which remote evidence collected in `collected` is current.
pub(crate) fn remote_current_through(
    capture: &AtomicU64,
    remote: &AtomicU64,
    collected: u64,
) -> u64 {
    let epoch = capture.load(SeqCst);
    if collected >= remote.load(SeqCst) {
        epoch.max(collected)
    } else {
        collected
    }
}

/// The oldest remote collection epoch still current at `epoch`.
pub(super) fn remote_required(remote: &AtomicU64, epoch: u64) -> u64 {
    epoch.min(remote.load(SeqCst))
}

/// Marks a File's remote evidence current through the present epoch when no effect since
/// its collection may have changed the remote replica.
pub(crate) fn settle_remote(
    capture: &AtomicU64,
    remote: &AtomicU64,
    file: &mut crate::detectors::File,
) {
    if let Some(collected) = file.observations.remote_epoch {
        file.observations.remote_epoch = Some(remote_current_through(capture, remote, collected));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_projections_keep_remote_evidence_current() {
        let capture = AtomicU64::new(0);
        let remote = AtomicU64::new(0);
        // Remote evidence collected in epoch 1, after a remote-changing effect.
        assert_eq!(advance(&capture, &remote, true), 1);
        assert_eq!(remote_current_through(&capture, &remote, 1), 1);
        // Local projections start epochs 2 and 3 without touching the remote replica.
        assert_eq!(advance(&capture, &remote, false), 2);
        assert_eq!(advance(&capture, &remote, false), 3);
        assert_eq!(remote_current_through(&capture, &remote, 1), 3);
        assert_eq!(remote_required(&remote, 3), 1);
        // Evidence older than the last remote-changing effect stays old.
        assert_eq!(remote_current_through(&capture, &remote, 0), 0);
        // A remote-changing effect makes epoch-1 evidence stale again.
        assert_eq!(advance(&capture, &remote, true), 4);
        assert_eq!(remote_current_through(&capture, &remote, 1), 1);
        assert_eq!(remote_required(&remote, 4), 4);
        assert_eq!(remote_current_through(&capture, &remote, 4), 4);
    }
}
