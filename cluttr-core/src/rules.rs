//! Rule engine: rule definitions, condition matching, priority ordering,
//! and the default category rule set.
//!
//! Rules are pure data plus matching logic. They contain no filesystem
//! side effects, so they can be tested in isolation.

use crate::error::CoreError;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// A single sorting rule.
///
/// Conditions within a rule are ANDed: a file must match every condition.
/// Rules are evaluated in priority order (lowest number = highest priority);
/// the first matching rule wins.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Lower number = higher priority. 0 is highest.
    pub priority: u32,
    pub conditions: Vec<Condition>,
    pub destination: String,
    pub conflict_policy: ConflictPolicy,
}

/// How to handle a file-name collision at the destination.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    /// Rename the moved file to a free name (e.g. `photo (1).jpg`).
    #[default]
    Rename,
    /// Skip the file; leave it in place and record the skip.
    Skip,
}

/// A single condition within a rule. All conditions of a rule must match.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "value")]
pub enum Condition {
    /// File extension matches one of the listed extensions (case-insensitive,
    /// with or without leading dot).
    Extensions(Vec<String>),
    /// File name equals one of the listed names (case-insensitive on Windows).
    Filename(Vec<String>),
    /// File name matches the glob pattern (regex is used for glob-like matching).
    NamePattern(String),
    /// File name matches the full regular expression.
    Regex(String),
    /// File size is at least this many bytes.
    MinSize(u64),
    /// File size is at most this many bytes.
    MaxSize(u64),
    /// File was created at or after this timestamp (RFC3339).
    CreatedAfter(String),
    /// File was created at or before this timestamp (RFC3339).
    CreatedBefore(String),
    /// File was modified at or after this timestamp (RFC3339).
    ModifiedAfter(String),
    /// File was modified at or before this timestamp (RFC3339).
    ModifiedBefore(String),
    /// File belongs to one of the listed categories.
    Category(Vec<String>),
}

/// The result of evaluating a rule against a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchResult {
    Matched,
    NotMatched,
}

/// Predefined file categories used by default rules and by the `Category`
/// condition.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum Category {
    Images,
    Videos,
    Audio,
    Documents,
    Archives,
    Executables,
    SourceCode,
    Fonts,
    DiskImages,
    Other,
}

impl Category {
    pub fn as_str(&self) -> &'static str {
        match self {
            Category::Images => "images",
            Category::Videos => "videos",
            Category::Audio => "audio",
            Category::Documents => "documents",
            Category::Archives => "archives",
            Category::Executables => "executables",
            Category::SourceCode => "source_code",
            Category::Fonts => "fonts",
            Category::DiskImages => "disk_images",
            Category::Other => "other",
        }
    }

    pub fn extensions(&self) -> &'static [&'static str] {
        match self {
            Category::Images => &[
                "jpg", "jpeg", "png", "gif", "bmp", "webp", "svg", "ico", "tiff", "psd",
            ],
            Category::Videos => &[
                "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpg", "mpeg",
            ],
            Category::Audio => &["mp3", "wav", "flac", "aac", "ogg", "wma", "m4a", "opus"],
            Category::Documents => &[
                "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "rtf", "odt",
                "ods", "odp", "md", "csv",
            ],
            Category::Archives => &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso"],
            Category::Executables => &["exe", "msi", "bat", "cmd", "com", "ps1", "sh", "app"],
            Category::SourceCode => &[
                "rs", "py", "js", "ts", "jsx", "tsx", "c", "cpp", "h", "hpp", "cs",
                "java", "kt", "swift", "go", "rb", "php", "html", "css", "json",
                "toml", "yaml", "yml", "xml",
            ],
            Category::Fonts => &["ttf", "otf", "woff", "woff2", "eot", "pfb"],
            Category::DiskImages => &["iso", "img", "dmg", "vhd", "vhdx"],
            Category::Other => &[],
        }
    }

    pub fn all() -> &'static [Category] {
        &[
            Category::Images,
            Category::Videos,
            Category::Audio,
            Category::Documents,
            Category::Archives,
            Category::Executables,
            Category::SourceCode,
            Category::Fonts,
            Category::DiskImages,
            Category::Other,
        ]
    }
}

/// Extension of a file path (lowercased, without leading dot).
pub fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
}

/// File name as a string.
pub fn file_name_of(path: &Path) -> Option<String> {
    path.file_name().and_then(|n| n.to_str()).map(|n| n.to_owned())
}

/// Category inferred from extension, or `Other` if unknown.
pub fn category_of(path: &Path) -> Category {
    let ext = match extension_of(path) {
        Some(e) => e,
        None => return Category::Other,
    };
    for cat in Category::all() {
        if *cat == Category::Other {
            continue;
        }
        if cat.extensions().iter().any(|e| e.eq_ignore_ascii_case(&ext)) {
            return *cat;
        }
    }
    Category::Other
}

