//! Filesystem watcher.
//!
//! The design intent is an event-driven watcher (the `notify` crate). The
//! current toolchain cannot build `notify` (its transitive `windows-sys` /
//! `getrandom` deps require a working 64-bit `dlltool` or MSVC Windows SDK,
//! neither available here), so this module implements a **polling-based**
//! watcher with debouncing + stability detection that exposes the same
//! interface. When a working Windows toolchain is available, replace this
//! with `notify` and keep this interface; see docs/ARCHITECTURE.md.
//!
//! The watcher produces `Event`s (created, modified, removed, renamed).
//! Events are deduplicated by path+kind within a debounce window, and files
//! are only handed to the sorter once they pass stability detection (size
//! and mtime unchanged across the settle window).

use crate::error::{CoreError, CoreResult};
use crate::stability::{poll_stability, StabilityConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// A filesystem event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    Created,
    Modified,
    Removed,
    Renamed { from: PathBuf, to: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub kind: EventKind,
    pub path: PathBuf,
    pub timestamp: SystemTime,
}

/// Snapshot of a directory's files: path -> (size, mtime).
type DirSnapshot = BTreeMap<PathBuf, (u64, SystemTime)>;

/// Configuration for the watcher.
#[derive(Debug, Clone)]
pub struct WatcherConfig {
    /// How long to wait after the last event for a path before emitting it.
    pub debounce_window: Duration,
    /// How long to keep emitted event IDs for deduplication.
    pub dedup_ttl: Duration,
    /// Stability config applied to each file before it is sorted.
    pub stability: StabilityConfig,
    /// Poll interval for directory snapshots.
    pub poll_interval: Duration,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            debounce_window: Duration::from_millis(300),
            dedup_ttl: Duration::from_secs(60),
            stability: StabilityConfig::default(),
            poll_interval: Duration::from_secs(1),
        }
    }
}

/// A lightweight, polling-based directory watcher.
///
/// Maintains snapshots of watched directories and emits events for changes.
/// Events pass through a debounce buffer so bursts of events for the same
/// path collapse into a single emission. Files are only considered "ready"
/// once stability detection passes.
///
/// Note: this does not use inotify/ReadDirectoryChangesW. It is correct but
/// uses more CPU than a kernel event watcher; the poll interval is
/// configurable to trade off latency vs. CPU.
pub struct DirectoryWatcher {
    config: WatcherConfig,
    /// Previous snapshot per watched directory.
    snapshots: HashMap<PathBuf, DirSnapshot>,
    /// Debounce buffer: path -> (kind, instant) waiting to be emitted.
    pending: HashMap<PathBuf, (EventKind, Instant)>,
    /// Dedup cache of recently-emitted event keys to suppress duplicates.
    dedup: HashMap<u64, Instant>,
    /// All watched directories.
    watched: Vec<PathBuf>,
    trees: HashMap<PathBuf, Vec<PathBuf>>,
    /// Last cleanup time for dedup cache.
    last_dedup_cleanup: Instant,
}

impl DirectoryWatcher {
    /// Create a new watcher with the given config.
    pub fn new(config: WatcherConfig) -> Self {
        Self {
            config,
            snapshots: HashMap::new(),
            pending: HashMap::new(),
            dedup: HashMap::new(),
            watched: Vec::new(),
            trees: HashMap::new(),
            last_dedup_cleanup: Instant::now(),
        }
    }

    /// Add a directory to watch.
    pub fn watch(&mut self, path: PathBuf) -> CoreResult<()> {
        if !path.exists() {
            return Err(CoreError::PathNotFound(format!(
                "cannot watch nonexistent path: {}",
                path.display()
            )));
        }
        let snapshot = snapshot_dir(&path, self.trees.get(&path))?;
        self.snapshots.insert(path.clone(), snapshot);
        if !self.watched.contains(&path) {
            self.watched.push(path);
        }
        Ok(())
    }

    /// Watch a tree, omitting output folders and all links.
    pub fn watch_tree(&mut self, path: PathBuf, excluded: Vec<PathBuf>) -> CoreResult<()> {
        let excluded = excluded.iter().map(|p| p.canonicalize()).collect::<std::io::Result<Vec<_>>>()?;
        self.trees.insert(path.clone(), excluded);
        self.watch(path)
    }

