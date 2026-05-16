use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::coordinator;
use crate::db;

/// Shared application state.
pub struct AppState {
    pub db: Mutex<Connection>,
    pub ca_cert: Vec<u8>,
    pub ca_key_pem: String,
}

pub type SharedState = Arc<AppState>;

/// Build the API router.
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/devices", get(list_devices))
        .route("/devices/register", post(register_device))
        .route("/folders", get(list_folders).post(create_folder))
        .route("/folders/{id}/subscribe", post(subscribe_to_folder))
        .route("/folders/{id}/subscribers", get(list_subscribers))
        .route("/sync", post(receive_sync))
        .route("/sync/plan/{folder_id}", get(sync_plan))
        .with_state(state)
}

// ── Request/Response types ──

#[derive(Debug, Deserialize)]
pub(crate) struct RegisterDeviceRequest {
    pub(crate) device_id: String,
    pub(crate) name: String,
    pub(crate) cert_der: String, // base64-encoded DER
}

#[derive(Debug, Serialize)]
pub(crate) struct ApiResponse<T: Serialize> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) data: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

impl<T: Serialize> ApiResponse<T> {
    pub(crate) fn ok(data: T) -> Self {
        Self {
            data: Some(data),
            error: None,
        }
    }

    pub(crate) fn err(msg: impl Into<String>) -> Self {
        Self {
            data: None,
            error: Some(msg.into()),
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct CreateFolderRequest {
    pub(crate) label: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SubscribeRequest {
    pub(crate) device_id: String,
}

#[derive(Debug, Serialize)]
struct FolderResponse {
    id: i64,
    label: String,
}

#[derive(Debug, Serialize)]
struct DeviceResponse {
    device_id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SyncPlanQuery {
    pub(crate) device_id: String,
}

#[derive(Debug, Serialize)]
struct SyncFileEntry {
    name: String,
    size: u64,
    hash: String,
    mtime: i64,
    modified_by: String,
}

// ── Handlers ──

pub(crate) async fn health() -> Json<ApiResponse<String>> {
    Json(ApiResponse::ok("ok".into()))
}

pub(crate) async fn list_devices(State(state): State<SharedState>) -> impl IntoResponse {
    let db = state.db.lock().await;
    match db::list_devices(&db) {
        Ok(devices) => {
            let list: Vec<DeviceResponse> = devices
                .into_iter()
                .map(|d| DeviceResponse {
                    device_id: d.device_id,
                    name: d.name,
                })
                .collect();
            (StatusCode::OK, Json(ApiResponse::ok(list)))
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse::err(e.to_string())),
        ),
    }
}

pub(crate) async fn register_device(
    State(state): State<SharedState>,
    Json(req): Json<RegisterDeviceRequest>,
) -> impl IntoResponse {
    let cert_der = match base64_decode(&req.cert_der) {
        Ok(d) => d,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ApiResponse::<()>::err(format!("invalid cert_der: {e}"))),
            );
        }
    };

    let db = state.db.lock().await;
    match db::insert_device(&db, &req.device_id, &req.name, &cert_der) {
        Ok(()) => (StatusCode::CREATED, Json(ApiResponse::ok(()))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse::err(e.to_string())),
        ),
    }
}

pub(crate) async fn list_folders(State(state): State<SharedState>) -> impl IntoResponse {
    let db = state.db.lock().await;
    match db::list_folders(&db) {
        Ok(folders) => {
            let list: Vec<FolderResponse> = folders
                .into_iter()
                .map(|f| FolderResponse {
                    id: f.id,
                    label: f.label,
                })
                .collect();
            (StatusCode::OK, Json(ApiResponse::ok(list)))
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse::err(e.to_string())),
        ),
    }
}