/// Build the default rule set. Each default category gets one rule pointing
/// to a `<category>` subdirectory under a configurable base destination.
/// All rules are enabled by default with `Rename` conflict policy.
pub fn default_rules(base_destination: &str) -> Vec<Rule> {
    let mut rules = Vec::new();
    let mut priority: u32 = 0;

    for cat in Category::all() {
        if *cat == Category::Other {
            continue;
        }
        rules.push(Rule {
            id: uuid_like_id(&format!("default-{}", cat.as_str())),
            name: format!("Default: {}", cat.as_str().replace('_', " ")),
            enabled: true,
            priority,
            conditions: vec![Condition::Extensions(cat.extensions().iter().map(|e| e.to_string()).collect())],
            destination: format!("{}/{}", base_destination, cat.as_str()),
            conflict_policy: ConflictPolicy::Rename,
        });
        priority += 1;
    }

    // Catch-all "Other" rule runs last (lowest priority).
    rules.push(Rule {
        id: "default-other".to_string(),
        name: "Default: Other".to_string(),
        enabled: true,
        priority,
        conditions: vec![Condition::Category(vec!["other".to_string()])],
        destination: format!("{}/other", base_destination),
        conflict_policy: ConflictPolicy::Rename,
    });

    rules
}

fn uuid_like_id(base: &str) -> String {
    // Deterministic, stable id for default rules. Not a real UUID; default
    // rules are identified by their stable id so they can be updated in place.
    format!("{}-{}", base, default_rule_hash(base))
}

fn default_rule_hash(base: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    base.hash(&mut h);
    format!("{:x}", h.finish())
}

impl Rule {
    /// Evaluate this rule against a file. Returns `MatchResult::Matched` only
    /// if the rule is enabled and every condition matches.
    pub fn evaluate(&self, path: &Path, metadata: &std::fs::Metadata) -> MatchResult {
        if !self.enabled {
            return MatchResult::NotMatched;
        }
        for cond in &self.conditions {
            if !cond.matches(path, metadata) {
                return MatchResult::NotMatched;
            }
        }
        MatchResult::Matched
    }

}

impl Condition {
    /// Check whether this single condition holds for the given file.
    pub fn matches(&self, path: &Path, metadata: &std::fs::Metadata) -> bool {
        match self {
            Condition::Extensions(exts) => {
                let ext = extension_of(path).unwrap_or_default();
                exts.iter().any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(&ext))
            }
            Condition::Filename(names) => {
                let name = file_name_of(path).unwrap_or_default();
                names.iter().any(|n| {
                    #[cfg(target_os = "windows")]
                    {
                        n.eq_ignore_ascii_case(&name)
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        n == &name
                    }
                })
            }
            Condition::NamePattern(pattern) => {
                let name = file_name_of(path).unwrap_or_default();
                glob_match(pattern, &name)
            }
            Condition::Regex(regex_str) => {
                let name = file_name_of(path).unwrap_or_default();
                regex::Regex::new(regex_str)
                    .map(|re| re.is_match(&name))
                    .unwrap_or(false)
            }
            Condition::MinSize(n) => metadata.len() >= *n,
            Condition::MaxSize(n) => metadata.len() <= *n,
            Condition::CreatedAfter(ts_str) => {
                let Ok(ts) = parse_ts(ts_str) else {
                    return false;
                };
                match metadata.created() {
                    Ok(meta_time) => meta_time >= ts,
                    Err(_) => false,
                }
            }
            Condition::CreatedBefore(ts_str) => {
                let Ok(ts) = parse_ts(ts_str) else {
                    return false;
                };
                match metadata.created() {
                    Ok(meta_time) => meta_time <= ts,
                    Err(_) => false,
                }
            }
            Condition::ModifiedAfter(ts_str) => {
                let Ok(ts) = parse_ts(ts_str) else {
                    return false;
                };
                match metadata.modified() {
                    Ok(meta_time) => meta_time >= ts,
                    Err(_) => false,
                }
            }
            Condition::ModifiedBefore(ts_str) => {
                let Ok(ts) = parse_ts(ts_str) else {
                    return false;
                };
                match metadata.modified() {
                    Ok(meta_time) => meta_time <= ts,
                    Err(_) => false,
                }
            }
            Condition::Category(cats) => {
                let cat = category_of(path);
                cats.iter().any(|c| c.as_str() == cat.as_str())
            }
        }
    }
}

