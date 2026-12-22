//! Error types for cluttr-core.
//!
//! All errors carry enough context to present actionable messages to the user
//! and to decide whether an operation is safe to retry.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    /// The requested path does not exist.
    #[error("path not found: {0}")]
    PathNotFound(String),

    /// The path is not a directory when a directory was expected.
    #[error("not a directory: {0}")]
    NotADirectory(String),

    /// The path is a directory when a file was expected.
    #[error("not a file: {0}")]
    NotAFile(String),

    /// Underlying IO error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// A conflict policy could not be applied (e.g. destination exists and
    /// policy is Skip, or Rename could not find a free name).
    #[error("conflict: {0}")]
    Conflict(String),

    /// A file could not be opened because it is locked by another process.
    #[error("file locked: {0}")]
    FileLocked(String),

    /// A path was rejected for safety reasons.
    #[error("path validation rejected: {0}")]
    PathRejected(String),

    /// A sorting loop was detected (destination inside monitored source).
    #[error("sorting loop detected: {0}")]
    SortingLoop(String),

    /// Destination directory is missing and could not be created.
    #[error("destination directory unavailable: {0}")]
    DestinationUnavailable(String),

    /// Insufficient disk space on the destination volume.
    #[error("insufficient disk space: {0}")]
    InsufficientDiskSpace(String),

    /// The file changed during a transfer (size or mtime mismatch).
    #[error("source modified during transfer: {0}")]
    SourceModified(String),

    /// History/undo journal error.
    #[error("history error: {0}")]
    History(String),

    /// Configuration error.
    #[error("configuration error: {0}")]
    Config(String),

    /// Operation cancelled (shutdown in progress).
    #[error("operation cancelled")]
    Cancelled,

    /// An unexpected internal error.
    #[error("internal error: {0}")]
    Internal(String),
}

pub type CoreResult<T> = Result<T, CoreError>;
