//! Path validation and safety checks.
//!
//! Validates user-provided paths, detects symlinks/junctions/reparse points
//! throughout a path (not just the final component), guards system directories,
//! and enforces sorting-loop prevention.
//!
//! # TOCTOU considerations
//!
//! Validation is a snapshot in time. Where it matters (file operations), the
//! underlying OS call is re-checked and failures are treated as errors rather
//! than silently retried. See `file_ops.rs` for the transfer-time guards.

use crate::error::{CoreError, CoreResult};
use std::path::{Path, PathBuf};

/// Directories that must never be sorted, even if a user explicitly adds them.
/// Relative to the system drive root. Case-insensitive comparison on Windows.
const PROTECTED_SYSTEM_DIRS: &[&str] = &[
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "Users",
    "$Recycle.Bin",
    "System Volume Information",
    "Recovery",
];

/// Reserved Windows filenames (case-insensitive, with or without extension).
/// A file named `NUL.txt` or `COM1.log` is reserved regardless of extension.
const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL",
    "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Outcome of checking whether a path is safe to use as a sort destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestinationSafety {
    /// The path is safe to use as a destination.
    Safe,
    /// The path lies inside a monitored source directory and would cause a
    /// sorting loop; it must be auto-excluded from re-sorting.
    InsideMonitoredSource,
}

/// Result of validating a full path.
#[derive(Debug, Clone)]
pub struct ValidationResult {
    pub path: PathBuf,
    /// True if any component of the path is a reparse point / symlink / junction.
    pub contains_reparse_point: bool,
    /// True if the final path component is a reserved Windows filename.
    pub is_reserved_name: bool,
}

/// Check whether `path` (relative to `system_drive`) is a protected system
/// directory. Comparison is case-insensitive on Windows.
pub fn is_protected_system_dir(path: &Path) -> bool {
    let components: Vec<&str> = path.components().filter_map(|c| {
        if let std::path::Component::Normal(s) = c {
            s.to_str()
        } else {
            None
        }
    }).collect();

    if components.is_empty() {
        return false;
    }

    // Compare each leading component against the protected list.
    for (i, comp) in components.iter().enumerate() {
        if PROTECTED_SYSTEM_DIRS.iter().any(|p| {
            #[cfg(target_os = "windows")]
            {
                comp.eq_ignore_ascii_case(p)
            }
            #[cfg(not(target_os = "windows"))]
            {
                comp == *p
            }
        }) {
            // If this is the first component and it matches a protected dir,
            // or we've matched a full protected path prefix, reject.
            if i == 0 {
                return true;
            }
        }
    }
    false
}

/// Check whether the final component of `path` is a reserved Windows filename.
pub fn is_reserved_filename(path: &Path) -> bool {
    let stem = match path.file_name().and_then(|n| n.to_str()) {
        Some(s) => s,
        None => return false,
    };
    // Strip extension for reserved-name comparison (NUL.txt is still reserved).
    let base = stem.split('.').next().unwrap_or(stem);
    RESERVED_NAMES.iter().any(|r| {
        #[cfg(target_os = "windows")]
        {
            base.eq_ignore_ascii_case(r)
        }
        #[cfg(not(target_os = "windows"))]
        {
            base == *r
        }
    })
}

/// Validate a path for use as a source or destination.
///
/// - Rejects paths that resolve into protected system directories.
/// - Reports whether any path component is a reparse point (symlink/junction).
/// - Reports whether the final component is a reserved Windows name.
///
/// `system_drive` is the root of the system drive (e.g. `C:\` on Windows).
/// On non-Windows platforms this is largely a no-op beyond basic checks.
pub fn validate_path(path: &Path, system_drive: Option<&Path>) -> CoreResult<ValidationResult> {
    if !path.exists() {
        // It's acceptable for a destination parent to not exist yet; the
        // caller handles creation. We only require existence for sources.
        return Ok(ValidationResult {
            path: path.to_path_buf(),
            contains_reparse_point: false,
            is_reserved_name: is_reserved_filename(path),
        });
    }

    let canonical = match path.canonicalize() {
        Ok(c) => c,
        Err(e) => return Err(CoreError::PathRejected(format!(
            "cannot canonicalize path: {e}"
        ))),
    };

    // Protected system directory check on the canonical path.
    if let Some(drive) = system_drive
        && let Ok(relative) = canonical.strip_prefix(drive)
            && is_protected_system_dir(relative) {
                return Err(CoreError::PathRejected(format!(
                    "path is inside a protected system directory: {}",
                    path.display()
                )));
            }

    // Walk each component to detect reparse points anywhere in the path.
    let contains_reparse_point = path_has_reparse_point(path);

    Ok(ValidationResult {
        path: canonical,
        contains_reparse_point,
        is_reserved_name: is_reserved_filename(path),
    })
}

