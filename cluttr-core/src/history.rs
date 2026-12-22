//! Operation history and undo journal.
//!
//! An append-only, fsync'd JSONL transaction journal. Each operation is
//! recorded *before* it executes (durable pre-operation record), then updated
//! to a terminal state after completion. This gives crash recovery: on
//! restart, any record not in a terminal state is an incomplete operation
//! that can be inspected and recovered idempotently.
//!
//! SQLite was evaluated and deliberately rejected for this layer: it adds a
//! C/SQLite dependency with build-toolchain requirements, conflicts with the
//! "no unnecessary dependencies / Windows-first lightweight" goal, and an
//! append-only JSONL journal with fsync provides equivalent durability for
//! a single-writer local history with far less operational complexity.

use crate::error::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Transaction state of a history record.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TxState {
    /// Recorded before execution; durable on disk.
    Planned,
    /// Execution completed successfully.
    Completed,
    /// Execution failed; no source-side changes (or best-effort rollback).
    Failed,
    /// Undone successfully.
    Undone,
    /// Undo attempted but failed.
    UndoFailed,
}

/// A single recorded file operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationRecord {
    pub id: String,
    pub tx_state: TxState,
    pub original_path: PathBuf,
    pub destination_path: PathBuf,
    pub rule_id: Option<String>,
    pub rule_name: Option<String>,
    pub status: OperationStatus,
    pub started_at: String,
    pub completed_at: Option<String>,
    pub source_hash: Option<String>,
    pub destination_hash: Option<String>,
    pub error: Option<String>,
}

/// Terminal status of an operation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum OperationStatus {
    Success,
    Skipped,
    Failed,
}

/// The journal: append-only file plus an in-memory index for fast lookup.
pub struct HistoryJournal {
    path: PathBuf,
    records: BTreeMap<String, OperationRecord>,
    order: Vec<String>, // insertion order
}

