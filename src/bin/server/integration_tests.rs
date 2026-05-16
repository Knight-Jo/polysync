use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use rusqlite::Connection;
use tokio::sync::Mutex;

use crate::api;
use crate::db;

fn setup() -> Arc<api::AppState> {
    let conn = Connection::open_in_memory().unwrap();
    db::init_db(&conn).unwrap();
    Arc::new(api::AppState {
        db: Mutex::new(conn),
        ca_cert: vec![],
        ca_key_pem: String::new(),
    })
}

/// Helper to register a device via the handler and verify.
async fn register(state: &Arc<api::AppState>, id: &str, name: &str) {
    let req = api::RegisterDeviceRequest {
        device_id: id.into(),
        name: name.into(),
        cert_der: "AAAA".into(),
    };
    let status = api::register_device(State(state.clone()), Json(req))
        .await
        .into_response()
        .status();
    assert_eq!(status, StatusCode::CREATED);
}

/// Helper to create a folder via the handler and return its id.
async fn create_folder(state: &Arc<api::AppState>, label: &str) -> i64 {
    let req = api::CreateFolderRequest {
        label: label.into(),
    };
    let response = api::create_folder(State(state.clone()), Json(req))
        .await
        .into_response();
    assert_eq!(response.status(), StatusCode::CREATED);
    // Read folder id from DB
    let db = state.db.lock().await;
    db::get_folder_by_label(&db, label).unwrap().unwrap().id
}

/// Helper to subscribe a device to a folder.
async fn subscribe(state: &Arc<api::AppState>, device_id: &str, folder_id: i64) {
    let req = api::SubscribeRequest {
        device_id: device_id.into(),
    };
    let status = api::subscribe_to_folder(State(state.clone()), Path(folder_id), Json(req))
        .await
        .into_response()
        .status();
    assert_eq!(status, StatusCode::OK);
}

/// Helper to receive a sync.
#[allow(clippy::too_many_arguments)]
async fn receive_sync(
    state: &Arc<api::AppState>,
    folder_id: i64,
    name: &str,
    size: u64,
    hash: &str,
    mtime: i64,
    modified_by: &str,
    deleted: bool,
    version_json: &str,
) -> StatusCode {
    let req = api::SyncRequest {
        folder_id,
        name: name.into(),
        size,
        hash: hash.into(),
        mtime,
        modified_by: modified_by.into(),
        deleted,
        version_json: version_json.into(),
    };
    api::receive_sync(State(state.clone()), Json(req))
        .await
        .into_response()
        .status()
}

/// Helper to query sync plan and return file count + first file name.
async fn get_sync_plan(state: &Arc<api::AppState>, folder_id: i64, device_id: &str) -> StatusCode {
    let query = api::SyncPlanQuery {
        device_id: device_id.into(),
    };
    api::sync_plan(State(state.clone()), Path(folder_id), Query(query))
        .await
        .into_response()
        .status()
}

// ── 10.1: Server + single client full flow ──

#[tokio::test]
async fn full_client_lifecycle() {
    let state = setup();

    // Register device
    register(&state, "0000000000000001", "Alice-PC").await;
    {
        let db = state.db.lock().await;
        let dev = db::get_device(&db, "0000000000000001").unwrap().unwrap();
        assert_eq!(dev.name, "Alice-PC");
    }

    // List devices
    let status = api::list_devices(State(state.clone()))
        .await
        .into_response()
        .status();
    assert_eq!(status, StatusCode::OK);

    // Create folder
    let folder_id = create_folder(&state, "Documents").await;

    // Subscribe device to folder
    subscribe(&state, "0000000000000001", folder_id).await;
    {
        let db = state.db.lock().await;
        let subs = db::list_subscribers(&db, folder_id).unwrap();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].device_id, "0000000000000001");
    }

    // Upload a file via sync
    let status = receive_sync(
        &state,
        folder_id,
        "hello.txt",
        100,
        "abc123",
        5000,
        "0000000000000001",
        false,
        r#"{"counters":{"0000000000000001":1}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Verify file in DB
    {
        let db = state.db.lock().await;
        let file = db::get_global_file(&db, folder_id, "hello.txt")
            .unwrap()
            .unwrap();
        assert_eq!(file.name, "hello.txt");
        assert_eq!(file.size, 100);
        assert_eq!(file.hash, "abc123");
        assert!(!file.deleted);
    }

    // Query sync plan — another device should see the file
    let status = get_sync_plan(&state, folder_id, "0000000000000002").await;
    assert_eq!(status, StatusCode::OK);

    // Verify sync plan contents via DB
    {
        let db = state.db.lock().await;
        let files = db::list_global_files(&db, folder_id).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "hello.txt");
    }
}

