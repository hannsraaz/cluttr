//! Sorting engine: plans and executes file organization.
//!
//! Independent of the GUI. Given a set of candidate files and rules, it
//! matches each file to a rule, resolves the destination, and performs a
//! safe move. Supports dry-run (no filesystem modifications).
//!
//! The sorter never touches the filesystem directly for matching; it only
//! performs moves via `file_ops::safe_move` and records history via
//! `history::HistoryJournal`.

use crate::config::AppConfig;
use crate::error::{CoreError, CoreResult};
use crate::file_ops::{safe_move, file_hash, MovePlan, MoveOutcome};
use crate::history::{now_rfc3339, HistoryJournal, OperationRecord, OperationStatus, TxState};
use crate::rules::{Rule, file_name_of};
use crate::stability::{poll_until, StabilityConfig};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

// How long to wait for file stability before processing (overridable per run).
const DEFAULT_STABILITY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// A planned operation before execution.
#[derive(Debug, Clone)]
pub struct PlannedOperation {
    pub id: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub rule_id: Option<String>,
    pub rule_name: Option<String>,
    pub conflict_policy: crate::rules::ConflictPolicy,
    pub source_hash: Option<String>,
}

/// Result of a dry-run preview.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DryRunPreview {
    pub total_files: usize,
    pub would_move: usize,
    pub would_skip: usize,
    pub errors: Vec<String>,
    pub operations: Vec<PlannedOperationView>,
}

/// A readable view of a planned operation for the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedOperationView {
    pub id: String,
    pub source: String,
    pub destination: String,
    pub rule_name: Option<String>,
    pub conflict_policy: String,
}

/// Result of executing a sort batch.
#[derive(Debug, Clone)]
pub struct SortResult {
    pub moved: usize,
    pub skipped: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

/// Match a single file against the rules, returning the first matching rule
/// (by priority) or None.
fn match_rule<'a>(rules: &'a [Rule], path: &Path, metadata: &std::fs::Metadata) -> Option<&'a Rule> {
    let mut sorted: Vec<&Rule> = rules.iter().filter(|r| r.enabled).collect();
    sorted.sort_by_key(|r| r.priority);
    sorted.into_iter().find(|&rule| rule.evaluate(path, metadata) == crate::rules::MatchResult::Matched).map(|v| v as _)
}

/// Resolve the destination path for a file given a rule and monitored source.
/// Appends the file name to the rule destination directory.
fn resolve_destination(rule: &Rule, source: &Path) -> PathBuf {
    let file_name = file_name_of(source).unwrap_or_else(|| "file".into());
    PathBuf::from(&rule.destination).join(file_name)
}

/// Collect candidate files from a monitored directory.
fn collect_files(dir: &Path, monitored: &crate::config::MonitoredDirectory) -> CoreResult<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_files_recursive(dir, monitored, &mut files)?;
    Ok(files)
}

fn collect_files_recursive(
    dir: &Path,
    monitored: &crate::config::MonitoredDirectory,
    files: &mut Vec<PathBuf>,
) -> CoreResult<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => return Err(CoreError::Io(e)),
    };

    for entry in entries.flatten() {
        let path = entry.path();

        // Skip excluded directories by exact path match.
        if monitored.excluded_directories.iter().any(|ex| ex == &path) {
            continue;
        }

        let metadata = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue, // skip files we cannot stat
        };

        if metadata.is_dir() {
            if monitored.recursive {
                let _ = collect_files_recursive(&path, monitored, files);
            }
            continue;
        }

        if !metadata.is_file() {
            continue;
        }

        // Excluded filename patterns.
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && monitored.excluded_patterns.iter().any(|p| {
                crate::rules::glob_match(p, name)
            }) {
                continue;
            }

        files.push(path);
    }
    Ok(())
}

