//! File stability detection.
//!
//! A file is considered stable (finished being written/downloaded) when its
//! size and modification time remain unchanged across two polls separated by
//! a settling window. Files that are still growing are not sorted.

use std::path::Path;
use std::time::{Duration, SystemTime};

/// Configuration for stability detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StabilityConfig {
    /// Minimum time the file's size and mtime must be unchanged.
    pub settle_window: Duration,
    /// Maximum time to wait for a file to become stable before giving up.
    pub timeout: Duration,
    /// Poll interval between stability checks.
    pub poll_interval: Duration,
}

impl Default for StabilityConfig {
    fn default() -> Self {
        Self {
            settle_window: Duration::from_secs(2),
            timeout: Duration::from_secs(60),
            poll_interval: Duration::from_millis(500),
        }
    }
}

/// Result of a stability check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stability {
    /// File is stable and safe to process.
    Stable,
    /// File is still changing; keep polling.
    Unstable,
    /// File could not be stat'ed (may be locked or missing).
    Unavailable,
    /// Timeout exceeded waiting for stability.
    TimedOut,
}

/// Snapshot of a file's size and modification time.
#[derive(Debug, Clone, Copy)]
struct FileSnapshot {
    size: u64,
    mtime: SystemTime,
}

/// Poll a file for stability. Returns `Stable` when two consecutive snapshots
/// (separated by `settle_window`) agree on size and mtime.
///
/// `check` is called repeatedly by the caller (typically the watcher worker
/// loop) until it returns something other than `Unstable`.
pub fn poll_stability(
    path: &Path,
    config: StabilityConfig,
    elapsed: Duration,
) -> Stability {
    poll_until(path, config, elapsed, &|| false)
}

pub(crate) fn poll_until(
    path: &Path,
    config: StabilityConfig,
    mut elapsed: Duration,
    stopped: &dyn Fn() -> bool,
) -> Stability {
    let mut last = match snapshot(path) {
        Ok(s) => s,
        Err(_) => return Stability::Unavailable,
    };

    let mut settled_since: Option<SystemTime> = None;

    loop {
        if stopped() { return Stability::Unstable; }
        if elapsed >= config.timeout {
            return Stability::TimedOut;
        }

        std::thread::sleep(config.poll_interval);
        elapsed += config.poll_interval;

        let current = match snapshot(path) {
            Ok(s) => s,
            // File deleted or locked while we were waiting: treat as
            // unavailable; caller decides whether to retry or skip.
            Err(_) => return Stability::Unavailable,
        };

        if current.size == last.size && current.mtime == last.mtime {
            let settled = settled_since.get_or_insert_with(SystemTime::now);
            if settled.elapsed().unwrap_or(Duration::ZERO) >= config.settle_window {
                return Stability::Stable;
            }
        } else {
            settled_since = None;
        }

        last = current;
    }
}

/// Take a single snapshot of size + mtime.
fn snapshot(path: &Path) -> std::io::Result<FileSnapshot> {
    let meta = std::fs::metadata(path)?;
    Ok(FileSnapshot {
        size: meta.len(),
        mtime: meta.modified()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::time::Duration;

    #[test]
    fn stable_file_reports_stable() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("stable.txt").to_path_buf();
        File::create(&path).unwrap();

        // Config with zero settle window and tiny timeout for a fast test.
        let config = StabilityConfig {
            settle_window: Duration::from_millis(50),
            timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(50),
        };
        // elapsed starts at 0; first poll_interval sleep happens inside.
        match poll_stability(&path, config, Duration::ZERO) {
            Stability::Stable => {}
            other => panic!("expected Stable, got {:?}", other),
        }
    }

    #[test]
    fn unavailable_for_missing_file() {
        let config = StabilityConfig::default();
        match poll_stability(Path::new("does-not-exist-xyz"), config, Duration::ZERO) {
            Stability::Unavailable => {}
            other => panic!("expected Unavailable, got {:?}", other),
        }
    }
}
