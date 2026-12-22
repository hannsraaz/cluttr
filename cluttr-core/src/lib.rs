//! # cluttr-core
//!
//! Core sorting engine, file safety, rules, history, and configuration for Cluttr.
//!
//! This crate is intentionally independent of any GUI so that the safety-critical
//! sorting logic can be unit-tested in isolation.
//!
//! # Safety philosophy
//!
//! - Never silently overwrite an existing file.
//! - Cross-volume moves copy → verify → delete source.
//! - Symlinks, junctions and reparse points are never followed.
//! - Destination directories inside monitored sources are auto-excluded from
//!   re-sorting (prevents loops without restricting legitimate workflows).
//! - Ambiguous filesystem states are treated conservatively.

pub mod config;
pub mod conflicts;
pub mod error;
pub mod file_ops;
pub mod history;
pub mod path_validation;
pub mod rules;
pub mod sorter;
pub mod stability;
pub mod watcher;

// Centralized branding so the name can be changed in one place.
pub const CLUTTR_APP_NAME: &str = "Cluttr";
pub const CLUTTR_APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branding_constants_are_non_empty() {
        assert!(!CLUTTR_APP_NAME.is_empty());
        assert!(!CLUTTR_APP_VERSION.is_empty());
    }
}