/// Run a dry-run preview over the monitored directory without modifying the
/// filesystem. Returns what *would* happen.
pub fn dry_run_preview(
    config: &AppConfig,
    monitored: &crate::config::MonitoredDirectory,
) -> CoreResult<DryRunPreview> {
    let mut operations = Vec::new();
    let mut would_move = 0usize;
    let mut would_skip = 0usize;
    let mut errors = Vec::new();

    let files = collect_files(&monitored.path, monitored)?;

    for source in &files {
        let metadata = match std::fs::metadata(source) {
            Ok(m) => m,
            Err(e) => {
                errors.push(format!("cannot stat {}: {e}", source.display()));
                continue;
            }
        };

        if source.to_str().is_none() {
            return Err(CoreError::PathRejected("Unsupported filename encoding".into()));
        }
        let rule = match match_rule(&config.rules, source, &metadata) {
            Some(r) => r,
            None => continue, // no rule matches; file stays
        };

        let destination = resolve_destination(rule, source);

        // Collision check (snapshot).
        let resolution = crate::conflicts::resolve_collision(&destination, rule.conflict_policy);
        match resolution {
            Ok(crate::conflicts::Resolution::Free(_)) => {
                would_move += 1;
                operations.push(PlannedOperationView {
                    id: fastrand_id(),
                    source: source.display().to_string(),
                    destination: destination.display().to_string(),
                    rule_name: Some(rule.name.clone()),
                    conflict_policy: policy_str(rule.conflict_policy).to_string(),
                });
            }
            Ok(crate::conflicts::Resolution::Conflict { policy, suggested, .. }) => {
                let destination = suggested.unwrap_or(destination);
                match policy {
                    crate::rules::ConflictPolicy::Skip => {
                        would_skip += 1;
                    }
                    crate::rules::ConflictPolicy::Rename => {
                        would_move += 1;
                    }
                }
                operations.push(PlannedOperationView {
                    id: fastrand_id(),
                    source: source.display().to_string(),
                    destination: destination.display().to_string(),
                    rule_name: Some(rule.name.clone()),
                    conflict_policy: policy_str(rule.conflict_policy).to_string(),
                });
            }
            Err(e) => {
                errors.push(format!("conflict error for {}: {e}", source.display()));
            }
        }
    }

    Ok(DryRunPreview {
        total_files: files.len(),
        would_move,
        would_skip,
        errors,
        operations,
    })
}

/// Execute a sort batch over the monitored directory. Records each operation
/// in the history journal. Skips files that fail stability detection.
pub fn sort_directory(
    config: &AppConfig,
    monitored: &crate::config::MonitoredDirectory,
    journal: &mut HistoryJournal,
    dry_run: bool,
) -> CoreResult<SortResult> {
    if dry_run {
        let preview = dry_run_preview(config, monitored)?;
        return Ok(SortResult {
            moved: preview.would_move,
            skipped: preview.would_skip,
            failed: preview.errors.len(),
            errors: preview.errors,
        });
    }

    let files = collect_files(&monitored.path, monitored)?;
    execute(config, monitored, journal, files, &|| false)
}

/// Restrict a manual sort to reviewed paths. Reject changed matches or collisions.
pub fn sort_preview(
    config: &AppConfig,
    monitored: &crate::config::MonitoredDirectory,
    journal: &mut HistoryJournal,
    preview: &DryRunPreview,
) -> CoreResult<SortResult> {
    let current = dry_run_preview(config, monitored)?;
    let snapshot = |p: &DryRunPreview| {
        p.operations.iter().map(|op| (op.source.clone(), op.destination.clone(),
            op.rule_name.clone(), op.conflict_policy.clone())).collect::<std::collections::BTreeSet<_>>()
    };
    if !current.errors.is_empty() || current.would_move != preview.would_move
        || snapshot(&current) != snapshot(preview) {
        return Err(CoreError::Internal("Folder contents changed. Run preview again.".into()));
    }
    let files = current.operations.into_iter().map(|op| PathBuf::from(op.source)).collect();
    execute(config, monitored, journal, files, &|| false)
}

/// Process one watcher event, never rescan unrelated files in its folder.
pub fn sort_changed_file(
    config: &AppConfig,
    monitored: &crate::config::MonitoredDirectory,
    journal: &mut HistoryJournal,
    path: &Path,
    stopped: &dyn Fn() -> bool,
) -> CoreResult<SortResult> {
    if !path.starts_with(&monitored.path)
        || (!monitored.recursive && path.parent() != Some(&monitored.path))
        || crate::path_validation::validate_path(path, None)?.contains_reparse_point
    {
        return Err(CoreError::PathRejected(path.display().to_string()));
    }
    let meta = path.metadata()?;
    let files = if meta.is_file() && match_rule(&config.rules, path, &meta).is_some() {
        vec![path.to_owned()]
    } else {
        Vec::new()
    };
    execute(config, monitored, journal, files, stopped)
}

