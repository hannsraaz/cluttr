//! Collision detection and conflict-safe renaming.
//!
//! Never silently overwrites. Produces a free destination name by appending
//! ` (1)`, ` (2)`, ... before the extension when the policy is Rename.

use crate::error::{CoreError, CoreResult};
use std::path::{Path, PathBuf};

/// Result of collision resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// The destination is free; use it as-is.
    Free(PathBuf),
    /// Destination exists; apply the conflict policy.
    Conflict {
        original: PathBuf,
        policy: super::rules::ConflictPolicy,
        /// Suggested resolution (only meaningful for Rename).
        suggested: Option<PathBuf>,
    },
}

/// Detect whether `destination` already exists on the filesystem.
pub fn destination_exists(destination: &Path) -> bool {
    destination.exists()
}

/// Resolve a collision given a desired destination and a conflict policy.
///
/// For `Rename`, returns a free path by appending ` (1)`, ` (2)`, ... before
/// the extension. For `Skip`, returns a `Conflict` variant with no suggested
/// path (caller leaves the file in place).
///
/// The check is a snapshot; `file_ops.rs` re-verifies at transfer time to
/// bound TOCTOU races.
pub fn resolve_collision(
    destination: &Path,
    policy: super::rules::ConflictPolicy,
) -> CoreResult<Resolution> {
    if !destination_exists(destination) {
        return Ok(Resolution::Free(destination.to_path_buf()));
    }

    match policy {
        super::rules::ConflictPolicy::Rename => {
            let suggested = find_free_name(destination)?;
            Ok(Resolution::Conflict {
                original: destination.to_path_buf(),
                policy,
                suggested: Some(suggested),
            })
        }
        super::rules::ConflictPolicy::Skip => Ok(Resolution::Conflict {
            original: destination.to_path_buf(),
            policy,
            suggested: None,
        }),
    }
}

/// Find a free name by appending ` (1)`, ` (2)`, ... before the extension.
/// Bounded to avoid infinite loops on full/unusual filesystems.
const MAX_RENAME_ATTEMPTS: u64 = 10_000;

fn find_free_name(destination: &Path) -> CoreResult<PathBuf> {
    let stem = destination
        .file_stem()
        .ok_or_else(|| CoreError::Conflict(format!("invalid destination path: {}", destination.display())))?
        .to_string_lossy()
        .into_owned();
    let ext = destination.extension().map(|e| e.to_string_lossy().into_owned());
    let parent = destination.parent().unwrap_or(Path::new(""));

    for i in 1..=MAX_RENAME_ATTEMPTS {
        let candidate = if let Some(ref e) = ext {
            parent.join(format!("{} ({}).{}", stem, i, e))
        } else {
            parent.join(format!("{} ({})", stem, i))
        };
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    Err(CoreError::Conflict(format!(
        "could not find a free name after {} attempts for {}",
        MAX_RENAME_ATTEMPTS,
        destination.display()
    )))
}

/// Re-verify at transfer time that the destination is still free (or matches
/// the expected free name). Returns an error if the destination appeared
/// between planning and execution, bounding TOCTOU races.
pub fn verify_still_free(destination: &Path) -> CoreResult<()> {
    if destination.exists() {
        return Err(CoreError::Conflict(format!(
            "destination appeared during transfer: {}",
            destination.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    #[test]
    fn free_destination_returns_free() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let dest = tmp.join("newfile.txt").to_path_buf();
        match resolve_collision(&dest, super::super::rules::ConflictPolicy::Rename) {
            Ok(Resolution::Free(p)) => assert_eq!(p, dest),
            other => panic!("expected Free, got {:?}", other),
        }
    }

    #[test]
    fn rename_finds_free_name() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let dest = tmp.join("file.txt").to_path_buf();
        File::create(&dest).unwrap();

        match resolve_collision(&dest, super::super::rules::ConflictPolicy::Rename) {
            Ok(Resolution::Conflict { suggested: Some(p), .. }) => {
                assert!(!p.exists());
                assert_eq!(p.file_name().unwrap(), "file (1).txt");
            }
            other => panic!("expected Conflict with suggested, got {:?}", other),
        }
    }

    #[test]
    fn skip_returns_conflict_no_suggestion() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let dest = tmp.join("file.txt").to_path_buf();
        File::create(&dest).unwrap();

        match resolve_collision(&dest, super::super::rules::ConflictPolicy::Skip) {
            Ok(Resolution::Conflict { suggested: None, .. }) => {}
            other => panic!("expected Conflict with no suggestion, got {:?}", other),
        }
    }

    #[test]
    fn verify_still_free_errors_if_exists() {
        let tmp = std::env::temp_dir().join(format!("cluttr-test-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&tmp).unwrap();
        let dest = tmp.join("file.txt").to_path_buf();
        File::create(&dest).unwrap();
        assert!(verify_still_free(&dest).is_err());
    }
}
