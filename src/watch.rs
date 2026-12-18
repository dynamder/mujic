//! Lightweight project fingerprinting for `mujic watch`.
//!
//! The watcher polls metadata (path, modification time, size) of project files, excluding
//! build outputs (`target/`), VCS metadata (`.git/`) and the optional `reference/` folder.
//! It deliberately avoids a native filesystem-notification dependency: polling works on every
//! platform and keeps project files as the only source of truth.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub modified: Option<SystemTime>,
    pub len: u64,
}

/// Metadata snapshot of all watched files, keyed by paths relative to the project root.
pub type WatchSnapshot = BTreeMap<PathBuf, FileStamp>;

fn skipped_directory(name: &str) -> bool {
    matches!(name, "target" | ".git" | "reference")
}

/// Build a metadata snapshot for a project. Missing or transient files are skipped so a scan
/// racing with an editor save does not fail the watcher.
pub fn snapshot_project(root: &Path) -> Result<WatchSnapshot> {
    let mut snapshot = WatchSnapshot::new();
    if root.is_dir() {
        snapshot_directory(root, root, &mut snapshot)?;
    }
    Ok(snapshot)
}

fn snapshot_directory(root: &Path, directory: &Path, snapshot: &mut WatchSnapshot) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(directory)
        .with_context(|| format!("failed to watch {}", directory.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();
    for path in entries {
        let relative = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
        if let Some(first) = relative.components().next() {
            if let Some(name) = first.as_os_str().to_str() {
                if skipped_directory(name) {
                    continue;
                }
            }
        }
        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if metadata.is_dir() {
            snapshot_directory(root, &path, snapshot)?;
        } else if metadata.is_file() {
            snapshot.insert(
                relative,
                FileStamp {
                    modified: metadata.modified().ok(),
                    len: metadata.len(),
                },
            );
        }
    }
    Ok(())
}

/// Human-readable paths whose metadata was added, changed or removed between snapshots.
pub fn changed_files(previous: &WatchSnapshot, current: &WatchSnapshot) -> Vec<String> {
    let mut changed: Vec<String> = Vec::new();
    for (path, stamp) in current {
        if previous.get(path) != Some(stamp) {
            changed.push(display_relative(path));
        }
    }
    for path in previous.keys() {
        if !current.contains_key(path) {
            changed.push(display_relative(path));
        }
    }
    changed.sort();
    changed.dedup();
    changed
}

fn display_relative(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mujic-watch-{}-{}-{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn snapshot_detects_edits_and_ignores_build_outputs() {
        let root = temp_dir("basic");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("target")).unwrap();
        fs::create_dir_all(root.join("reference")).unwrap();
        fs::write(root.join("src/main.scm"), "(define x 1)\n").unwrap();
        fs::write(root.join("target/out.wav"), [1_u8, 2, 3]).unwrap();
        fs::write(root.join("reference/ref.wav"), [4_u8, 5]).unwrap();

        let first = snapshot_project(&root).unwrap();
        assert!(first.contains_key(Path::new("src/main.scm")));
        assert!(!first.keys().any(|path| path.starts_with("target")));
        assert!(!first.keys().any(|path| path.starts_with("reference")));

        fs::write(root.join("src/main.scm"), "(define x 100)\n").unwrap();
        fs::write(root.join("src/new.scm"), "(define y 2)\n").unwrap();
        fs::write(root.join("target/out.wav"), [1_u8, 2, 3, 4]).unwrap();
        let second = snapshot_project(&root).unwrap();
        let changed = changed_files(&first, &second);
        assert!(changed.contains(&"src/main.scm".to_string()));
        assert!(changed.contains(&"src/new.scm".to_string()));
        assert!(!changed.iter().any(|path| path.contains("target")));

        fs::remove_file(root.join("src/new.scm")).unwrap();
        let third = snapshot_project(&root).unwrap();
        let removed = changed_files(&second, &third);
        assert_eq!(removed, vec!["src/new.scm".to_string()]);
        let _ = fs::remove_dir_all(&root);
    }
}