fn execute(
    config: &AppConfig,
    monitored: &crate::config::MonitoredDirectory,
    journal: &mut HistoryJournal,
    files: Vec<PathBuf>,
    stopped: &dyn Fn() -> bool,
) -> CoreResult<SortResult> {
    let mut moved = 0usize;
    let mut skipped = 0usize;
    let mut failed = 0usize;
    let mut errors = Vec::new();

    let stability = StabilityConfig {
        settle_window: std::time::Duration::from_millis(monitored.stability_settle_ms()),
        timeout: DEFAULT_STABILITY_TIMEOUT,
        poll_interval: std::time::Duration::from_millis(200),
    };

    for source in &files {
        // Stability detection: skip files still being written.
        match poll_until(source, stability, std::time::Duration::ZERO, stopped) {
            crate::stability::Stability::Stable => {}
            crate::stability::Stability::Unavailable => {
                // Locked or missing: skip, log, continue.
                errors.push(format!("unavailable (locked/missing): {}", source.display()));
                failed += 1;
                continue;
            }
            crate::stability::Stability::TimedOut => {
                errors.push(format!("timeout waiting for stability: {}", source.display()));
                failed += 1;
                continue;
            }
            crate::stability::Stability::Unstable => {
                errors.push(format!("still changing (skipped): {}", source.display()));
                failed += 1;
                continue;
            }
        }

        let metadata = match std::fs::metadata(source) {
            Ok(m) => m,
            Err(e) => {
                errors.push(format!("cannot stat {}: {e}", source.display()));
                failed += 1;
                continue;
            }
        };

        if source.to_str().is_none() {
            return Err(CoreError::PathRejected("Unsupported filename encoding".into()));
        }
        let rule = match match_rule(&config.rules, source, &metadata) {
            Some(r) => r,
            None => continue,
        };

        let destination = resolve_destination(rule, source);

        // Compute source hash for verification (cross-volume + undo identity).
        let source_hash = Some(file_hash(source)?);
        if stopped() { break; }

        let plan = PlannedOperation {
            id: fastrand_id(),
            source: source.clone(),
            destination: destination.clone(),
            rule_id: Some(rule.id.clone()),
            rule_name: Some(rule.name.clone()),
            conflict_policy: rule.conflict_policy,
            source_hash,
        };

        // Pre-operation durable record.
        let rec = OperationRecord {
            id: plan.id.clone(),
            tx_state: TxState::Planned,
            original_path: plan.source.clone(),
            destination_path: plan.destination.clone(),
            rule_id: plan.rule_id.clone(),
            rule_name: plan.rule_name.clone(),
            status: OperationStatus::Success,
            started_at: now_rfc3339(),
            completed_at: None,
            source_hash: plan.source_hash.clone(),
            destination_hash: None,
            error: None,
        };
        if let Err(e) = journal.plan(&rec) {
            errors.push(format!("journal error for {}: {e}", source.display()));
            failed += 1;
            continue;
        }

        // Execute the move.
        let move_plan = MovePlan {
            source: plan.source,
            destination: plan.destination,
            conflict_policy: plan.conflict_policy,
            source_hash: plan.source_hash,
        };

        match safe_move(move_plan) {
            Ok(MoveOutcome::Moved { destination, .. }) => {
                let dest_hash = file_hash(&destination).ok();
                journal.moved(&plan.id, destination, dest_hash)?;
                moved += 1;
            }
            Ok(MoveOutcome::Skipped { .. }) => {
                journal.complete(&plan.id, OperationStatus::Skipped, None)?;
                skipped += 1;
            }
            Err(e) => {
                journal.fail(&plan.id, format!("{e}"))?;
                errors.push(format!("failed to move {}: {e}", source.display()));
                failed += 1;
            }
        }
    }

    Ok(SortResult { moved, skipped, failed, errors })
}

fn policy_str(p: crate::rules::ConflictPolicy) -> &'static str {
    match p {
        crate::rules::ConflictPolicy::Rename => "Rename",
        crate::rules::ConflictPolicy::Skip => "Skip",
    }
}

fn fastrand_id() -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    SystemTime::now().hash(&mut h);
    std::thread::current().id().hash(&mut h);
    format!("{:x}", h.finish())
}



