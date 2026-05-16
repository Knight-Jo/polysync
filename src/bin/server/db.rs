use anyhow::Context;
use rusqlite::Connection;
use std::path::Path;

// ── Row types ──

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceRow {
    pub device_id: String,
    pub name: String,
    pub cert_der: Vec<u8>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FolderRow {
    pub id: i64,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubscriberRow {
    pub device_id: String,
    pub device_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GlobalFileRow {
    pub id: i64,
    pub folder_id: i64,
    pub name: String,
    pub size: u64,
    pub hash: String,
    pub mtime: i64,
    pub modified_by: String,
    pub deleted: bool,
    pub version_json: String,
}

// ── Schema initialization ──

pub fn init_db(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS devices (
            device_id   TEXT PRIMARY KEY,
            name        TEXT NOT NULL,
            cert_der    BLOB NOT NULL,
            created_at  INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS folders (
            id    INTEGER PRIMARY KEY AUTOINCREMENT,
            label TEXT NOT NULL UNIQUE
        );

        CREATE TABLE IF NOT EXISTS subscriptions (
            device_id TEXT NOT NULL REFERENCES devices(device_id) ON DELETE CASCADE,
            folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
            PRIMARY KEY (device_id, folder_id)
        );

        CREATE TABLE IF NOT EXISTS global_files (
            id           INTEGER PRIMARY KEY AUTOINCREMENT,
            folder_id    INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
            name         TEXT NOT NULL,
            size         INTEGER NOT NULL DEFAULT 0,
            hash         TEXT NOT NULL DEFAULT '',
            mtime        INTEGER NOT NULL DEFAULT 0,
            modified_by  TEXT NOT NULL DEFAULT '',
            deleted      INTEGER NOT NULL DEFAULT 0,
            version_json TEXT NOT NULL DEFAULT '{}',
            UNIQUE(folder_id, name)
        );

        CREATE TABLE IF NOT EXISTS file_counters (
            file_id   INTEGER NOT NULL REFERENCES global_files(id) ON DELETE CASCADE,
            device_id TEXT NOT NULL REFERENCES devices(device_id) ON DELETE CASCADE,
            counter   INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (file_id, device_id)
        );

        PRAGMA journal_mode = WAL;
        PRAGMA foreign_keys = ON;
        ",
    )
    .context("failed to initialize database schema")?;
    Ok(())
}

// ── Device CRUD ──

pub fn insert_device(
    conn: &Connection,
    device_id: &str,
    name: &str,
    cert_der: &[u8],
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO devices (device_id, name, cert_der, created_at)
         VALUES (?1, ?2, ?3, unixepoch())",
        rusqlite::params![device_id, name, cert_der],
    )
    .context("failed to insert device")?;
    Ok(())
}

pub fn get_device(conn: &Connection, device_id: &str) -> anyhow::Result<Option<DeviceRow>> {
    let mut stmt = conn
        .prepare("SELECT device_id, name, cert_der, created_at FROM devices WHERE device_id = ?1")
        .context("failed to prepare get_device")?;
    let mut rows = stmt
        .query_map(rusqlite::params![device_id], |row| {
            Ok(DeviceRow {
                device_id: row.get(0)?,
                name: row.get(1)?,
                cert_der: row.get(2)?,
                created_at: row.get(3)?,
            })
        })
        .context("failed to query device")?;
    match rows.next() {
        Some(result) => Ok(Some(result?)),
        None => Ok(None),
    }
}

pub fn list_devices(conn: &Connection) -> anyhow::Result<Vec<DeviceRow>> {
    let mut stmt = conn
        .prepare("SELECT device_id, name, cert_der, created_at FROM devices ORDER BY device_id")
        .context("failed to prepare list_devices")?;
    let rows = stmt
        .query_map([], |row| {
            Ok(DeviceRow {
                device_id: row.get(0)?,
                name: row.get(1)?,
                cert_der: row.get(2)?,
                created_at: row.get(3)?,
            })
        })
        .context("failed to query devices")?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub fn delete_device(conn: &Connection, device_id: &str) -> anyhow::Result<bool> {
    let affected = conn
        .execute(
            "DELETE FROM devices WHERE device_id = ?1",
            rusqlite::params![device_id],
        )
        .context("failed to delete device")?;
    Ok(affected > 0)
}

// ── Folder CRUD ──

pub fn insert_folder(conn: &Connection, label: &str) -> anyhow::Result<i64> {
    conn.execute(
        "INSERT OR IGNORE INTO folders (label) VALUES (?1)",
        rusqlite::params![label],
    )
    .context("failed to insert folder")?;
    Ok(conn.last_insert_rowid())
}

pub fn get_folder_by_label(conn: &Connection, label: &str) -> anyhow::Result<Option<FolderRow>> {
    let mut stmt = conn
        .prepare("SELECT id, label FROM folders WHERE label = ?1")
        .context("failed to prepare get_folder")?;
    let mut rows = stmt
        .query_map(rusqlite::params![label], |row| {
            Ok(FolderRow {
                id: row.get(0)?,
                label: row.get(1)?,
            })
        })
        .context("failed to query folder")?;
    match rows.next() {
        Some(result) => Ok(Some(result?)),
        None => Ok(None),
    }
}

pub fn list_folders(conn: &Connection) -> anyhow::Result<Vec<FolderRow>> {
    let mut stmt = conn
        .prepare("SELECT id, label FROM folders ORDER BY id")
        .context("failed to prepare list_folders")?;
    let rows = stmt
        .query_map([], |row| {
            Ok(FolderRow {
                id: row.get(0)?,
                label: row.get(1)?,
            })
        })
        .context("failed to query folders")?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

// ── Subscriptions ──

pub fn subscribe(conn: &Connection, device_id: &str, folder_id: i64) -> anyhow::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO subscriptions (device_id, folder_id) VALUES (?1, ?2)",
        rusqlite::params![device_id, folder_id],
    )
    .context("failed to subscribe device to folder")?;
    Ok(())
}

pub fn unsubscribe(conn: &Connection, device_id: &str, folder_id: i64) -> anyhow::Result<bool> {
    let affected = conn
        .execute(
            "DELETE FROM subscriptions WHERE device_id = ?1 AND folder_id = ?2",
            rusqlite::params![device_id, folder_id],
        )
        .context("failed to unsubscribe device from folder")?;
    Ok(affected > 0)
}

pub fn list_subscribers(conn: &Connection, folder_id: i64) -> anyhow::Result<Vec<SubscriberRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT d.device_id, d.name FROM devices d
             JOIN subscriptions s ON s.device_id = d.device_id
             WHERE s.folder_id = ?1
             ORDER BY d.device_id",
        )
        .context("failed to prepare list_subscribers")?;
    let rows = stmt
        .query_map(rusqlite::params![folder_id], |row| {
            Ok(SubscriberRow {
                device_id: row.get(0)?,
                device_name: row.get(1)?,
            })
        })
        .context("failed to query subscribers")?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub fn list_device_subscriptions(
    conn: &Connection,
    device_id: &str,
) -> anyhow::Result<Vec<FolderRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT f.id, f.label FROM folders f
             JOIN subscriptions s ON s.folder_id = f.id
             WHERE s.device_id = ?1
             ORDER BY f.id",
        )
        .context("failed to prepare list_device_subscriptions")?;
    let rows = stmt
        .query_map(rusqlite::params![device_id], |row| {
            Ok(FolderRow {
                id: row.get(0)?,
                label: row.get(1)?,
            })
        })
        .context("failed to query device subscriptions")?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

