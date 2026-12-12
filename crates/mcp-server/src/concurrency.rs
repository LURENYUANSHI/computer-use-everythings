use std::sync::Arc;

use dashmap::DashMap;
use tokio::sync::{Mutex, OwnedMutexGuard};

const MAX_TRACKED_APP_LOCKS: usize = 256;

/// Three-tier Tokio concurrency lock manager:
/// - Tier 1 (Lock-Free): Multi-window CDP queries, Shell, IM, offline read-only metadata.
/// - Tier 2 (Per-App Serial): `DashMap<TargetId, Arc<Mutex<()>>>` — serializes operations on the
///   same window/app/Excel workbook while letting distinct targets run in true parallel.
///   Idle entries are automatically evicted so the map stays bounded.
/// - Tier 3 (Global Serial): Single `Arc<Mutex<()>>` — exclusively guards physical mouse/keyboard,
///   OS clipboard, and foreground window focus changes.
///
/// Canonical lock acquisition order to prevent deadlocks:
/// Always acquire Tier-2 (`lock_app`) BEFORE Tier-3 (`lock_global_input`).
#[derive(Clone, Default)]
pub struct ConcurrencyManager {
    per_app: Arc<DashMap<String, Arc<Mutex<()>>>>,
    global_input: Arc<Mutex<()>>,
}

impl ConcurrencyManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires the Tier-2 serial lock for a specific application, window, or canonical workbook path.
    pub async fn lock_app(&self, target_id: &str) -> OwnedMutexGuard<()> {
        let key = target_id.trim().to_ascii_lowercase();
        let mutex = self
            .per_app
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();

        if self.per_app.len() > MAX_TRACKED_APP_LOCKS {
            self.evict_idle_locks();
        }
        mutex.lock_owned().await
    }

    /// Evicts any Tier-2 locks not currently held or awaited by any task (`Arc::strong_count == 1`).
    pub fn evict_idle_locks(&self) {
        self.per_app.retain(|_, v| Arc::strong_count(v) > 1);
    }

    /// Acquires the Tier-3 global exclusive lock for real HID input, clipboard, or focus switches.
    pub async fn lock_global_input(&self) -> OwnedMutexGuard<()> {
        self.global_input.clone().lock_owned().await
    }

    pub fn tracked_app_locks(&self) -> usize {
        self.evict_idle_locks();
        self.per_app.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn distinct_apps_run_in_parallel_while_same_app_serializes() {
        let mgr = ConcurrencyManager::new();

        // Two distinct targets should NOT block each other
        let start = Instant::now();
        let m1 = mgr.clone();
        let m2 = mgr.clone();
        let t1 = tokio::spawn(async move {
            let _g = m1.lock_app("antigravity").await;
            tokio::time::sleep(Duration::from_millis(60)).await;
        });
        let t2 = tokio::spawn(async move {
            let _g = m2.lock_app("claude-desktop").await;
            tokio::time::sleep(Duration::from_millis(60)).await;
        });
        let _ = tokio::join!(t1, t2);
        assert!(start.elapsed() < Duration::from_millis(110));

        // Same target MUST serialize (even with whitespace/casing differences)
        let start_same = Instant::now();
        let m3 = mgr.clone();
        let m4 = mgr.clone();
        let t3 = tokio::spawn(async move {
            let _g = m3.lock_app(" Excel ").await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        });
        let t4 = tokio::spawn(async move {
            let _g = m4.lock_app("excel").await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        });
        let _ = tokio::join!(t3, t4);
        assert!(start_same.elapsed() >= Duration::from_millis(95));

        // Idle locks are evicted cleanly
        assert_eq!(mgr.tracked_app_locks(), 0);
    }
}