impl crate::config::MonitoredDirectory {
    fn stability_settle_ms(&self) -> u64 {
        // placeholder: use global monitoring settings. The per-directory
        // override can be added later without changing this signature.
        2000
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn text_file_config(tmp: &std::path::Path) -> AppConfig {
        AppConfig {
            rules: vec![Rule {
                id: "r1".into(),
                name: "Text files".into(),
                enabled: true,
                priority: 0,
                conditions: vec![crate::rules::Condition::Extensions(vec!["txt".into()])],
                destination: tmp.join("dst").join("text").to_string_lossy().into_owned(),
                conflict_policy: crate::rules::ConflictPolicy::Rename,
            }],
            ..AppConfig::default()
        }
    }

    #[test]
    fn dry_run_preview_no_filesystem_changes() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let src_dir = tmp.join("src").to_path_buf();
        std::fs::create_dir_all(&src_dir).unwrap();
        File::create(src_dir.join("a.txt")).unwrap().write_all(b"hello").unwrap();

        let config = text_file_config(&tmp);

        let monitored =
            crate::config::MonitoredDirectory::new("m1".into(), src_dir.clone());

        let preview = dry_run_preview(&config, &monitored).unwrap();
        assert_eq!(preview.total_files, 1);
        assert_eq!(preview.would_move, 1);
        assert_eq!(preview.would_skip, 0);
        // Source must still exist (dry run doesn't modify).
        assert!(src_dir.join("a.txt").exists());
    }

    #[test]
    fn sort_directory_moves_file() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let src_dir = tmp.join("src").to_path_buf();
        std::fs::create_dir_all(&src_dir).unwrap();
        File::create(src_dir.join("a.txt")).unwrap().write_all(b"hello").unwrap();

        let config = text_file_config(&tmp);

        let monitored =
            crate::config::MonitoredDirectory::new("m1".into(), src_dir.clone());
        let journal_path = tmp.join("history.jsonl").to_path_buf();
        let mut journal = HistoryJournal::open(&journal_path).unwrap();

        let result = sort_directory(&config, &monitored, &mut journal, false).unwrap();
        assert_eq!(result.moved, 1);
        assert!(!src_dir.join("a.txt").exists());
    }

    #[test]
    fn collision_preview_and_undo_preserve_existing_file() {
        let tmp = std::env::temp_dir().join(format!("cluttr-{}", fastrand_id()));
        let src = tmp.join("src");
        let dst = tmp.join("dst/text");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), "new").unwrap();
        std::fs::write(dst.join("a.txt"), "old").unwrap();
        let config = text_file_config(&tmp);
        let dir = crate::config::MonitoredDirectory::new("test".into(), src.clone());
        let mut journal = HistoryJournal::open(&tmp.join("history.jsonl")).unwrap();
        let preview = dry_run_preview(&config, &dir).unwrap();
        assert!(preview.operations[0].destination.ends_with("a (1).txt"));
        std::fs::write(src.join("late.txt"), "late").unwrap();
        assert!(sort_preview(&config, &dir, &mut journal, &preview).is_err());
        std::fs::remove_file(src.join("late.txt")).unwrap();
        sort_preview(&config, &dir, &mut journal, &preview).unwrap();
        let mut journal = HistoryJournal::open(&tmp.join("history.jsonl")).unwrap();
        let id = journal.all()[0].id.clone();
        journal.undo(&id).unwrap();
        assert_eq!(std::fs::read(src.join("a.txt")).unwrap(), b"new");
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"old");
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn unmatched_files_stay_in_place() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let src_dir = tmp.join("src").to_path_buf();
        std::fs::create_dir_all(&src_dir).unwrap();
        File::create(src_dir.join("a.xyz")).unwrap().write_all(b"hello").unwrap();

        let config = text_file_config(&tmp);

        let monitored =
            crate::config::MonitoredDirectory::new("m1".into(), src_dir.clone());
        let journal_path = tmp.join("history.jsonl").to_path_buf();
        let mut journal = HistoryJournal::open(&journal_path).unwrap();

        let result = sort_directory(&config, &monitored, &mut journal, false).unwrap();
        assert_eq!(result.moved, 0);
        assert!(src_dir.join("a.xyz").exists());
    }
}