// ── Global files ──

#[allow(clippy::too_many_arguments)]
pub fn upsert_global_file(
    conn: &Connection,
    folder_id: i64,
    name: &str,
    size: u64,
    hash: &str,
    mtime: i64,
    modified_by: &str,
    deleted: bool,
    version_json: &str,
) -> anyhow::Result<i64> {
    conn.execute(
        "INSERT INTO global_files (folder_id, name, size, hash, mtime, modified_by, deleted, version_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(folder_id, name) DO UPDATE SET
             size = excluded.size,
             hash = excluded.hash,
             mtime = excluded.mtime,
             modified_by = excluded.modified_by,
             deleted = excluded.deleted,
             version_json = excluded.version_json",
        rusqlite::params![
            folder_id,
            name,
            size,
            hash,
            mtime,
            modified_by,
            deleted as i32,
            version_json
        ],
    )
    .context("failed to upsert global file")?;
    Ok(conn.last_insert_rowid())
}

pub fn get_global_file(
    conn: &Connection,
    folder_id: i64,
    name: &str,
) -> anyhow::Result<Option<GlobalFileRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, folder_id, name, size, hash, mtime, modified_by, deleted, version_json
             FROM global_files WHERE folder_id = ?1 AND name = ?2",
        )
        .context("failed to prepare get_global_file")?;
    let mut rows = stmt
        .query_map(rusqlite::params![folder_id, name], |row| {
            Ok(GlobalFileRow {
                id: row.get(0)?,
                folder_id: row.get(1)?,
                name: row.get(2)?,
                size: row.get::<_, i64>(3)? as u64,
                hash: row.get(4)?,
                mtime: row.get(5)?,
                modified_by: row.get(6)?,
                deleted: row.get::<_, i32>(7)? != 0,
                version_json: row.get(8)?,
            })
        })
        .context("failed to query global file")?;
    match rows.next() {
        Some(result) => Ok(Some(result?)),
        None => Ok(None),
    }
}