/// Walk every component of `path` and detect whether any component is a
/// reparse point (symlink, junction, mount point). This catches reparse
/// points in intermediate directories, not just the final component.
#[cfg(target_os = "windows")]
fn path_has_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use std::path::Component;

    let mut acc = PathBuf::new();
    // Handle drive prefix (e.g. C:)
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                acc.push(component.as_os_str());
                continue;
            }
            Component::Normal(_) | Component::CurDir | Component::ParentDir => {
                acc.push(component);
            }
        }
        if acc.as_os_str().is_empty() {
            continue;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&acc) {
            let attrs = meta.file_attributes();
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x00000400;
            if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return true;
            }
        }
    }
    false
}

#[cfg(not(target_os = "windows"))]
fn path_has_reparse_point(_path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let mut acc = PathBuf::new();
    for component in std::path::Path::new(_path).components() {
        acc.push(component);
        if acc.as_os_str().is_empty() {
            continue;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&acc) {
            if meta.file_type().is_symlink() {
                return true;
            }
        }
    }
    false
}

/// Check whether `destination` is contained within `source` (case-insensitive
/// on Windows). Requires a path-separator boundary after `source` so that
/// `C:\Users\me\Downloads` is NOT considered within `C:\Users\me\Downloads`
/// (equal is fine) but `...Downloads2` is not within `...Downloads`.
///
/// Used for sort-loop prevention: if a managed destination lives inside a
/// monitored source, the destination directory itself is excluded from
/// re-sorting rather than rejecting the configuration.
pub fn is_within(destination: &Path, source: &Path) -> bool {
    let dest = destination.to_string_lossy();
    let src = source.to_string_lossy();

    #[cfg(target_os = "windows")]
    {
        let d = dest.to_lowercase();
        let s = src.to_lowercase();
        if !d.starts_with(&*s) {
            return false;
        }
        let remainder = &d[s.len()..];
        remainder.is_empty()
            || remainder.starts_with('\\')
            || remainder.starts_with('/')
    }
    #[cfg(not(target_os = "windows"))]
    {
        if !dest.starts_with(&*src) {
            return false;
        }
        let remainder = &dest[src.len()..];
        remainder.is_empty() || remainder.starts_with('/')
    }
}

/// Determine destination safety given a destination and a set of monitored
/// sources. Returns `InsideMonitoredSource` if the destination is within any
/// monitored source (so the destination dir itself can be auto-excluded).
pub fn check_destination_safety(
    destination: &Path,
    monitored_sources: &[PathBuf],
) -> DestinationSafety {
    for source in monitored_sources {
        if is_within(destination, source) {
            return DestinationSafety::InsideMonitoredSource;
        }
    }
    DestinationSafety::Safe
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn protected_system_dir_detected() {
        assert!(is_protected_system_dir(Path::new("Windows")));
        assert!(is_protected_system_dir(Path::new("Program Files")));
        assert!(!is_protected_system_dir(Path::new("Downloads")));
        assert!(!is_protected_system_dir(Path::new("My Documents")));
    }

    #[test]
    fn reserved_filename_detected() {
        assert!(is_reserved_filename(Path::new("NUL.txt")));
        assert!(is_reserved_filename(Path::new("COM1.log")));
        assert!(!is_reserved_filename(Path::new("document.pdf")));
        assert!(!is_reserved_filename(Path::new("image.png")));
    }

    #[test]
    fn is_within_case_insensitive_windows() {
        let src = PathBuf::from(r"C:\Users\me\Downloads");
        let dst = PathBuf::from(r"C:\Users\me\Downloads\Images");
        assert!(is_within(&dst, &src));
        let dst2 = PathBuf::from(r"C:\Users\me\Downloads2");
        assert!(!is_within(&dst2, &src));
    }

    #[test]
    fn destination_safety_inside_source() {
        let sources = vec![PathBuf::from(r"C:\Downloads")];
        assert_eq!(
            check_destination_safety(Path::new(r"C:\Downloads\Images"), &sources),
            DestinationSafety::InsideMonitoredSource
        );
        assert_eq!(
            check_destination_safety(Path::new(r"D:\Sorted"), &sources),
            DestinationSafety::Safe
        );
    }
}