impl HistoryJournal {
    /// Open or create the journal at `path`. Replays existing records into
    /// memory. Creates parent directories as needed.
    pub fn open(path: &Path) -> CoreResult<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(CoreError::Io)?;
        }

        let mut records = BTreeMap::new();
        let mut order = Vec::new();

        if path.exists() {
            let file = fs::File::open(path).map_err(CoreError::Io)?;
            let reader = BufReader::new(file);
            for line in reader.lines() {
                let line = line.map_err(CoreError::Io)?;
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let rec: OperationRecord = serde_json::from_str(trimmed)
                    .map_err(|e| CoreError::History(format!("corrupt journal record: {e}")))?;
                records.insert(rec.id.clone(), rec.clone());
                order.push(rec.id.clone());
            }
        }

        Ok(Self {
            path: path.to_path_buf(),
            records,
            order,
        })
    }

    /// Append a pre-operation record (Planned state) and fsync durably.
    pub fn plan(&mut self, rec: &OperationRecord) -> CoreResult<()> {
        if self.records.contains_key(&rec.id) {
            return Err(CoreError::History(format!("duplicate operation id: {}", rec.id)));
        }
        let mut rec = rec.clone();
        rec.tx_state = TxState::Planned;
        self.append_record(&rec)?;
        self.records.insert(rec.id.clone(), rec.clone());
        self.order.push(rec.id.clone());
        Ok(())
    }

    pub(crate) fn moved(&mut self, id: &str, destination: PathBuf, hash: Option<String>) -> CoreResult<()> {
        self.records.get_mut(id)
            .ok_or_else(|| CoreError::History(format!("unknown operation id: {id}")))?
            .destination_path = destination;
        self.complete(id, OperationStatus::Success, hash)
    }

    /// Mark a record as Completed and fsync.
    pub fn complete(
        &mut self,
        id: &str,
        status: OperationStatus,
        destination_hash: Option<String>,
    ) -> CoreResult<()> {
        let rec = self
            .records
            .get_mut(id)
            .ok_or_else(|| CoreError::History(format!("unknown operation id: {id}")))?;
        rec.tx_state = TxState::Completed;
        rec.status = status;
        rec.destination_hash = destination_hash;
        let completed_at = now_rfc3339();
        rec.completed_at = Some(completed_at.clone());
        self.rewrite_record()?;
        Ok(())
    }

    /// Mark a record as Failed and fsync.
    pub fn fail(&mut self, id: &str, error: String) -> CoreResult<()> {
        let rec = self
            .records
            .get_mut(id)
            .ok_or_else(|| CoreError::History(format!("unknown operation id: {id}")))?;
        rec.tx_state = TxState::Failed;
        rec.status = OperationStatus::Failed;
        rec.error = Some(error);
        rec.completed_at = Some(now_rfc3339());
        self.rewrite_record()?;
        Ok(())
    }

    /// Look up a record by id.
    pub fn get(&self, id: &str) -> Option<&OperationRecord> {
        self.records.get(id)
    }

    /// All records in insertion order.
    pub fn all(&self) -> Vec<&OperationRecord> {
        self.order.iter().filter_map(|id| self.records.get(id)).collect()
    }

    /// Records matching a filter predicate.
    pub fn filter<F>(&self, f: F) -> Vec<&OperationRecord>
    where
        F: Fn(&OperationRecord) -> bool,
    {
        self.all().into_iter().filter(|r| f(r)).collect()
    }

    /// Undo the operation with the given `id`. Moves the file from
    /// `destination_path` back to `original_path`, verifying file identity
    /// (hash) and content before moving back. Refuses to overwrite a file
    /// that now exists at the original path (it appeared after the original op).
    pub fn undo(&mut self, id: &str) -> CoreResult<()> {
        let rec = self
            .records
            .get(id)
            .ok_or_else(|| CoreError::History(format!("unknown operation id: {id}")))?;

        if rec.tx_state != TxState::Completed || rec.status != OperationStatus::Success {
            return Err(CoreError::History(format!(
                "cannot undo operation in state {:?}",
                rec.tx_state
            )));
        }

        let destination = &rec.destination_path;
        let original = &rec.original_path;

        // Destination must still exist.
        if !destination.exists() {
            return Err(CoreError::History(format!(
                "destination file no longer exists: {}",
                destination.display()
            )));
        }

        // If the original path now has a file, refuse to overwrite it (it
        // appeared after the original operation).
        if original.exists() {
            return Err(CoreError::History(format!(
                "cannot undo: a file now exists at the original path: {}",
                original.display()
            )));
        }

        // Verify file identity: if we recorded a source hash, the destination
        // should still match it (content not externally modified).
        if let Some(expected) = &rec.source_hash {
            let actual = crate::file_ops::file_hash(destination)
                .map_err(|e| CoreError::History(format!("cannot hash destination for undo: {e}")))?;
            if actual != *expected {
                return Err(CoreError::History(format!(
                    "cannot undo: file content was externally modified (hash mismatch) for {}",
                    destination.display()
                )));
            }
        }

        // Ensure original parent exists.
        if let Some(parent) = original.parent() {
            fs::create_dir_all(parent).map_err(CoreError::Io)?;
        }

        // Move destination back to original (same volume in almost all undo
        // cases since we only moved within/between volumes previously; use
        // safe_move semantics via a fresh plan).
        let plan = crate::file_ops::MovePlan {
            source: destination.clone(),
            destination: original.clone(),
            conflict_policy: crate::rules::ConflictPolicy::Skip,
            source_hash: rec.source_hash.clone(),
        };

        match crate::file_ops::safe_move(plan) {
            Ok(crate::file_ops::MoveOutcome::Moved { .. }) => {
                let rec = self.records.get_mut(id).unwrap();
                rec.tx_state = TxState::Undone;
                rec.completed_at = Some(now_rfc3339());
                let _rec = rec.clone();
                self.rewrite_record()?;
                Ok(())
            }
            Ok(crate::file_ops::MoveOutcome::Skipped { .. }) => {
                // Skip means something already at original; treat as undo failure.
                let rec = self.records.get_mut(id).unwrap();
                rec.tx_state = TxState::UndoFailed;
                rec.error = Some("undo skipped: original path occupied".into());
                rec.completed_at = Some(now_rfc3339());
                let _rec = rec.clone();
                self.rewrite_record()?;
                Err(CoreError::History("undo skipped: original path occupied".into()))
            }
            Err(e) => {
                let rec = self.records.get_mut(id).unwrap();
                rec.tx_state = TxState::UndoFailed;
                rec.error = Some(format!("undo failed: {e}"));
                rec.completed_at = Some(now_rfc3339());
                let _rec = rec.clone();
                self.rewrite_record()?;
                Err(CoreError::History(format!("undo failed: {e}")))
            }
        }
    }

    /// Crash recovery: scan the journal for records not in a terminal state
    /// (Planned) and report them. These are operations that were planned but
    /// never completed before a crash. Callers can decide to retry or mark
    /// them failed. This recovery is idempotent: safe to run repeatedly.
    pub fn incomplete(&self) -> Vec<&OperationRecord> {
        self.all()
            .into_iter()
            .filter(|r| r.tx_state == TxState::Planned)
            .collect()
    }

    /// Mark all incomplete records as Failed (clean slate after crash recovery
    /// review). Idempotent.
    pub fn mark_incomplete_failed(&mut self) -> CoreResult<usize> {
        let ids: Vec<String> = self.incomplete().iter().map(|r| r.id.clone()).collect();
        let count = ids.len();
        for id in ids {
            self.fail(&id, "incomplete after crash; marked failed on recovery".into())?;
        }
        Ok(count)
    }

    fn append_record(&self, rec: &OperationRecord) -> CoreResult<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(CoreError::Io)?;
        let line = serde_json::to_string(rec).map_err(|e| CoreError::History(format!("serialize: {e}")))?;
        writeln!(file, "{line}").map_err(CoreError::Io)?;
        file.sync_all().map_err(CoreError::Io)?;
        Ok(())
    }

    /// Rewrite the whole journal with the updated record. Simple and durable
    /// (write temp + rename). For typical history sizes this is fine; the
    /// append-only log plus periodic compaction could be added later.
    fn rewrite_record(&self) -> CoreResult<()> {
        let tmp = self.path.with_extension("tmp");
        {
            let mut file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp)
                .map_err(CoreError::Io)?;
            for id in &self.order {
                let r = self.records.get(id).unwrap();
                let line = serde_json::to_string(r).map_err(|e| CoreError::History(format!("serialize: {e}")))?;
                writeln!(file, "{line}").map_err(CoreError::Io)?;
            }
            file.sync_all().map_err(CoreError::Io)?;
        }
        fs::rename(&tmp, &self.path).map_err(CoreError::Io)?;
        Ok(())
    }
}