/// Glob-like matching: supports `*` (any chars) and `?` (single char).
/// Implemented without the `glob` crate to keep dependencies minimal.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let mut pi = 0;
    let mut ti = 0;
    let mut star: Option<usize> = None;
    let mut match_pos = 0;

    let pattern_chars: Vec<char> = pattern.chars().collect();
    let text_chars: Vec<char> = text.chars().collect();

    while ti < text_chars.len() {
        if pi < pattern_chars.len()
            && (pattern_chars[pi] == text_chars[ti] || pattern_chars[pi] == '?')
        {
            pi += 1;
            ti += 1;
        } else if pi < pattern_chars.len() && pattern_chars[pi] == '*' {
            star = Some(pi);
            match_pos = ti;
            pi += 1;
        } else if let Some(star) = star {
            pi = star + 1;
            match_pos += 1;
            ti = match_pos;
        } else {
            return false;
        }
    }

    while pi < pattern_chars.len() && pattern_chars[pi] == '*' {
        pi += 1;
    }
    pi == pattern_chars.len()
}

fn parse_ts(ts: &str) -> Result<std::time::SystemTime, CoreError> {
    // RFC3339 / ISO8601 parsing without the `chrono` dependency.
    // Accept `YYYY-MM-DDTHH:MM:SSZ` and `YYYY-MM-DDTHH:MM:SS±HH:MM`.
    let trimmed = ts.trim();
    let (dt_str, offset_secs) = if trimmed.find(['+', '-'].as_slice()).is_some() {
        // Find the timezone offset separator (after the date part).
        let sep_idx = trimmed
            .chars()
            .enumerate()
            .find_map(|(i, c)| {
                if (c == '+' || c == '-') && i > 10 {
                    Some(i)
                } else {
                    None
                }
            });
        match sep_idx {
            Some(i) => (&trimmed[..i], parse_offset(&trimmed[i..])),
            None => (trimmed, 0),
        }
    } else if trimmed.ends_with('Z') || trimmed.ends_with('z') {
        (&trimmed[..trimmed.len() - 1], 0)
    } else {
        (trimmed, 0)
    };

    // Parse YYYY-MM-DDTHH:MM:SS
    let parts: Vec<&str> = dt_str.split(['T', 't', ' ', ':'].as_slice()).collect();
    if parts.len() < 6 {
        return Err(CoreError::Config(format!("invalid timestamp: {ts}")));
    }
    let year: i64 = parts[0].parse().map_err(|_| CoreError::Config(format!("invalid timestamp: {ts}")))?;
    let month: u32 = parts[1].parse().map_err(|_| CoreError::Config(format!("invalid timestamp: {ts}")))?;
    let day: u32 = parts[2].parse().map_err(|_| CoreError::Config(format!("invalid timestamp: {ts}")))?;
    let hour: u32 = parts[3].parse().map_err(|_| CoreError::Config(format!("invalid timestamp: {ts}")))?;
    let minute: u32 = parts[4].parse().map_err(|_| CoreError::Config(format!("invalid timestamp: {ts}")))?;
    let second: u32 = parts[5].parse().map_err(|_| CoreError::Config(format!("invalid timestamp: {ts}")))?;

    // Build a SystemTime from calendar date. We do this via the days-since-epoch
    // calculation to avoid pulling in `chrono`.
    let sys = civil_to_system_time(year, month, day, hour, minute, second)
        .ok_or_else(|| CoreError::Config(format!("invalid timestamp: {ts}")))?;
    Ok(sys + std::time::Duration::from_secs(offset_secs as u64))
}

fn parse_offset(offset: &str) -> i64 {
    // ±HH:MM or ±HHMM
    let s = offset.trim_start_matches(['+', '-']);
    let sign = if offset.starts_with('-') { -1i64 } else { 1i64 };
    let (hours, minutes) = if s.contains(':') {
        let p: Vec<&str> = s.split(':').collect();
        (p[0].parse::<i64>().unwrap_or(0), p.get(1).and_then(|m| m.parse::<i64>().ok()).unwrap_or(0))
    } else if s.len() >= 4 {
        (s[..2].parse::<i64>().unwrap_or(0), s[2..4].parse::<i64>().unwrap_or(0))
    } else {
        (s.parse::<i64>().unwrap_or(0), 0)
    };
    sign * (hours * 3600 + minutes * 60)
}

/// Days from civil date (year-month-day) to days since 1970-01-01.
/// Howard Hinnant's algorithm.
fn civil_to_days(y: i64, m: u32, d: u32) -> Option<i64> {
    let y = y + (m as i64 - 14) / 12;
    let m = m as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    Some(era * 146097 + doe - 719468)
}