pub(crate) async fn create_folder(
    State(state): State<SharedState>,
    Json(req): Json<CreateFolderRequest>,
) -> impl IntoResponse {
    let db = state.db.lock().await;
    match db::insert_folder(&db, &req.label) {
        Ok(id) => (
            StatusCode::CREATED,
            Json(ApiResponse::ok(FolderResponse {
                id,
                label: req.label,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse::err(e.to_string())),
        ),
    }
}

pub(crate) async fn subscribe_to_folder(
    State(state): State<SharedState>,
    Path(folder_id): Path<i64>,
    Json(req): Json<SubscribeRequest>,
) -> impl IntoResponse {
    let db = state.db.lock().await;
    match db::subscribe(&db, &req.device_id, folder_id) {
        Ok(()) => (StatusCode::OK, Json(ApiResponse::ok(()))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse::err(e.to_string())),
        ),
    }
}

pub(crate) async fn list_subscribers(
    State(state): State<SharedState>,
    Path(folder_id): Path<i64>,
) -> impl IntoResponse {
    let db = state.db.lock().await;
    match db::list_subscribers(&db, folder_id) {
        Ok(subs) => {
            let list: Vec<DeviceResponse> = subs
                .into_iter()
                .map(|s| DeviceResponse {
                    device_id: s.device_id,
                    name: s.device_name,
                })
                .collect();
            (StatusCode::OK, Json(ApiResponse::ok(list)))
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse::err(e.to_string())),
        ),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct SyncRequest {
    pub(crate) folder_id: i64,
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) hash: String,
    pub(crate) mtime: i64,
    pub(crate) modified_by: String,
    pub(crate) deleted: bool,
    pub(crate) version_json: String,
}

pub(crate) async fn receive_sync(
    State(state): State<SharedState>,
    Json(req): Json<SyncRequest>,
) -> impl IntoResponse {
    let db = state.db.lock().await;

    let incoming_version: polysync::model::VersionVector =
        match serde_json::from_str(&req.version_json) {
            Ok(v) => v,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ApiResponse::<serde_json::Value>::err(format!(
                        "invalid version_json: {e}"
                    ))),
                );
            }
        };

    let server_version = match db::get_global_file(&db, req.folder_id, &req.name) {
        Ok(Some(file)) => serde_json::from_str(&file.version_json).unwrap_or_default(),
        _ => polysync::model::VersionVector::new(),
    };

    let decision = coordinator::decide(&server_version, &incoming_version);

    match decision {
        coordinator::SyncDecision::Accepted | coordinator::SyncDecision::Conflict => {
            match coordinator::accept_sync(
                &db,
                req.folder_id,
                &req.name,
                req.size,
                &req.hash,
                req.mtime,
                &req.modified_by,
                req.deleted,
                &req.version_json,
            ) {
                Ok(()) => {
                    let body = serde_json::json!({
                        "decision": format!("{:?}", decision),
                    });
                    (
                        StatusCode::OK,
                        Json(ApiResponse::<serde_json::Value>::ok(body)),
                    )
                }
                Err(e) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ApiResponse::<serde_json::Value>::err(e.to_string())),
                ),
            }
        }
        coordinator::SyncDecision::Rejected => {
            let body = serde_json::json!({
                "decision": "Rejected",
                "reason": "server version is newer",
            });
            (
                StatusCode::CONFLICT,
                Json(ApiResponse::<serde_json::Value>::ok(body)),
            )
        }
    }
}

pub(crate) async fn sync_plan(
    State(state): State<SharedState>,
    Path(folder_id): Path<i64>,
    Query(query): Query<SyncPlanQuery>,
) -> impl IntoResponse {
    let db = state.db.lock().await;
    match coordinator::compute_sync_plan(&db, folder_id, &query.device_id) {
        Ok(files) => {
            let list: Vec<SyncFileEntry> = files
                .into_iter()
                .map(|f| SyncFileEntry {
                    name: f.name,
                    size: f.size,
                    hash: f.hash,
                    mtime: f.mtime,
                    modified_by: f.modified_by,
                })
                .collect();
            (StatusCode::OK, Json(ApiResponse::ok(list)))
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiResponse::err(e.to_string())),
        ),
    }
}

fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let s = s.trim();
    if s.is_empty() {
        return Ok(vec![]);
    }
    let mut result = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            i += 1;
            continue;
        }
        let b0 = alpha_idx(bytes.get(i).copied())?;
        let b1 = alpha_idx(bytes.get(i + 1).copied())?;
        result.push((b0 << 2) | (b1 >> 4));
        if bytes.get(i + 2).copied() == Some(b'=') {
            break;
        }
        let b2 = alpha_idx(bytes.get(i + 2).copied())?;
        result.push((b1 << 4) | (b2 >> 2));
        if bytes.get(i + 3).copied() == Some(b'=') {
            break;
        }
        let b3 = alpha_idx(bytes.get(i + 3).copied())?;
        result.push((b2 << 6) | b3);
        i += 4;
    }
    Ok(result)
}

fn alpha_idx(b: Option<u8>) -> Result<u8, String> {
    match b {
        None => Err("unexpected end of base64".into()),
        Some(c) if c.is_ascii_uppercase() => Ok(c - b'A'),
        Some(c) if c.is_ascii_lowercase() => Ok(c - b'a' + 26),
        Some(c) if c.is_ascii_digit() => Ok(c - b'0' + 52),
        Some(b'+') => Ok(62),
        Some(b'/') => Ok(63),
        Some(c) => Err(format!("invalid base64 char: {}", c as char)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_shared_state() -> SharedState {
        let conn = Connection::open_in_memory().unwrap();
        db::init_db(&conn).unwrap();
        Arc::new(AppState {
            db: Mutex::new(conn),
            ca_cert: vec![],
            ca_key_pem: String::new(),
        })
    }

    #[tokio::test]
    async fn health_returns_ok() {
        let response = health().await.into_response();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn list_devices_empty() {
        let state = make_shared_state();
        let response = list_devices(State(state)).await.into_response();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn register_device_succeeds() {
        let state = make_shared_state();
        let req = RegisterDeviceRequest {
            device_id: "0000000000000001".into(),
            name: "TestDevice".into(),
            cert_der: "AAAA".into(),
        };
        let response = register_device(State(state), Json(req))
            .await
            .into_response();
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    #[tokio::test]
    async fn create_and_list_folders() {
        let state = make_shared_state();
        let req = CreateFolderRequest {
            label: "Documents".into(),
        };
        let response = create_folder(State(state.clone()), Json(req))
            .await
            .into_response();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = list_folders(State(state)).await.into_response();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn subscribe_device_to_folder() {
        let state = make_shared_state();
        {
            let db = state.db.lock().await;
            db::insert_device(&db, "0000000000000001", "Dev", b"cert").unwrap();
            db::insert_folder(&db, "Docs").unwrap();
        }

        let req = SubscribeRequest {
            device_id: "0000000000000001".into(),
        };
        let response = subscribe_to_folder(State(state), Path(1), Json(req))
            .await
            .into_response();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    pub(crate) async fn list_subscribers_works() {
        let state = make_shared_state();
        {
            let db = state.db.lock().await;
            db::insert_device(&db, "0000000000000001", "Dev", b"cert").unwrap();
            db::insert_folder(&db, "Docs").unwrap();
            db::subscribe(&db, "0000000000000001", 1).unwrap();
        }

        let response = list_subscribers(State(state), Path(1))
            .await
            .into_response();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    pub(crate) async fn receive_sync_accepts_new_file() {
        let state = make_shared_state();
        {
            let db = state.db.lock().await;
            db::insert_device(&db, "0000000000000001", "Dev", b"cert").unwrap();
            db::insert_folder(&db, "Docs").unwrap();
        }

        let req = SyncRequest {
            folder_id: 1,
            name: "new.txt".into(),
            size: 42,
            hash: "abc".into(),
            mtime: 5000,
            modified_by: "0000000000000001".into(),
            deleted: false,
            version_json: r#"{"counters":{"0000000000000001":1}}"#.into(),
        };
        let response = receive_sync(State(state), Json(req)).await.into_response();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    pub(crate) async fn sync_plan_returns_files() {
        let state = make_shared_state();
        {
            let db = state.db.lock().await;
            db::insert_folder(&db, "Docs").unwrap();
            db::upsert_global_file(&db, 1, "readme.txt", 100, "hash1", 1, "d1", false, "{}")
                .unwrap();
        }

        let query = SyncPlanQuery {
            device_id: "0000000000000001".into(),
        };
        let response = sync_plan(State(state), Path(1), Query(query))
            .await
            .into_response();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