pub fn list_global_files(conn: &Connection, folder_id: i64) -> anyhow::Result<Vec<GlobalFileRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, folder_id, name, size, hash, mtime, modified_by, deleted, version_json
             FROM global_files WHERE folder_id = ?1 ORDER BY name",
        )
        .context("failed to prepare list_global_files")?;
    let rows = stmt
        .query_map(rusqlite::params![folder_id], |row| {
            Ok(GlobalFileRow {
                id: row.get(0)?,
                folder_id: row.get(1)?,
                name: row.get(2)?,
                size: row.get::<_, i64>(3)? as u64,
                hash: row.get(4)?,
                mtime: row.get(5)?,
                modified_by: row.get(6)?,
                deleted: row.get::<_, i32>(7)? != 0,
                version_json: row.get(8)?,
            })
        })
        .context("failed to query global files")?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

// ── File counters (per-device version tracking) ──

pub fn upsert_file_counter(
    conn: &Connection,
    file_id: i64,
    device_id: &str,
    counter: u64,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO file_counters (file_id, device_id, counter)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(file_id, device_id) DO UPDATE SET counter = excluded.counter",
        rusqlite::params![file_id, device_id, counter],
    )
    .context("failed to upsert file counter")?;
    Ok(())
}

pub fn get_file_counters(conn: &Connection, file_id: i64) -> anyhow::Result<Vec<(String, u64)>> {
    let mut stmt = conn
        .prepare(
            "SELECT device_id, counter FROM file_counters WHERE file_id = ?1 ORDER BY device_id",
        )
        .context("failed to prepare get_file_counters")?;
    let rows = stmt
        .query_map(rusqlite::params![file_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
        })
        .context("failed to query file counters")?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub fn open_db(path: impl AsRef<Path>) -> anyhow::Result<Connection> {
    let conn = Connection::open(path).context("failed to open database")?;
    init_db(&conn)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn setup() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        init_db(&conn).unwrap();
        conn
    }

    // ── Schema tests ──

    #[test]
    fn init_db_creates_tables() {
        let conn = setup();
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 5);
    }

    #[test]
    fn init_db_is_idempotent() {
        let conn = setup();
        init_db(&conn).unwrap();
        init_db(&conn).unwrap();
        // Should not error on re-init
    }

    // ── Device tests ──

    #[test]
    fn insert_and_get_device() {
        let conn = setup();
        insert_device(&conn, "abc123", "laptop", b"cert-data").unwrap();
        let dev = get_device(&conn, "abc123").unwrap().unwrap();
        assert_eq!(dev.device_id, "abc123");
        assert_eq!(dev.name, "laptop");
        assert_eq!(dev.cert_der, b"cert-data");
    }

    #[test]
    fn get_nonexistent_device() {
        let conn = setup();
        let result = get_device(&conn, "nope").unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn insert_device_replaces_existing() {
        let conn = setup();
        insert_device(&conn, "abc", "old", b"old-cert").unwrap();
        insert_device(&conn, "abc", "new", b"new-cert").unwrap();
        let dev = get_device(&conn, "abc").unwrap().unwrap();
        assert_eq!(dev.name, "new");
        assert_eq!(dev.cert_der, b"new-cert");
    }

    #[test]
    fn list_devices_returns_all() {
        let conn = setup();
        insert_device(&conn, "a", "A", b"ca").unwrap();
        insert_device(&conn, "b", "B", b"cb").unwrap();
        let devices = list_devices(&conn).unwrap();
        assert_eq!(devices.len(), 2);
    }

    #[test]
    fn delete_device_removes_and_returns_true() {
        let conn = setup();
        insert_device(&conn, "x", "X", b"cx").unwrap();
        assert!(delete_device(&conn, "x").unwrap());
        assert!(get_device(&conn, "x").unwrap().is_none());
    }

    #[test]
    fn delete_nonexistent_device_returns_false() {
        let conn = setup();
        assert!(!delete_device(&conn, "nobody").unwrap());
    }

    // ── Folder tests ──

    #[test]
    fn insert_and_list_folders() {
        let conn = setup();
        insert_folder(&conn, "Documents").unwrap();
        insert_folder(&conn, "Photos").unwrap();
        let folders = list_folders(&conn).unwrap();
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[0].label, "Documents");
        assert_eq!(folders[1].label, "Photos");
    }

    #[test]
    fn insert_duplicate_folder_is_ignored() {
        let conn = setup();
        let _id1 = insert_folder(&conn, "Docs").unwrap();
        let _id2 = insert_folder(&conn, "Docs").unwrap();
        // INSERT OR IGNORE returns the same rowid on duplicate
        let folders = list_folders(&conn).unwrap();
        assert_eq!(folders.len(), 1);
    }

    #[test]
    fn get_folder_by_label_works() {
        let conn = setup();
        insert_folder(&conn, "Music").unwrap();
        let folder = get_folder_by_label(&conn, "Music").unwrap().unwrap();
        assert_eq!(folder.label, "Music");
        assert!(get_folder_by_label(&conn, "Nope").unwrap().is_none());
    }

    // ── Subscription tests ──

    #[test]
    fn subscribe_and_list_subscribers() {
        let conn = setup();
        insert_device(&conn, "d1", "Phone", b"c1").unwrap();
        insert_device(&conn, "d2", "Laptop", b"c2").unwrap();
        let fid = insert_folder(&conn, "Shared").unwrap();

        subscribe(&conn, "d1", fid).unwrap();
        subscribe(&conn, "d2", fid).unwrap();

        let subs = list_subscribers(&conn, fid).unwrap();
        assert_eq!(subs.len(), 2);
    }

    #[test]
    fn unsubscribe_removes_subscription() {
        let conn = setup();
        insert_device(&conn, "d1", "Phone", b"c1").unwrap();
        let fid = insert_folder(&conn, "Shared").unwrap();
        subscribe(&conn, "d1", fid).unwrap();
        assert!(unsubscribe(&conn, "d1", fid).unwrap());
        let subs = list_subscribers(&conn, fid).unwrap();
        assert!(subs.is_empty());
    }

    #[test]
    fn list_device_subscriptions_works() {
        let conn = setup();
        insert_device(&conn, "d1", "Phone", b"c1").unwrap();
        let f1 = insert_folder(&conn, "Docs").unwrap();
        let f2 = insert_folder(&conn, "Pics").unwrap();
        subscribe(&conn, "d1", f1).unwrap();
        subscribe(&conn, "d1", f2).unwrap();

        let folders = list_device_subscriptions(&conn, "d1").unwrap();
        assert_eq!(folders.len(), 2);
    }

    // ── Global file tests ──

    #[test]
    fn upsert_and_get_global_file() {
        let conn = setup();
        let fid = insert_folder(&conn, "Docs").unwrap();
        upsert_global_file(
            &conn,
            fid,
            "readme.txt",
            100,
            "abc123",
            5000,
            "dev1",
            false,
            r#"{"dev1":1}"#,
        )
        .unwrap();

        let file = get_global_file(&conn, fid, "readme.txt").unwrap().unwrap();
        assert_eq!(file.name, "readme.txt");
        assert_eq!(file.size, 100);
        assert_eq!(file.hash, "abc123");
        assert!(!file.deleted);
    }

    #[test]
    fn upsert_global_file_updates_existing() {
        let conn = setup();
        let fid = insert_folder(&conn, "Docs").unwrap();
        upsert_global_file(&conn, fid, "a.txt", 10, "h1", 1, "d1", false, "{}").unwrap();
        upsert_global_file(&conn, fid, "a.txt", 20, "h2", 2, "d2", true, r#"{"d2":1}"#).unwrap();

        let file = get_global_file(&conn, fid, "a.txt").unwrap().unwrap();
        assert_eq!(file.size, 20);
        assert_eq!(file.hash, "h2");
        assert!(file.deleted);
    }

    #[test]
    fn list_global_files_filters_by_folder() {
        let conn = setup();
        let f1 = insert_folder(&conn, "A").unwrap();
        let f2 = insert_folder(&conn, "B").unwrap();
        upsert_global_file(&conn, f1, "x.txt", 0, "", 0, "", false, "{}").unwrap();
        upsert_global_file(&conn, f2, "y.txt", 0, "", 0, "", false, "{}").unwrap();

        assert_eq!(list_global_files(&conn, f1).unwrap().len(), 1);
        assert_eq!(list_global_files(&conn, f2).unwrap().len(), 1);
        assert_eq!(list_global_files(&conn, 999).unwrap().len(), 0);
    }

    // ── File counter tests ──

    #[test]
    fn upsert_and_get_file_counters() {
        let conn = setup();
        insert_device(&conn, "d1", "Dev1", b"c1").unwrap();
        insert_device(&conn, "d2", "Dev2", b"c2").unwrap();
        let fid = insert_folder(&conn, "Docs").unwrap();
        upsert_global_file(&conn, fid, "f.txt", 0, "", 0, "", false, "{}").unwrap();
        let file = get_global_file(&conn, fid, "f.txt").unwrap().unwrap();

        upsert_file_counter(&conn, file.id, "d1", 3).unwrap();
        upsert_file_counter(&conn, file.id, "d2", 7).unwrap();

        let counters = get_file_counters(&conn, file.id).unwrap();
        assert_eq!(counters.len(), 2);
        assert!(counters.contains(&("d1".into(), 3)));
        assert!(counters.contains(&("d2".into(), 7)));
    }

    #[test]
    fn upsert_file_counter_updates_existing() {
        let conn = setup();
        insert_device(&conn, "d1", "Dev1", b"c1").unwrap();
        let fid = insert_folder(&conn, "Docs").unwrap();
        upsert_global_file(&conn, fid, "f.txt", 0, "", 0, "", false, "{}").unwrap();
        let file = get_global_file(&conn, fid, "f.txt").unwrap().unwrap();

        upsert_file_counter(&conn, file.id, "d1", 1).unwrap();
        upsert_file_counter(&conn, file.id, "d1", 5).unwrap();

        let counters = get_file_counters(&conn, file.id).unwrap();
        assert_eq!(counters.len(), 1);
        assert_eq!(counters[0], ("d1".into(), 5));
    }

    // ── Integration: full flow ──

    #[test]
    fn full_device_folder_file_flow() {
        let conn = setup();

        // Register device
        insert_device(&conn, "devA", "Alice-PC", b"cert-a").unwrap();

        // Create folder and subscribe device
        let fid = insert_folder(&conn, "Project").unwrap();
        subscribe(&conn, "devA", fid).unwrap();

        // Upsert a file
        upsert_global_file(
            &conn,
            fid,
            "main.rs",
            2048,
            "hash-rs",
            1000,
            "devA",
            false,
            r#"{"devA":1}"#,
        )
        .unwrap();

        let file = get_global_file(&conn, fid, "main.rs").unwrap().unwrap();
        assert_eq!(file.name, "main.rs");

        // Check subscribers
        let subs = list_subscribers(&conn, fid).unwrap();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].device_name, "Alice-PC");
    }

    #[test]
    fn open_db_creates_file_and_initializes() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");
        let conn = open_db(&path).unwrap();
        // Verify it works
        insert_device(&conn, "d1", "Test", b"cert").unwrap();
        drop(conn);
        // Reopen
        let conn2 = open_db(&path).unwrap();
        let dev = get_device(&conn2, "d1").unwrap().unwrap();
        assert_eq!(dev.name, "Test");
    }
}
