use anyhow::Context;
use rusqlite::Connection;
use std::path::Path;

// ── Row types ──

#[derive(Debug, Clone, PartialEq)]
pub struct FileRow {
    pub id: i64,
    pub folder_label: String,
    pub path: String,
    pub size: u64,
    pub hash: String,
    pub mtime: i64,
    pub version_json: String,
}

// ── Schema initialization ──

pub fn init_db(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS files (
            id           INTEGER PRIMARY KEY AUTOINCREMENT,
            folder_label TEXT NOT NULL,
            path         TEXT NOT NULL,
            size         INTEGER NOT NULL DEFAULT 0,
            hash         TEXT NOT NULL DEFAULT '',
            mtime        INTEGER NOT NULL DEFAULT 0,
            version_json TEXT NOT NULL DEFAULT '{}',
            UNIQUE(folder_label, path)
        );

        CREATE TABLE IF NOT EXISTS mtimes (
            folder_label TEXT NOT NULL,
            path         TEXT NOT NULL,
            mtime        INTEGER NOT NULL,
            PRIMARY KEY (folder_label, path)
        );

        PRAGMA journal_mode = WAL;
        PRAGMA foreign_keys = ON;
        ",
    )
    .context("failed to initialize client database schema")?;
    Ok(())
}

pub fn open_db(path: impl AsRef<Path>) -> anyhow::Result<Connection> {
    let conn = Connection::open(path).context("failed to open database")?;
    init_db(&conn)?;
    Ok(conn)
}

// ── File CRUD ──

pub fn upsert_file(
    conn: &Connection,
    folder_label: &str,
    path: &str,
    size: u64,
    hash: &str,
    mtime: i64,
    version_json: &str,
) -> anyhow::Result<i64> {
    conn.execute(
        "INSERT INTO files (folder_label, path, size, hash, mtime, version_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(folder_label, path) DO UPDATE SET
             size = excluded.size,
             hash = excluded.hash,
             mtime = excluded.mtime,
             version_json = excluded.version_json",
        rusqlite::params![folder_label, path, size, hash, mtime, version_json],
    )
    .context("failed to upsert file")?;
    Ok(conn.last_insert_rowid())
}

pub fn get_file(
    conn: &Connection,
    folder_label: &str,
    path: &str,
) -> anyhow::Result<Option<FileRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, folder_label, path, size, hash, mtime, version_json
             FROM files WHERE folder_label = ?1 AND path = ?2",
        )
        .context("failed to prepare get_file")?;
    let mut rows = stmt
        .query_map(rusqlite::params![folder_label, path], |row| {
            Ok(FileRow {
                id: row.get(0)?,
                folder_label: row.get(1)?,
                path: row.get(2)?,
                size: row.get::<_, i64>(3)? as u64,
                hash: row.get(4)?,
                mtime: row.get(5)?,
                version_json: row.get(6)?,
            })
        })
        .context("failed to query file")?;
    match rows.next() {
        Some(result) => Ok(Some(result?)),
        None => Ok(None),
    }
}

pub fn delete_file(conn: &Connection, folder_label: &str, path: &str) -> anyhow::Result<bool> {
    let affected = conn
        .execute(
            "DELETE FROM files WHERE folder_label = ?1 AND path = ?2",
            rusqlite::params![folder_label, path],
        )
        .context("failed to delete file")?;
    Ok(affected > 0)
}

pub fn list_files(conn: &Connection, folder_label: &str) -> anyhow::Result<Vec<FileRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, folder_label, path, size, hash, mtime, version_json
             FROM files WHERE folder_label = ?1 ORDER BY path",
        )
        .context("failed to prepare list_files")?;
    let rows = stmt
        .query_map(rusqlite::params![folder_label], |row| {
            Ok(FileRow {
                id: row.get(0)?,
                folder_label: row.get(1)?,
                path: row.get(2)?,
                size: row.get::<_, i64>(3)? as u64,
                hash: row.get(4)?,
                mtime: row.get(5)?,
                version_json: row.get(6)?,
            })
        })
        .context("failed to query files")?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

