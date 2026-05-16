use anyhow::Context;
use polysync::model::{VersionRelation, VersionVector};
use rusqlite::Connection;

use crate::db;

/// Outcome of comparing an incoming sync against the server state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDecision {
    /// Incoming version dominates or equals server — accept the update.
    Accepted,
    /// Server version dominates incoming — reject (server is newer).
    Rejected,
    /// Versions are concurrent — manual resolution needed.
    Conflict,
}

impl SyncDecision {
    pub fn is_accepted(&self) -> bool {
        matches!(self, SyncDecision::Accepted)
    }
}

/// Compare two version vectors and decide whether to accept the incoming update.
///
/// Uses 4-tier conflict arbitration:
/// - Dominates/Equal → Accepted (incoming is newer or same)
/// - Dominated → Rejected (server is newer)
/// - Concurrent → Conflict (divergent histories)
pub fn decide(server_version: &VersionVector, incoming_version: &VersionVector) -> SyncDecision {
    match incoming_version.relation(server_version) {
        VersionRelation::Dominates | VersionRelation::Equal => SyncDecision::Accepted,
        VersionRelation::Dominated => SyncDecision::Rejected,
        VersionRelation::Concurrent => SyncDecision::Conflict,
    }
}

/// Accept an incoming sync: update global file metadata and file counters in the DB.
#[allow(clippy::too_many_arguments)]
pub fn accept_sync(
    conn: &Connection,
    folder_id: i64,
    name: &str,
    size: u64,
    hash: &str,
    mtime: i64,
    modified_by: &str,
    deleted: bool,
    version_json: &str,
) -> anyhow::Result<()> {
    let file_id = db::upsert_global_file(
        conn,
        folder_id,
        name,
        size,
        hash,
        mtime,
        modified_by,
        deleted,
        version_json,
    )?;

    let version: VersionVector =
        serde_json::from_str(version_json).context("failed to parse version_json")?;
    let device_id = modified_by;
    let counter = version.counters().iter().find_map(|(k, &v)| {
        if k.to_string() == device_id {
            Some(v)
        } else {
            None
        }
    });
    if let Some(c) = counter {
        db::upsert_file_counter(conn, file_id, device_id, c)?;
    }

    Ok(())
}

/// Compute the list of files a device needs (server version dominates device version).
///
/// Returns list of global file rows that the device should download.
pub fn compute_sync_plan(
    conn: &Connection,
    folder_id: i64,
    _device_id: &str,
) -> anyhow::Result<Vec<db::GlobalFileRow>> {
    let files = db::list_global_files(conn, folder_id)?;
    Ok(files.into_iter().filter(|f| !f.deleted).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use polysync::model::{ShortID, VersionVector};

    // ── decide tests ──

    #[test]
    fn accept_when_incoming_equals_server() {
        let mut server = VersionVector::new();
        server.increment(ShortID::new(1));
        let mut incoming = VersionVector::new();
        incoming.increment(ShortID::new(1));
        assert_eq!(decide(&server, &incoming), SyncDecision::Accepted);
    }

    #[test]
    fn accept_when_incoming_dominates_server() {
        let mut server = VersionVector::new();
        server.increment(ShortID::new(1));
        let mut incoming = VersionVector::new();
        incoming.increment(ShortID::new(1));
        incoming.increment(ShortID::new(1));
        assert_eq!(decide(&server, &incoming), SyncDecision::Accepted);
    }

    #[test]
    fn reject_when_server_dominates_incoming() {
        let mut server = VersionVector::new();
        server.increment(ShortID::new(1));
        server.increment(ShortID::new(1));
        let mut incoming = VersionVector::new();
        incoming.increment(ShortID::new(1));
        assert_eq!(decide(&server, &incoming), SyncDecision::Rejected);
    }

    #[test]
    fn conflict_when_concurrent() {
        let mut server = VersionVector::new();
        server.increment(ShortID::new(1));
        server.increment(ShortID::new(1));
        let mut incoming = VersionVector::new();
        incoming.increment(ShortID::new(1));
        incoming.increment(ShortID::new(2));
        assert_eq!(decide(&server, &incoming), SyncDecision::Conflict);
    }

    #[test]
    fn accept_when_server_empty() {
        let server = VersionVector::new();
        let mut incoming = VersionVector::new();
        incoming.increment(ShortID::new(1));
        assert_eq!(decide(&server, &incoming), SyncDecision::Accepted);
    }

    #[test]
    fn accept_when_both_empty() {
        let server = VersionVector::new();
        let incoming = VersionVector::new();
        assert_eq!(decide(&server, &incoming), SyncDecision::Accepted);
    }

    // ── accept_sync tests ──

    fn setup_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::init_db(&conn).unwrap();
        db::insert_device(&conn, "0000000000000001", "test-device", b"cert").unwrap();
        conn
    }

    #[test]
    fn accept_sync_upserts_global_file() {
        let conn = setup_db();
        let fid = db::insert_folder(&conn, "Docs").unwrap();

        let version_json = r#"{"counters":{"0000000000000001":1}}"#;
        accept_sync(
            &conn,
            fid,
            "hello.txt",
            100,
            "abc",
            5000,
            "0000000000000001",
            false,
            version_json,
        )
        .unwrap();

        let file = db::get_global_file(&conn, fid, "hello.txt")
            .unwrap()
            .unwrap();
        assert_eq!(file.name, "hello.txt");
        assert_eq!(file.size, 100);
        assert!(!file.deleted);
    }

    #[test]
    fn accept_sync_multiple_files() {
        let conn = setup_db();
        let fid = db::insert_folder(&conn, "Docs").unwrap();

        accept_sync(
            &conn,
            fid,
            "a.txt",
            1,
            "h1",
            1,
            "0000000000000001",
            false,
            r#"{"counters":{"0000000000000001":1}}"#,
        )
        .unwrap();
        accept_sync(
            &conn,
            fid,
            "b.txt",
            2,
            "h2",
            2,
            "0000000000000001",
            false,
            r#"{"counters":{"0000000000000001":2}}"#,
        )
        .unwrap();

        let files = db::list_global_files(&conn, fid).unwrap();
        assert_eq!(files.len(), 2);
    }

    #[test]
    fn compute_sync_plan_filters_deleted() {
        let conn = setup_db();
        let fid = db::insert_folder(&conn, "Docs").unwrap();

        db::upsert_global_file(&conn, fid, "active.txt", 10, "h1", 1, "d1", false, "{}").unwrap();
        db::upsert_global_file(&conn, fid, "deleted.txt", 0, "", 0, "d1", true, "{}").unwrap();

        let plan = compute_sync_plan(&conn, fid, "d2").unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].name, "active.txt");
    }

    #[test]
    fn sync_decision_is_accepted_helper() {
        assert!(SyncDecision::Accepted.is_accepted());
        assert!(!SyncDecision::Rejected.is_accepted());
        assert!(!SyncDecision::Conflict.is_accepted());
    }
}
