use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

// ── Data types ──

#[derive(Debug, Clone, PartialEq)]
pub struct ScannedFile {
    /// Relative path from folder root.
    pub path: PathBuf,
    pub size: u64,
    pub mtime: i64,
}

#[derive(Debug, Clone)]
pub struct MtimeEntry {
    pub mtime: i64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileChanges {
    pub added: Vec<ScannedFile>,
    pub modified: Vec<ScannedFile>,
    pub deleted: Vec<PathBuf>,
}

// ── 5.1: SHA-256 file hashing ──

/// Compute SHA-256 hex digest of a file. Reads in 8KB chunks.
pub fn hash_file(path: impl AsRef<Path>) -> io::Result<String> {
    let mut file = std::fs::File::open(path.as_ref())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = io::Read::read(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

// ── 5.2: Directory scanning ──

/// Walk a folder and collect file metadata. Hides dotfiles, .stignore, .stversions.
pub fn scan_folder(root: impl AsRef<Path>) -> io::Result<Vec<ScannedFile>> {
    let root = root.as_ref();
    let mut files = Vec::new();

    for entry in walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !is_hidden(e))
    {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let metadata = entry.metadata()?;
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "path not under root"))?;
        files.push(ScannedFile {
            path: relative.to_path_buf(),
            size: metadata.len(),
            mtime: metadata
                .modified()?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64,
        });
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn is_hidden(entry: &walkdir::DirEntry) -> bool {
    entry
        .file_name()
        .to_str()
        .map(|s| s.starts_with('.') || s == ".stignore" || s == ".stversions")
        .unwrap_or(false)
}

// ── 5.3: Change detection ──

/// Compare a previous mtime snapshot against current scan results.
pub fn detect_changes(
    previous: &HashMap<PathBuf, MtimeEntry>,
    current: &[ScannedFile],
) -> FileChanges {
    let current_map: HashMap<&PathBuf, &ScannedFile> =
        current.iter().map(|f| (&f.path, f)).collect();

    let mut changes = FileChanges {
        added: Vec::new(),
        modified: Vec::new(),
        deleted: Vec::new(),
    };

    for file in current {
        match previous.get(&file.path) {
            None => changes.added.push(file.clone()),
            Some(prev) if prev.mtime != file.mtime || prev.size != file.size => {
                changes.modified.push(file.clone())
            }
            _ => {}
        }
    }

    for path in previous.keys() {
        if !current_map.contains_key(path) {
            changes.deleted.push(path.clone());
        }
    }

    changes.deleted.sort();
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // ── 5.1: SHA-256 tests ──

    #[test]
    fn hash_known_content() {
        let mut tmp = tempfile::NamedTempFile::new().unwrap();
        tmp.write_all(b"hello world").unwrap();
        let hash = hash_file(tmp.path()).unwrap();
        assert_eq!(
            hash,
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
        );
    }

    #[test]
    fn hash_empty_file() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let hash = hash_file(tmp.path()).unwrap();
        assert_eq!(
            hash,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn hash_file_not_found() {
        let result = hash_file("/nonexistent/path/file.txt");
        assert!(result.is_err());
    }

    // ── 5.2: Directory scanning tests ──

    #[test]
    fn scan_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        let files = scan_folder(dir.path()).unwrap();
        assert!(files.is_empty());
    }

    #[test]
    fn scan_folder_with_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"aaa").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/b.txt"), b"bbb").unwrap();

        let files = scan_folder(dir.path()).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.path.to_str().unwrap()).collect();
        assert_eq!(names, vec!["a.txt", "sub/b.txt"]);
    }

    #[test]
    fn scan_ignores_hidden_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("visible.txt"), b"x").unwrap();
        std::fs::write(dir.path().join(".hidden"), b"y").unwrap();
        std::fs::write(dir.path().join(".stignore"), b"*.tmp").unwrap();

        let files = scan_folder(dir.path()).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.path.to_str().unwrap()).collect();
        assert_eq!(names, vec!["visible.txt"]);
    }

    #[test]
    fn scanned_file_has_mtime() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file.txt"), b"content").unwrap();

        let files = scan_folder(dir.path()).unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].mtime > 0);
        assert_eq!(files[0].size, 7);
    }

    // ── 5.3: Change detection tests ──

    #[test]
    fn detects_added_files() {
        let prev = HashMap::new();
        let current = vec![ScannedFile {
            path: PathBuf::from("new.txt"),
            size: 10,
            mtime: 100,
        }];
        let changes = detect_changes(&prev, &current);
        assert_eq!(changes.added.len(), 1);
        assert!(changes.modified.is_empty());
        assert!(changes.deleted.is_empty());
    }

    #[test]
    fn detects_modified_files() {
        let mut prev = HashMap::new();
        prev.insert(
            PathBuf::from("file.txt"),
            MtimeEntry {
                mtime: 100,
                size: 10,
            },
        );
        let current = vec![ScannedFile {
            path: PathBuf::from("file.txt"),
            size: 20,
            mtime: 200,
        }];
        let changes = detect_changes(&prev, &current);
        assert!(changes.added.is_empty());
        assert_eq!(changes.modified.len(), 1);
        assert!(changes.deleted.is_empty());
    }

    #[test]
    fn detects_deleted_files() {
        let mut prev = HashMap::new();
        prev.insert(
            PathBuf::from("old.txt"),
            MtimeEntry {
                mtime: 100,
                size: 10,
            },
        );
        let current = vec![];
        let changes = detect_changes(&prev, &current);
        assert!(changes.added.is_empty());
        assert!(changes.modified.is_empty());
        assert_eq!(changes.deleted, vec![PathBuf::from("old.txt")]);
    }

    #[test]
    fn unchanged_file_not_reported() {
        let mut prev = HashMap::new();
        prev.insert(
            PathBuf::from("stable.txt"),
            MtimeEntry {
                mtime: 100,
                size: 10,
            },
        );
        let current = vec![ScannedFile {
            path: PathBuf::from("stable.txt"),
            size: 10,
            mtime: 100,
        }];
        let changes = detect_changes(&prev, &current);
        assert!(changes.added.is_empty());
        assert!(changes.modified.is_empty());
        assert!(changes.deleted.is_empty());
    }
}
