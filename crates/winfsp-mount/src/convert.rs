//! Platformonafhankelijke omzettingen tussen Windows en de Mac.
//! Los van `fs.rs` zodat ze ook op macOS getest kunnen worden.

#![cfg_attr(not(windows), allow(dead_code))]

use std::time::{SystemTime, UNIX_EPOCH};

use sftp_core::{Entry, EntryKind};

pub const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
pub const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

/// Aantal 100ns-intervallen tussen 1601-01-01 (Windows) en 1970-01-01 (Unix).
const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;

/// `\Documents\a.txt` onder root `/Users/addy` wordt `/Users/addy/Documents/a.txt`.
pub fn to_remote(root: &str, windows_path: &str) -> String {
    let root = root.trim_end_matches('/');
    let rest: Vec<&str> = windows_path.split('\\').filter(|p| !p.is_empty()).collect();
    match (root.is_empty(), rest.is_empty()) {
        (true, true) => "/".to_owned(),
        (false, true) => root.to_owned(),
        _ => format!("{root}/{}", rest.join("/")),
    }
}

/// Tijd als Windows FILETIME (100ns sinds 1601). Onbekend = 0.
pub fn to_filetime(t: Option<SystemTime>) -> u64 {
    t.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| EPOCH_DIFF_100NS + (d.as_nanos() / 100) as u64)
        .unwrap_or(0)
}

/// Windows-bestandskenmerken. Bestanden die met een punt beginnen zijn
/// verborgen, net als in de Finder.
pub fn attributes(entry: &Entry) -> u32 {
    let mut attrs = 0;
    if entry.kind == EntryKind::Dir {
        attrs |= FILE_ATTRIBUTE_DIRECTORY;
    }
    if entry.readonly && entry.kind != EntryKind::Dir {
        attrs |= FILE_ATTRIBUTE_READONLY;
    }
    if entry.name.starts_with('.') && entry.name != "." && entry.name != ".." {
        attrs |= FILE_ATTRIBUTE_HIDDEN;
    }
    if attrs == 0 {
        attrs = FILE_ATTRIBUTE_NORMAL;
    }
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn entry(name: &str, kind: EntryKind, readonly: bool) -> Entry {
        Entry {
            name: name.into(),
            kind,
            size: 0,
            modified: None,
            accessed: None,
            readonly,
        }
    }

    #[test]
    fn paths() {
        assert_eq!(to_remote("/Users/addy", "\\"), "/Users/addy");
        assert_eq!(
            to_remote("/Users/addy/", "\\a\\b.txt"),
            "/Users/addy/a/b.txt"
        );
        assert_eq!(to_remote("/", "\\"), "/");
        assert_eq!(to_remote("/", "\\Volumes"), "/Volumes");
    }

    #[test]
    fn filetime() {
        assert_eq!(to_filetime(None), 0);
        assert_eq!(to_filetime(Some(UNIX_EPOCH)), EPOCH_DIFF_100NS);
        let t = UNIX_EPOCH + Duration::from_secs(1);
        assert_eq!(to_filetime(Some(t)), EPOCH_DIFF_100NS + 10_000_000);
    }

    #[test]
    fn attrs() {
        assert_eq!(
            attributes(&entry("a.txt", EntryKind::File, false)),
            FILE_ATTRIBUTE_NORMAL
        );
        assert_eq!(
            attributes(&entry("map", EntryKind::Dir, false)),
            FILE_ATTRIBUTE_DIRECTORY
        );
        assert_eq!(
            attributes(&entry(".zshrc", EntryKind::File, true)),
            FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY
        );
    }
}