    /// Treat existing files as arrivals on the next poll during first-run setup.
    pub fn include_existing(&mut self) {
        self.snapshots.clear();
    }

    /// Remove a directory from watching.
    pub fn unwatch(&mut self, path: &Path) {
        self.trees.remove(path);
        self.snapshots.remove(path);
        self.watched.retain(|p| p != path);
        self.pending.retain(|p, _| !p.starts_with(path));
    }

    /// Poll for changes. Returns a vec of debounced, deduplicated events
    /// ready to be processed. Call this repeatedly from the watcher worker.
    pub fn poll(&mut self) -> CoreResult<Vec<Event>> {
        let now = Instant::now();
        let mut emitted: Vec<Event> = Vec::new();

        // Snapshot watched list first to release the immutable borrow before
        // mutating self.pending / self.snapshots below.
        let watched: Vec<PathBuf> = self.watched.clone();
        let mut pending_changes: Vec<(PathBuf, EventKind)> = Vec::new();
        let mut snapshot_updates: Vec<(PathBuf, DirSnapshot)> = Vec::new();

        for watched_dir in watched.iter() {
            let current = snapshot_dir(watched_dir, self.trees.get(watched_dir))?;
            let previous = self.snapshots.get(watched_dir).cloned().unwrap_or_default();

            // Detect created/modified files.
            for (path, (size, mtime)) in &current {
                match previous.get(path) {
                    None => {
                        pending_changes.push((path.clone(), EventKind::Created));
                    }
                    Some((prev_size, prev_mtime)) => {
                        if prev_size != size || prev_mtime != mtime {
                            pending_changes.push((path.clone(), EventKind::Modified));
                        }
                    }
                }
            }

            // Detect removed files (in previous but not current).
            for path in previous.keys() {
                if !current.contains_key(path) {
                    pending_changes.push((path.clone(), EventKind::Removed));
                }
            }

            snapshot_updates.push((watched_dir.clone(), current));
        }

        for (path, kind) in pending_changes {
            self.add_pending(path, kind);
        }
        for (path, snap) in snapshot_updates {
            self.snapshots.insert(path, snap);
        }

        // Emit debounced events whose debounce window has elapsed.
        let mut ready: Vec<PathBuf> = Vec::new();
        for (path, (_kind, instant)) in self.pending.iter() {
            if now.duration_since(*instant) >= self.config.debounce_window {
                ready.push(path.clone());
            }
        }
        for path in ready {
            if let Some((kind, _)) = self.pending.remove(&path) {
                let key = event_key(&kind, &path);
                if self.dedup.get(&key).is_some_and(|t| now.duration_since(*t) < self.config.dedup_ttl) {
                    continue; // duplicate; suppress
                }
                self.dedup.insert(key, now);
                emitted.push(Event {
                    kind,
                    path,
                    timestamp: SystemTime::now(),
                });
            }
        }

        // Clean up stale dedup entries periodically.
        if now.duration_since(self.last_dedup_cleanup) > self.config.dedup_ttl {
            self.dedup.retain(|_, t| now.duration_since(*t) < self.config.dedup_ttl);
            self.last_dedup_cleanup = now;
        }

        Ok(emitted)
    }

    /// Add an event to the debounce buffer, replacing any pending event for
    /// the same path (burst collapsing).
    fn add_pending(&mut self, path: PathBuf, kind: EventKind) {
        self.pending.insert(path, (kind, Instant::now()));
    }

    /// The set of currently watched directories.
    pub fn watched_dirs(&self) -> Vec<PathBuf> {
        self.watched.clone()
    }

    /// Check stability of a single file (delegated to the stability module).
    /// Returns `Stable` when the file is ready to be sorted.
    pub fn check_stability(&self, path: &Path) -> crate::stability::Stability {
        poll_stability(path, self.config.stability, Duration::ZERO)
    }
}