pub(crate) fn now_rfc3339() -> String {
    humantime::format_rfc3339_seconds(SystemTime::now()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_and_complete_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("history.jsonl").to_path_buf();
        let mut journal = HistoryJournal::open(&path).unwrap();

        let rec = OperationRecord {
            id: "op-1".into(),
            tx_state: TxState::Planned,
            original_path: tmp.join("a.txt").to_path_buf(),
            destination_path: tmp.join("b.txt").to_path_buf(),
            rule_id: Some("rule-1".into()),
            rule_name: Some("Rule 1".into()),
            status: OperationStatus::Success,
            started_at: now_rfc3339(),
            completed_at: None,
            source_hash: Some("abc".into()),
            destination_hash: None,
            error: None,
        };
        journal.plan(&rec).unwrap();
        assert_eq!(journal.get("op-1").unwrap().tx_state, TxState::Planned);

        journal.complete("op-1", OperationStatus::Success, Some("desthash".into())).unwrap();
        let r = journal.get("op-1").unwrap();
        assert_eq!(r.tx_state, TxState::Completed);
        assert_eq!(r.destination_hash, Some("desthash".into()));
    }

    #[test]
    fn incomplete_detection() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("history.jsonl").to_path_buf();
        let mut journal = HistoryJournal::open(&path).unwrap();

        let rec = OperationRecord {
            id: "op-1".into(),
            tx_state: TxState::Planned,
            original_path: PathBuf::from("a"),
            destination_path: PathBuf::from("b"),
            rule_id: None,
            rule_name: None,
            status: OperationStatus::Success,
            started_at: now_rfc3339(),
            completed_at: None,
            source_hash: None,
            destination_hash: None,
            error: None,
        };
        journal.plan(&rec).unwrap();
        assert_eq!(journal.incomplete().len(), 1);
        let count = journal.mark_incomplete_failed().unwrap();
        assert_eq!(count, 1);
        assert_eq!(journal.incomplete().len(), 0);
    }

    #[test]
    fn duplicate_plan_rejected() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("history.jsonl").to_path_buf();
        let mut journal = HistoryJournal::open(&path).unwrap();
        let rec = OperationRecord {
            id: "op-1".into(),
            tx_state: TxState::Planned,
            original_path: PathBuf::from("a"),
            destination_path: PathBuf::from("b"),
            rule_id: None,
            rule_name: None,
            status: OperationStatus::Success,
            started_at: now_rfc3339(),
            completed_at: None,
            source_hash: None,
            destination_hash: None,
            error: None,
        };
        journal.plan(&rec).unwrap();
        assert!(journal.plan(&rec).is_err());
    }
}