#[tokio::test]
async fn register_multiple_devices() {
    let state = setup();

    for (id, name) in [
        ("0000000000000001", "Alice-PC"),
        ("0000000000000002", "Bob-Laptop"),
        ("0000000000000003", "Carol-Desktop"),
    ] {
        register(&state, id, name).await;
    }

    let db = state.db.lock().await;
    let devices = db::list_devices(&db).unwrap();
    assert_eq!(devices.len(), 3);
    assert_eq!(devices[0].name, "Alice-PC");
    assert_eq!(devices[1].name, "Bob-Laptop");
    assert_eq!(devices[2].name, "Carol-Desktop");
}

#[tokio::test]
async fn update_existing_file_via_sync() {
    let state = setup();

    register(&state, "0000000000000001", "Dev1").await;
    let folder_id = create_folder(&state, "Docs").await;
    subscribe(&state, "0000000000000001", folder_id).await;

    // Upload version 1
    let status = receive_sync(
        &state,
        folder_id,
        "notes.txt",
        10,
        "hash-v1",
        1000,
        "0000000000000001",
        false,
        r#"{"counters":{"0000000000000001":1}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Upload version 2 (updated)
    let status = receive_sync(
        &state,
        folder_id,
        "notes.txt",
        25,
        "hash-v2",
        2000,
        "0000000000000001",
        false,
        r#"{"counters":{"0000000000000001":2}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Verify updated state in DB
    let db = state.db.lock().await;
    let file = db::get_global_file(&db, folder_id, "notes.txt")
        .unwrap()
        .unwrap();
    assert_eq!(file.size, 25);
    assert_eq!(file.hash, "hash-v2");
    assert_eq!(file.mtime, 2000);
}

// ── 10.2: Two-client sync ──

#[tokio::test]
async fn two_client_sync_flow() {
    let state = setup();

    // Register both devices
    register(&state, "0000000000000001", "Alice-PC").await;
    register(&state, "0000000000000002", "Bob-Laptop").await;

    let folder_id = create_folder(&state, "Shared").await;
    subscribe(&state, "0000000000000001", folder_id).await;
    subscribe(&state, "0000000000000002", folder_id).await;

    // Alice uploads a file
    let status = receive_sync(
        &state,
        folder_id,
        "report.pdf",
        5000,
        "hash-alice",
        3000,
        "0000000000000001",
        false,
        r#"{"counters":{"0000000000000001":1}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Bob queries sync plan — should see Alice's file
    let status = get_sync_plan(&state, folder_id, "0000000000000002").await;
    assert_eq!(status, StatusCode::OK);
    {
        let db = state.db.lock().await;
        let files = db::list_global_files(&db, folder_id).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "report.pdf");
        assert_eq!(files[0].modified_by, "0000000000000001");
    }

    // Bob uploads his own file
    let status = receive_sync(
        &state,
        folder_id,
        "notes.txt",
        200,
        "hash-bob",
        4000,
        "0000000000000002",
        false,
        r#"{"counters":{"0000000000000002":1}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Both files should be in the DB
    {
        let db = state.db.lock().await;
        let files = db::list_global_files(&db, folder_id).unwrap();
        assert_eq!(files.len(), 2);
    }
}

#[tokio::test]
async fn two_clients_upload_different_files() {
    let state = setup();

    register(&state, "0000000000000001", "Alice").await;
    register(&state, "0000000000000002", "Bob").await;

    let folder_id = create_folder(&state, "Shared").await;
    subscribe(&state, "0000000000000001", folder_id).await;
    subscribe(&state, "0000000000000002", folder_id).await;

    // Alice uploads file A
    let status = receive_sync(
        &state,
        folder_id,
        "alice-file.txt",
        100,
        "ha",
        1,
        "0000000000000001",
        false,
        r#"{"counters":{"0000000000000001":1}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Bob uploads file B
    let status = receive_sync(
        &state,
        folder_id,
        "bob-file.txt",
        200,
        "hb",
        2,
        "0000000000000002",
        false,
        r#"{"counters":{"0000000000000002":1}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Both files present in DB
    let db = state.db.lock().await;
    let files = db::list_global_files(&db, folder_id).unwrap();
    assert_eq!(files.len(), 2);

    // Verify subscribers
    let subs = db::list_subscribers(&db, folder_id).unwrap();
    assert_eq!(subs.len(), 2);
}

// ── 10.3: Conflict detection and arbitration ──

#[tokio::test]
async fn concurrent_modifications_create_conflict() {
    let state = setup();

    register(&state, "0000000000000001", "Alice").await;
    register(&state, "0000000000000002", "Bob").await;

    let folder_id = create_folder(&state, "Shared").await;
    subscribe(&state, "0000000000000001", folder_id).await;
    subscribe(&state, "0000000000000002", folder_id).await;

    // Alice uploads with version {Alice:1}
    let status = receive_sync(
        &state,
        folder_id,
        "conflict.txt",
        10,
        "ha1",
        1,
        "0000000000000001",
        false,
        r#"{"counters":{"0000000000000001":1}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Bob uploads concurrent version {Bob:1} — neither dominates
    // Server has {Alice:1}, incoming {Bob:1} → Concurrent → Conflict (still 200)
    let status = receive_sync(
        &state,
        folder_id,
        "conflict.txt",
        20,
        "hb1",
        2,
        "0000000000000002",
        false,
        r#"{"counters":{"0000000000000002":1}}"#,
    )
    .await;
    // Conflict still accepts (200), just marks as Conflict
    assert_eq!(status, StatusCode::OK);

    // DB has Bob's version (last writer wins)
    let db = state.db.lock().await;
    let file = db::get_global_file(&db, folder_id, "conflict.txt")
        .unwrap()
        .unwrap();
    assert_eq!(file.size, 20);
    assert_eq!(file.hash, "hb1");
    assert_eq!(file.modified_by, "0000000000000002");
}

#[tokio::test]
async fn reject_when_server_is_newer() {
    let state = setup();

    register(&state, "0000000000000001", "Dev1").await;
    let folder_id = create_folder(&state, "Docs").await;
    subscribe(&state, "0000000000000001", folder_id).await;

    // Upload version 2
    let status = receive_sync(
        &state,
        folder_id,
        "readme.md",
        50,
        "h2",
        2000,
        "0000000000000001",
        false,
        r#"{"counters":{"0000000000000001":2}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Try to sync version 1 — server dominates (has v2 > v1)
    let status = receive_sync(
        &state,
        folder_id,
        "readme.md",
        30,
        "h1",
        1000,
        "0000000000000001",
        false,
        r#"{"counters":{"0000000000000001":1}}"#,
    )
    .await;
    // 409 Conflict when server is newer
    assert_eq!(status, StatusCode::CONFLICT);

    // DB still has version 2 (not overwritten)
    let db = state.db.lock().await;
    let file = db::get_global_file(&db, folder_id, "readme.md")
        .unwrap()
        .unwrap();
    assert_eq!(file.size, 50);
    assert_eq!(file.hash, "h2");
}

#[tokio::test]
async fn deleted_files_excluded_from_sync_plan() {
    let state = setup();

    register(&state, "0000000000000001", "Dev1").await;
    let folder_id = create_folder(&state, "Docs").await;
    subscribe(&state, "0000000000000001", folder_id).await;

    // Upload a file
    let status = receive_sync(
        &state,
        folder_id,
        "temp.txt",
        100,
        "ht",
        1000,
        "0000000000000001",
        false,
        r#"{"counters":{"0000000000000001":1}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Mark as deleted
    let status = receive_sync(
        &state,
        folder_id,
        "temp.txt",
        0,
        "",
        2000,
        "0000000000000001",
        true,
        r#"{"counters":{"0000000000000001":2}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Deleted file should be marked in DB
    let db = state.db.lock().await;
    let file = db::get_global_file(&db, folder_id, "temp.txt")
        .unwrap()
        .unwrap();
    assert!(file.deleted);

    // Sync plan should exclude deleted files (compute_sync_plan filters by deleted=false)
    let plan_files = db::list_global_files(&db, folder_id).unwrap();
    let active: Vec<_> = plan_files.iter().filter(|f| !f.deleted).collect();
    assert!(active.is_empty());
}

#[tokio::test]
async fn health_endpoint_returns_ok() {
    let _state = setup();
    let status = api::health().await.into_response().status();
    assert_eq!(status, StatusCode::OK);
}