fn snapshot_dir(dir: &Path, excluded: Option<&Vec<PathBuf>>) -> CoreResult<DirSnapshot> {
    let mut out = DirSnapshot::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(root) = stack.pop() {
        let check = crate::path_validation::validate_path(&root, None)?;
        if check.contains_reparse_point {
            return Err(CoreError::PathRejected(format!("Linked folder: {}", root.display())));
        }
        if excluded.is_some_and(|paths| paths.iter().any(|p| p.to_string_lossy()
            .eq_ignore_ascii_case(&check.path.to_string_lossy()))) {
            continue;
        }
        for entry in std::fs::read_dir(&root)? {
            let entry = entry?;
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            #[cfg(windows)]
            if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
                continue;
            }
            if meta.is_file() {
                out.insert(entry.path(), (meta.len(), meta.modified()?));
            } else if meta.is_dir() && excluded.is_some() {
                stack.push(entry.path());
            }
        }
    }
    Ok(out)
}

fn event_key(kind: &EventKind, path: &Path) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match kind {
        EventKind::Created => 0u8.hash(&mut h),
        EventKind::Modified => 1u8.hash(&mut h),
        EventKind::Removed => 2u8.hash(&mut h),
        EventKind::Renamed { from, to } => {
            3u8.hash(&mut h);
            from.hash(&mut h);
            to.hash(&mut h);
        }
    }
    path.hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::time::Duration;

    #[test]
    fn detects_created_file() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let dir = tmp;
        let mut watcher = DirectoryWatcher::new(WatcherConfig {
            debounce_window: Duration::from_millis(50),
            ..Default::default()
        });
        watcher.watch(dir.clone()).unwrap();

        // First poll establishes baseline (no events).
        let _ = watcher.poll().unwrap();

        // Create a file.
        File::create(dir.join("new.txt")).unwrap().write_all(b"hi").unwrap();

        // Wait past debounce window.
        std::thread::sleep(Duration::from_millis(100));
        let _ = watcher.poll().unwrap(); // event enters pending buffer
        std::thread::sleep(Duration::from_millis(100)); // debounce window elapses
        let events = watcher.poll().unwrap();
        let created: Vec<_> = events.iter().filter(|e| matches!(e.kind, EventKind::Created)).collect();
        assert!(!created.is_empty(), "expected a Created event, got {events:?}");
    }

    #[test]
    fn dedup_suppresses_duplicate_events() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let dir = tmp;
        let mut watcher = DirectoryWatcher::new(WatcherConfig {
            debounce_window: Duration::from_millis(10),
            dedup_ttl: Duration::from_secs(60),
            ..Default::default()
        });
        watcher.watch(dir.clone()).unwrap();
        let _ = watcher.poll().unwrap(); // baseline

        File::create(dir.join("dup.txt")).unwrap().write_all(b"hi").unwrap();
        let _ = watcher.poll().unwrap(); // event goes into pending buffer
        std::thread::sleep(Duration::from_millis(50)); // debounce window elapses
        let e1 = watcher.poll().unwrap(); // Created emitted

        // Modify again quickly.
        File::create(dir.join("dup.txt")).unwrap().write_all(b"hi2").unwrap();
        let _ = watcher.poll().unwrap(); // event goes into pending buffer
        std::thread::sleep(Duration::from_millis(50)); // debounce window elapses
        let e2 = watcher.poll().unwrap(); // Modified emitted, not Created

        let created_count = e1.iter().chain(e2.iter()).filter(|e| matches!(e.kind, EventKind::Created)).count();
        let modified_count = e1.iter().chain(e2.iter()).filter(|e| matches!(e.kind, EventKind::Modified)).count();
        assert_eq!(created_count, 1, "exactly one Created event should appear, got {e1:?} {e2:?}");
        assert_eq!(modified_count, 1, "exactly one Modified event should appear, got {e1:?} {e2:?}");
    }

    #[test]
    fn unwatch_stops_events() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let dir = tmp;
        let mut watcher = DirectoryWatcher::new(WatcherConfig {
            debounce_window: Duration::from_millis(10),
            ..Default::default()
        });
        watcher.watch(dir.clone()).unwrap();
        let _ = watcher.poll().unwrap();
        watcher.unwatch(&dir);

        File::create(dir.join("after.txt")).unwrap().write_all(b"hi").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let events = watcher.poll().unwrap();
        assert!(events.is_empty(), "expected no events after unwatch, got {events:?}");
    }
}
