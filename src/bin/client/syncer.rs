use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use polysync::model::{ShortID, VersionRelation, VersionVector};
use polysync::scanner::{self, MtimeEntry, ScannedFile};
use rusqlite::Connection;

use crate::db;

/// Conflict resolution strategy.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ConflictStrategy {
    /// Prompt the user interactively (stdin/stdout).
    Interactive,
    /// Auto-accept the version with the later mtime (remote if same).
    Latest,
    /// Always keep the local version, reject remote.
    KeepLocal,
    /// Always accept the remote version.
    KeepRemote,
}

/// A single file change detected during scanning.
#[derive(Debug, Clone)]
pub struct ScanEntry {
    pub path: String,
    pub size: u64,
    pub hash: String,
    pub mtime: i64,
    pub change: FileChange,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
}

/// Result of scanning a folder for changes (read-only).
#[derive(Debug, Clone)]
pub struct ScanReport {
    pub entries: Vec<ScanEntry>,
    pub total_size: u64,
}

/// Payload for a single file sync operation.
#[derive(Debug, Clone)]
pub struct SyncPayload {
    pub folder_label: String,
    pub name: String,
    pub size: u64,
    pub hash: String,
    pub mtime: i64,
    pub modified_by: String,
    pub deleted: bool,
    pub version_json: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ApplyResult {
    Accepted,
    Rejected,
    Conflict,
}

/// Scan a folder, detect changes against DB mtimes, and hash new/modified files.
/// Read-only: does not read file data into memory, does not modify version vectors,
/// does not write to the DB. Returns a report suitable for display or further processing.
pub fn scan_folder_changes(
    conn: &Connection,
    folder_label: &str,
    folder_path: &Path,
) -> anyhow::Result<ScanReport> {
    let prev_mtimes: HashMap<PathBuf, MtimeEntry> = db::list_mtimes(conn, folder_label)?
        .into_iter()
        .map(|(path, mtime)| {
            let size = db::get_file(conn, folder_label, &path)
                .ok()
                .flatten()
                .map(|f| f.size)
                .unwrap_or(0);
            (PathBuf::from(&path), MtimeEntry { mtime, size })
        })
        .collect();

    let current_files = scanner::scan_folder(folder_path).context("failed to scan folder")?;
    let changes = scanner::detect_changes(&prev_mtimes, &current_files);

    let modified_paths: std::collections::HashSet<PathBuf> =
        changes.modified.iter().map(|f| f.path.clone()).collect();

    let mut entries = Vec::new();
    let mut total_size = 0u64;

    for file in changes.added.iter().chain(changes.modified.iter()) {
        let abs_path = folder_path.join(&file.path);
        let hash = scanner::hash_file(&abs_path)
            .with_context(|| format!("failed to hash {:?}", abs_path))?;
        total_size += file.size;
        let change = if modified_paths.contains(&file.path) {
            FileChange::Modified
        } else {
            FileChange::Added
        };
        entries.push(ScanEntry {
            path: file.path.to_str().unwrap_or("").to_string(),
            size: file.size,
            hash,
            mtime: file.mtime,
            change,
        });
    }

    for path in &changes.deleted {
        entries.push(ScanEntry {
            path: path.to_str().unwrap_or("").to_string(),
            size: 0,
            hash: String::new(),
            mtime: 0,
            change: FileChange::Deleted,
        });
    }

    Ok(ScanReport {
        entries,
        total_size,
    })
}

/// Scan a folder, detect changes against DB mtimes, hash new/modified files,
/// and build sync payloads ready to send to the server.
pub fn prepare_changes(
    conn: &Connection,
    folder_label: &str,
    folder_path: &Path,
    device_id: &str,
) -> anyhow::Result<Vec<SyncPayload>> {
    let report = scan_folder_changes(conn, folder_label, folder_path)?;

    let mut payloads = Vec::new();

    for entry in &report.entries {
        if entry.change == FileChange::Deleted {
            let version: VersionVector = match db::get_file(conn, folder_label, &entry.path)? {
                Some(f) => serde_json::from_str(&f.version_json).unwrap_or_default(),
                None => VersionVector::new(),
            };

            let mut new_version = version;
            let short_id = parse_device_id(device_id)?;
            new_version.increment(short_id);
            let version_json =
                serde_json::to_string(&new_version).context("failed to serialize version")?;

            payloads.push(SyncPayload {
                folder_label: folder_label.to_string(),
                name: entry.path.clone(),
                size: 0,
                hash: String::new(),
                mtime: 0,
                modified_by: device_id.to_string(),
                deleted: true,
                version_json,
                data: Vec::new(),
            });
        } else {
            let abs_path = folder_path.join(&entry.path);
            let data = std::fs::read(&abs_path)
                .with_context(|| format!("failed to read {:?}", abs_path))?;

            let mut version: VersionVector = match db::get_file(conn, folder_label, &entry.path)? {
                Some(f) => serde_json::from_str(&f.version_json).unwrap_or_default(),
                None => VersionVector::new(),
            };

            let short_id = parse_device_id(device_id)?;
            version.increment(short_id);
            let version_json =
                serde_json::to_string(&version).context("failed to serialize version")?;

            payloads.push(SyncPayload {
                folder_label: folder_label.to_string(),
                name: entry.path.clone(),
                size: entry.size,
                hash: entry.hash.clone(),
                mtime: entry.mtime,
                modified_by: device_id.to_string(),
                deleted: false,
                version_json,
                data,
            });
        }
    }

    Ok(payloads)
}

/// Apply an incoming sync to the local filesystem and update the DB.
/// When `strategy` is `Interactive` and a concurrent conflict is detected,
/// returns `ApplyResult::Conflict` without modifying the filesystem.
#[allow(clippy::too_many_arguments)]
pub fn apply_incoming(
    conn: &Connection,
    folder_path: &Path,
    folder_label: &str,
    name: &str,
    size: u64,
    hash: &str,
    mtime: i64,
    _modified_by: &str,
    deleted: bool,
    version_json: &str,
    data: &[u8],
    conflict_strategy: ConflictStrategy,
) -> anyhow::Result<ApplyResult> {
    let incoming_version: VersionVector = serde_json::from_str(version_json).unwrap_or_default();

    let local_file = db::get_file(conn, folder_label, name)?;
    let local_version: VersionVector = local_file
        .as_ref()
        .and_then(|f| serde_json::from_str(&f.version_json).ok())
        .unwrap_or_default();

    let relation = incoming_version.relation(&local_version);

    match relation {
        VersionRelation::Dominated => Ok(ApplyResult::Rejected),
        VersionRelation::Equal | VersionRelation::Dominates => {
            apply_file_write(
                folder_path,
                folder_label,
                name,
                size,
                hash,
                mtime,
                deleted,
                version_json,
                data,
                conn,
            )?;
            Ok(ApplyResult::Accepted)
        }
        VersionRelation::Concurrent => match conflict_strategy {
            ConflictStrategy::KeepLocal => Ok(ApplyResult::Rejected),
            ConflictStrategy::Interactive => Ok(ApplyResult::Conflict),
            ConflictStrategy::Latest | ConflictStrategy::KeepRemote => {
                apply_file_write(
                    folder_path,
                    folder_label,
                    name,
                    size,
                    hash,
                    mtime,
                    deleted,
                    version_json,
                    data,
                    conn,
                )?;
                Ok(ApplyResult::Conflict)
            }
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_file_write(
    folder_path: &Path,
    folder_label: &str,
    name: &str,
    size: u64,
    hash: &str,
    mtime: i64,
    deleted: bool,
    version_json: &str,
    data: &[u8],
    conn: &Connection,
) -> anyhow::Result<()> {
    // Validate name doesn't escape folder_path via path traversal
    if name.contains("..") {
        anyhow::bail!("rejected path traversal in sync name: {name:?}");
    }
    let abs_path = folder_path.join(name);
    let canonical = abs_path.canonicalize().unwrap_or_else(|_| abs_path.clone());
    let canonical_folder = folder_path
        .canonicalize()
        .unwrap_or_else(|_| folder_path.to_path_buf());
    if !canonical.starts_with(&canonical_folder) {
        anyhow::bail!("rejected path outside sync folder: {name:?}");
    }

    if abs_path.exists() {
        let stversions = folder_path.join(".stversions");
        std::fs::create_dir_all(&stversions).ok();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let archive_path = polysync::versioner::version_path(
            name,
            &stversions,
            ts.as_secs() as i64,
            ts.subsec_millis(),
        );
        std::fs::rename(&abs_path, &archive_path).ok();
    }

    if deleted {
        std::fs::remove_file(&abs_path).ok();
    } else {
        if let Some(parent) = abs_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create dir {:?}", parent))?;
        }
        std::fs::write(&abs_path, data)
            .with_context(|| format!("failed to write {:?}", abs_path))?;
    }

    db::upsert_file(conn, folder_label, name, size, hash, mtime, version_json)?;
    db::upsert_mtime(conn, folder_label, name, mtime)?;

    Ok(())
}

/// Record mtimes after successful sync to avoid re-syncing unchanged files.
pub fn record_mtimes(
    conn: &Connection,
    folder_label: &str,
    files: &[ScannedFile],
) -> anyhow::Result<()> {
    for file in files {
        let path = file.path.to_str().unwrap_or("");
        db::upsert_mtime(conn, folder_label, path, file.mtime)?;
    }
    Ok(())
}

fn parse_device_id(device_id: &str) -> anyhow::Result<ShortID> {
    device_id
        .parse()
        .map_err(|e| anyhow::anyhow!("invalid device ID (must be 16 hex chars): {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::init_db(&conn).unwrap();
        conn
    }

    fn device_id() -> String {
        "0000000000000001".to_string()
    }

    // ── scan_folder_changes ──

    #[test]
    fn scan_detects_new_file() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hello.txt"), b"hello world").unwrap();

        let report = scan_folder_changes(&conn, "docs", dir.path()).unwrap();
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].path, "hello.txt");
        assert_eq!(report.entries[0].size, 11);
        assert!(!report.entries[0].hash.is_empty());
        assert_eq!(report.entries[0].change, FileChange::Added);
    }

    #[test]
    fn scan_detects_modified_file() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("a.txt");
        std::fs::write(&file_path, b"v2").unwrap();

        let mtime = std::fs::metadata(&file_path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let _size = std::fs::metadata(&file_path).unwrap().len();
        // Record stale mtime so the file appears modified
        db::upsert_mtime(&conn, "docs", "a.txt", mtime - 10).unwrap();
        db::upsert_file(&conn, "docs", "a.txt", 1, "oldhash", mtime - 10, "{}").unwrap();

        let report = scan_folder_changes(&conn, "docs", dir.path()).unwrap();
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].change, FileChange::Modified);
    }

    #[test]
    fn scan_detects_deleted_file() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        db::upsert_mtime(&conn, "docs", "gone.txt", 100).unwrap();
        db::upsert_file(&conn, "docs", "gone.txt", 10, "abc", 100, r#"{}"#).unwrap();

        let report = scan_folder_changes(&conn, "docs", dir.path()).unwrap();
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].path, "gone.txt");
        assert_eq!(report.entries[0].change, FileChange::Deleted);
    }

    #[test]
    fn scan_no_changes_when_mtimes_match() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("a.txt");
        std::fs::write(&file_path, b"v1").unwrap();

        let mtime = std::fs::metadata(&file_path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let size = std::fs::metadata(&file_path).unwrap().len();
        db::upsert_mtime(&conn, "docs", "a.txt", mtime).unwrap();
        db::upsert_file(&conn, "docs", "a.txt", size, "hash1", mtime, "{}").unwrap();

        let report = scan_folder_changes(&conn, "docs", dir.path()).unwrap();
        assert!(report.entries.is_empty());
    }

    #[test]
    fn scan_empty_folder() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        let report = scan_folder_changes(&conn, "docs", dir.path()).unwrap();
        assert!(report.entries.is_empty());
    }

    #[test]
    fn scan_total_size_is_sum() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"hello").unwrap();
        std::fs::write(dir.path().join("b.txt"), b"world!").unwrap();

        let report = scan_folder_changes(&conn, "docs", dir.path()).unwrap();
        assert_eq!(report.total_size, 11);
    }

    // ── prepare_changes ──

    #[test]
    fn prepare_changes_detects_new_file() {
        let conn = setup_db();
        let did = device_id();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hello.txt"), b"hello world").unwrap();

        let payloads = prepare_changes(&conn, "docs", dir.path(), &did).unwrap();
        assert_eq!(payloads.len(), 1);
        assert_eq!(payloads[0].name, "hello.txt");
        assert_eq!(payloads[0].size, 11);
        assert!(!payloads[0].hash.is_empty());
        assert!(!payloads[0].deleted);
        assert_eq!(payloads[0].data, b"hello world");
    }

    #[test]
    fn prepare_changes_no_changes_when_mtimes_match() {
        let conn = setup_db();
        let did = device_id();
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("a.txt");
        std::fs::write(&file_path, b"v1").unwrap();

        let mtime = std::fs::metadata(&file_path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let size = std::fs::metadata(&file_path).unwrap().len();
        db::upsert_mtime(&conn, "docs", "a.txt", mtime).unwrap();
        db::upsert_file(&conn, "docs", "a.txt", size, "hash1", mtime, "{}").unwrap();

        let payloads = prepare_changes(&conn, "docs", dir.path(), &did).unwrap();
        assert!(payloads.is_empty());
    }

    #[test]
    fn prepare_changes_detects_deleted_file() {
        let conn = setup_db();
        let did = device_id();
        let dir = tempfile::tempdir().unwrap();

        db::upsert_mtime(&conn, "docs", "gone.txt", 100).unwrap();
        db::upsert_file(
            &conn,
            "docs",
            "gone.txt",
            10,
            "abc",
            100,
            r#"{"counters":{"0000000000000001":1}}"#,
        )
        .unwrap();

        let payloads = prepare_changes(&conn, "docs", dir.path(), &did).unwrap();
        let del = payloads.iter().find(|p| p.name == "gone.txt");
        assert!(del.is_some());
        assert!(del.unwrap().deleted);
    }

    #[test]
    fn prepare_changes_empty_folder() {
        let conn = setup_db();
        let did = device_id();
        let dir = tempfile::tempdir().unwrap();

        let payloads = prepare_changes(&conn, "docs", dir.path(), &did).unwrap();
        assert!(payloads.is_empty());
    }

    // ── apply_incoming ──

    #[test]
    fn apply_incoming_new_file() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        let result = apply_incoming(
            &conn,
            dir.path(),
            "docs",
            "new.txt",
            12,
            "abc123",
            5000,
            "0000000000000002",
            false,
            r#"{"counters":{"0000000000000002":1}}"#,
            b"hello world!",
            ConflictStrategy::Latest,
        )
        .unwrap();

        assert_eq!(result, ApplyResult::Accepted);
        let content = std::fs::read_to_string(dir.path().join("new.txt")).unwrap();
        assert_eq!(content, "hello world!");

        let file = db::get_file(&conn, "docs", "new.txt").unwrap().unwrap();
        assert_eq!(file.size, 12);
        assert_eq!(file.hash, "abc123");
    }

    #[test]
    fn apply_incoming_rejected_when_local_newer() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        std::fs::write(dir.path().join("file.txt"), b"local v2").unwrap();
        db::upsert_file(
            &conn,
            "docs",
            "file.txt",
            8,
            "localhash",
            200,
            r#"{"counters":{"0000000000000001":2}}"#,
        )
        .unwrap();

        let result = apply_incoming(
            &conn,
            dir.path(),
            "docs",
            "file.txt",
            8,
            "remotehash",
            100,
            "0000000000000002",
            false,
            r#"{"counters":{"0000000000000001":1}}"#,
            b"remote v1",
            ConflictStrategy::Latest,
        )
        .unwrap();

        assert_eq!(result, ApplyResult::Rejected);
        let content = std::fs::read_to_string(dir.path().join("file.txt")).unwrap();
        assert_eq!(content, "local v2");
    }

    #[test]
    fn apply_incoming_update_archives_old() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        std::fs::write(dir.path().join("file.txt"), b"local v1").unwrap();
        db::upsert_file(
            &conn,
            "docs",
            "file.txt",
            8,
            "localhash",
            100,
            r#"{"counters":{"0000000000000001":1}}"#,
        )
        .unwrap();

        let result = apply_incoming(
            &conn,
            dir.path(),
            "docs",
            "file.txt",
            8,
            "newhash",
            200,
            "0000000000000002",
            false,
            r#"{"counters":{"0000000000000001":2}}"#,
            b"remote v2",
            ConflictStrategy::Latest,
        )
        .unwrap();

        assert_eq!(result, ApplyResult::Accepted);
        let content = std::fs::read_to_string(dir.path().join("file.txt")).unwrap();
        assert_eq!(content, "remote v2");

        let stversions = dir.path().join(".stversions");
        let count = std::fs::read_dir(&stversions).unwrap().count();
        assert_eq!(count, 1);
    }

    #[test]
    fn apply_incoming_delete() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        std::fs::write(dir.path().join("rm_me.txt"), b"to delete").unwrap();
        db::upsert_file(
            &conn,
            "docs",
            "rm_me.txt",
            9,
            "hash1",
            100,
            r#"{"counters":{"0000000000000001":1}}"#,
        )
        .unwrap();

        let result = apply_incoming(
            &conn,
            dir.path(),
            "docs",
            "rm_me.txt",
            0,
            "",
            0,
            "0000000000000002",
            true,
            r#"{"counters":{"0000000000000001":2}}"#,
            b"",
            ConflictStrategy::Latest,
        )
        .unwrap();

        assert_eq!(result, ApplyResult::Accepted);
        assert!(!dir.path().join("rm_me.txt").exists());
    }

    #[test]
    fn apply_incoming_nested_path() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        let result = apply_incoming(
            &conn,
            dir.path(),
            "docs",
            "sub/deep/file.txt",
            6,
            "hash",
            300,
            "0000000000000002",
            false,
            r#"{"counters":{"0000000000000002":1}}"#,
            b"nested",
            ConflictStrategy::Latest,
        )
        .unwrap();

        assert_eq!(result, ApplyResult::Accepted);
        let content = std::fs::read_to_string(dir.path().join("sub/deep/file.txt")).unwrap();
        assert_eq!(content, "nested");
    }

    #[test]
    fn apply_incoming_concurrent_still_accepted() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        std::fs::write(dir.path().join("c.txt"), b"local").unwrap();
        db::upsert_file(
            &conn,
            "docs",
            "c.txt",
            5,
            "localhash",
            100,
            r#"{"counters":{"0000000000000001":1}}"#,
        )
        .unwrap();

        let result = apply_incoming(
            &conn,
            dir.path(),
            "docs",
            "c.txt",
            7,
            "remotehash",
            200,
            "0000000000000002",
            false,
            r#"{"counters":{"0000000000000002":1}}"#,
            b"remote!",
            ConflictStrategy::Latest,
        )
        .unwrap();

        assert_eq!(result, ApplyResult::Conflict);
        let content = std::fs::read_to_string(dir.path().join("c.txt")).unwrap();
        assert_eq!(content, "remote!");
    }

    #[test]
    fn conflict_strategy_keep_local_rejects() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        std::fs::write(dir.path().join("c.txt"), b"local").unwrap();
        db::upsert_file(
            &conn,
            "docs",
            "c.txt",
            5,
            "localhash",
            100,
            r#"{"counters":{"0000000000000001":1}}"#,
        )
        .unwrap();

        let result = apply_incoming(
            &conn,
            dir.path(),
            "docs",
            "c.txt",
            7,
            "remotehash",
            200,
            "0000000000000002",
            false,
            r#"{"counters":{"0000000000000002":1}}"#,
            b"remote!",
            ConflictStrategy::KeepLocal,
        )
        .unwrap();

        assert_eq!(result, ApplyResult::Rejected);
        let content = std::fs::read_to_string(dir.path().join("c.txt")).unwrap();
        assert_eq!(content, "local");
    }

    #[test]
    fn conflict_strategy_interactive_returns_conflict_without_writing() {
        let conn = setup_db();
        let dir = tempfile::tempdir().unwrap();

        std::fs::write(dir.path().join("c.txt"), b"local").unwrap();
        db::upsert_file(
            &conn,
            "docs",
            "c.txt",
            5,
            "localhash",
            100,
            r#"{"counters":{"0000000000000001":1}}"#,
        )
        .unwrap();

        let result = apply_incoming(
            &conn,
            dir.path(),
            "docs",
            "c.txt",
            7,
            "remotehash",
            200,
            "0000000000000002",
            false,
            r#"{"counters":{"0000000000000002":1}}"#,
            b"remote!",
            ConflictStrategy::Interactive,
        )
        .unwrap();

        assert_eq!(result, ApplyResult::Conflict);
        // Local file should be preserved (not overwritten)
        let content = std::fs::read_to_string(dir.path().join("c.txt")).unwrap();
        assert_eq!(content, "local");
    }
}