fn civil_to_system_time(
    y: i64,
    m: u32,
    d: u32,
    h: u32,
    mi: u32,
    s: u32,
) -> Option<std::time::SystemTime> {
    let days = civil_to_days(y, m, d)?;
    let secs = days * 86400 + h as i64 * 3600 + mi as i64 * 60 + s as i64;
    if secs < 0 {
        return None;
    }
    Some(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_matching_is_case_insensitive() {
        let rule = Rule {
            id: "t".into(),
            name: "t".into(),
            enabled: true,
            priority: 0,
            conditions: vec![Condition::Extensions(vec!["JPG".into()])],
            destination: "/dst".into(),
            conflict_policy: ConflictPolicy::Rename,
        };
        let meta = std::fs::metadata("Cargo.toml").unwrap();
        assert_eq!(
            rule.evaluate(Path::new("photo.JPG"), &meta),
            MatchResult::Matched
        );
        assert_eq!(
            rule.evaluate(Path::new("photo.jpg"), &meta),
            MatchResult::Matched
        );
        assert_eq!(
            rule.evaluate(Path::new("photo.png"), &meta),
            MatchResult::NotMatched
        );
    }

    #[test]
    fn disabled_rule_never_matches() {
        let rule = Rule {
            id: "t".into(),
            name: "t".into(),
            enabled: false,
            priority: 0,
            conditions: vec![Condition::Extensions(vec!["jpg".into()])],
            destination: "/dst".into(),
            conflict_policy: ConflictPolicy::Rename,
        };
        let meta = std::fs::metadata("Cargo.toml").unwrap();
        assert_eq!(
            rule.evaluate(Path::new("photo.jpg"), &meta),
            MatchResult::NotMatched
        );
    }

    #[test]
    fn min_size_matches() {
        let rule = Rule {
            id: "t".into(),
            name: "t".into(),
            enabled: true,
            priority: 0,
            conditions: vec![Condition::MinSize(100)],
            destination: "/dst".into(),
            conflict_policy: ConflictPolicy::Rename,
        };
        let meta = std::fs::metadata("Cargo.toml").unwrap();
        assert_eq!(
            rule.evaluate(Path::new("anything.bin"), &meta),
            if meta.len() >= 100 { MatchResult::Matched } else { MatchResult::NotMatched }
        );
    }

    #[test]
    fn regex_matching() {
        let rule = Rule {
            id: "t".into(),
            name: "t".into(),
            enabled: true,
            priority: 0,
            conditions: vec![Condition::Regex(r"^report.*\.pdf$".into())],
            destination: "/dst".into(),
            conflict_policy: ConflictPolicy::Rename,
        };
        let meta = std::fs::metadata("Cargo.toml").unwrap();
        assert_eq!(
            rule.evaluate(Path::new("report2024.pdf"), &meta),
            MatchResult::Matched
        );
        assert_eq!(
            rule.evaluate(Path::new("summary.pdf"), &meta),
            MatchResult::NotMatched
        );
    }

    #[test]
    fn category_inferred_from_extension() {
        assert_eq!(category_of(Path::new("photo.jpg")), Category::Images);
        assert_eq!(category_of(Path::new("song.mp3")), Category::Audio);
        assert_eq!(category_of(Path::new("archive.zip")), Category::Archives);
        assert_eq!(category_of(Path::new("weird.xyzzy")), Category::Other);
    }

    #[test]
    fn default_rules_include_all_categories() {
        let rules = default_rules("/sorted");
        let cats: Vec<&str> = rules.iter().map(|r| r.destination.as_str()).collect();
        assert!(cats.iter().any(|d| d.ends_with("/images")));
        assert!(cats.iter().any(|d| d.ends_with("/video") || d.ends_with("/videos")));
        assert!(cats.iter().any(|d| d.ends_with("/other")));
        // Priorities strictly increasing.
        let prios: Vec<u32> = rules.iter().map(|r| r.priority).collect();
        assert!(prios.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn glob_match_star() {
        assert!(glob_match("*.jpg", "photo.jpg"));
        assert!(!glob_match("*.jpg", "photo.png"));
        assert!(glob_match("report*", "report2024.pdf"));
    }

    #[test]
    fn reserved_name_detection() {
        // `is_reserved_filename` is defined in path_validation; import here.
        use crate::path_validation::is_reserved_filename;
        assert!(is_reserved_filename(Path::new("NUL.txt")));
        assert!(is_reserved_filename(Path::new("CON.log")));
        assert!(!is_reserved_filename(Path::new("notes.txt")));
    }

    #[test]
    fn metadata_creation_time_path() {
        // Just ensure metadata.created() doesn't panic and returns something
        // usable for existing files.
        let meta = std::fs::metadata("Cargo.toml").unwrap();
        let _ = meta.created();
    }
}