// ── Mtime tracking ──

pub fn upsert_mtime(
    conn: &Connection,
    folder_label: &str,
    path: &str,
    mtime: i64,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO mtimes (folder_label, path, mtime)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(folder_label, path) DO UPDATE SET mtime = excluded.mtime",
        rusqlite::params![folder_label, path, mtime],
    )
    .context("failed to upsert mtime")?;
    Ok(())
}

pub fn get_mtime(conn: &Connection, folder_label: &str, path: &str) -> anyhow::Result<Option<i64>> {
    let mut stmt = conn
        .prepare("SELECT mtime FROM mtimes WHERE folder_label = ?1 AND path = ?2")
        .context("failed to prepare get_mtime")?;
    let mut rows = stmt
        .query_map(rusqlite::params![folder_label, path], |row| row.get(0))
        .context("failed to query mtime")?;
    match rows.next() {
        Some(result) => Ok(Some(result?)),
        None => Ok(None),
    }
}

pub fn list_mtimes(conn: &Connection, folder_label: &str) -> anyhow::Result<Vec<(String, i64)>> {
    let mut stmt = conn
        .prepare("SELECT path, mtime FROM mtimes WHERE folder_label = ?1 ORDER BY path")
        .context("failed to prepare list_mtimes")?;
    let rows = stmt
        .query_map(rusqlite::params![folder_label], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .context("failed to query mtimes")?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(count, 2);
    }

    #[test]
    fn init_db_is_idempotent() {
        let conn = setup();
        init_db(&conn).unwrap();
        init_db(&conn).unwrap();
    }

    // ── File CRUD tests ──

    #[test]
    fn upsert_and_get_file() {
        let conn = setup();
        upsert_file(
            &conn,
            "docs",
            "readme.txt",
            100,
            "abc123",
            5000,
            r#"{"counters":{"dev1":1}}"#,
        )
        .unwrap();

        let file = get_file(&conn, "docs", "readme.txt").unwrap().unwrap();
        assert_eq!(file.folder_label, "docs");
        assert_eq!(file.path, "readme.txt");
        assert_eq!(file.size, 100);
        assert_eq!(file.hash, "abc123");
        assert_eq!(file.mtime, 5000);
        assert_eq!(file.version_json, r#"{"counters":{"dev1":1}}"#);
    }

    #[test]
    fn get_nonexistent_file() {
        let conn = setup();
        let result = get_file(&conn, "docs", "nope.txt").unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn upsert_file_updates_existing() {
        let conn = setup();
        upsert_file(&conn, "docs", "a.txt", 10, "h1", 1, "{}").unwrap();
        upsert_file(
            &conn,
            "docs",
            "a.txt",
            20,
            "h2",
            2,
            r#"{"counters":{"dev1":1}}"#,
        )
        .unwrap();

        let file = get_file(&conn, "docs", "a.txt").unwrap().unwrap();
        assert_eq!(file.size, 20);
        assert_eq!(file.hash, "h2");
        assert_eq!(file.mtime, 2);
    }

    #[test]
    fn delete_file_removes_and_returns_true() {
        let conn = setup();
        upsert_file(&conn, "docs", "x.txt", 0, "", 0, "{}").unwrap();
        assert!(delete_file(&conn, "docs", "x.txt").unwrap());
        assert!(get_file(&conn, "docs", "x.txt").unwrap().is_none());
    }

    #[test]
    fn delete_nonexistent_file_returns_false() {
        let conn = setup();
        assert!(!delete_file(&conn, "docs", "nope.txt").unwrap());
    }

    #[test]
    fn list_files_filters_by_folder() {
        let conn = setup();
        upsert_file(&conn, "docs", "a.txt", 0, "", 0, "{}").unwrap();
        upsert_file(&conn, "docs", "b.txt", 0, "", 0, "{}").unwrap();
        upsert_file(&conn, "pics", "c.jpg", 0, "", 0, "{}").unwrap();

        assert_eq!(list_files(&conn, "docs").unwrap().len(), 2);
        assert_eq!(list_files(&conn, "pics").unwrap().len(), 1);
        assert_eq!(list_files(&conn, "empty").unwrap().len(), 0);
    }

    #[test]
    fn list_files_returns_sorted_by_path() {
        let conn = setup();
        upsert_file(&conn, "docs", "z.txt", 0, "", 0, "{}").unwrap();
        upsert_file(&conn, "docs", "a.txt", 0, "", 0, "{}").unwrap();
        upsert_file(&conn, "docs", "m.txt", 0, "", 0, "{}").unwrap();

        let files = list_files(&conn, "docs").unwrap();
        assert_eq!(files[0].path, "a.txt");
        assert_eq!(files[1].path, "m.txt");
        assert_eq!(files[2].path, "z.txt");
    }

    // ── Mtime tests ──

    #[test]
    fn upsert_and_get_mtime() {
        let conn = setup();
        upsert_mtime(&conn, "docs", "readme.txt", 5000).unwrap();
        let mtime = get_mtime(&conn, "docs", "readme.txt").unwrap();
        assert_eq!(mtime, Some(5000));
    }

    #[test]
    fn get_nonexistent_mtime() {
        let conn = setup();
        let mtime = get_mtime(&conn, "docs", "nope.txt").unwrap();
        assert!(mtime.is_none());
    }

    #[test]
    fn upsert_mtime_updates_existing() {
        let conn = setup();
        upsert_mtime(&conn, "docs", "a.txt", 100).unwrap();
        upsert_mtime(&conn, "docs", "a.txt", 200).unwrap();
        let mtime = get_mtime(&conn, "docs", "a.txt").unwrap();
        assert_eq!(mtime, Some(200));
    }

    #[test]
    fn list_mtimes_filters_by_folder() {
        let conn = setup();
        upsert_mtime(&conn, "docs", "a.txt", 1).unwrap();
        upsert_mtime(&conn, "docs", "b.txt", 2).unwrap();
        upsert_mtime(&conn, "pics", "c.jpg", 3).unwrap();

        let mtimes = list_mtimes(&conn, "docs").unwrap();
        assert_eq!(mtimes.len(), 2);
    }

    // ── Integration test ──

    #[test]
    fn full_client_db_flow() {
        let conn = setup();

        upsert_file(
            &conn,
            "docs",
            "main.rs",
            2048,
            "hash-rs",
            1000,
            r#"{"counters":{"devA":1}}"#,
        )
        .unwrap();
        upsert_mtime(&conn, "docs", "main.rs", 1000).unwrap();

        upsert_file(
            &conn,
            "docs",
            "main.rs",
            4096,
            "hash-rs-v2",
            2000,
            r#"{"counters":{"devA":2}}"#,
        )
        .unwrap();
        upsert_mtime(&conn, "docs", "main.rs", 2000).unwrap();

        let file = get_file(&conn, "docs", "main.rs").unwrap().unwrap();
        assert_eq!(file.size, 4096);
        assert_eq!(file.mtime, 2000);

        let mtime = get_mtime(&conn, "docs", "main.rs").unwrap();
        assert_eq!(mtime, Some(2000));
    }

    #[test]
    fn open_db_creates_file_and_initializes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.db");
        let conn = open_db(&path).unwrap();
        upsert_file(&conn, "docs", "f.txt", 0, "", 0, "{}").unwrap();
        drop(conn);

        let conn2 = open_db(&path).unwrap();
        let file = get_file(&conn2, "docs", "f.txt").unwrap().unwrap();
        assert_eq!(file.path, "f.txt");
    }
}
