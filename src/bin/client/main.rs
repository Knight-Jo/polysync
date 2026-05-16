#![allow(dead_code)]

mod conn;
mod db;
mod syncer;
mod watcher;

use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand};
use polysync::protocol::{self, Message, SyncMeta};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// PolySync client — LAN file sync CLI tool.
#[derive(Parser, Debug)]
#[command(name = "polysync-client", version = "0.1.0")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Scan folders for changes (read-only, no sync).
    Scan {
        /// Folders to scan (label:path format, repeatable)
        #[arg(long = "folder", required = true)]
        folders: Vec<String>,

        /// Path to SQLite database
        #[arg(long, default_value = "client.db")]
        db_path: PathBuf,

        /// Output JSON format instead of human-readable
        #[arg(long)]
        json: bool,
    },
    /// Sync with the server.
    Sync {
        /// Folders to sync (label:path format, repeatable)
        #[arg(long = "folder", required = true)]
        folders: Vec<String>,

        /// This device's ID (16 hex chars)
        #[arg(long)]
        device_id: String,

        /// Server address (host:port)
        #[arg(long)]
        server: String,

        /// Path to SQLite database
        #[arg(long, default_value = "client.db")]
        db_path: PathBuf,

        /// Path to device certificate PEM
        #[arg(long)]
        cert_path: PathBuf,

        /// Path to device key PEM
        #[arg(long)]
        key_path: PathBuf,

        /// Path to CA certificate PEM
        #[arg(long)]
        ca_cert_path: PathBuf,

        /// Conflict resolution strategy: latest, local, remote
        #[arg(long)]
        conflict_strategy: Option<String>,

        /// Dry run — show what would be synced without making changes
        #[arg(long)]
        dry_run: bool,
    },
    /// Show sync status for each folder.
    Status {
        /// Folders to check (label:path format, repeatable)
        #[arg(long = "folder", required = true)]
        folders: Vec<String>,

        /// Path to SQLite database
        #[arg(long, default_value = "client.db")]
        db_path: PathBuf,

        /// Output JSON format instead of human-readable
        #[arg(long)]
        json: bool,
    },
    /// Watch folders continuously and sync on changes.
    Watch {
        /// Folders to watch (label:path format, repeatable)
        #[arg(long = "folder", required = true)]
        folders: Vec<String>,

        /// This device's ID (16 hex chars)
        #[arg(long)]
        device_id: String,

        /// Server address (host:port)
        #[arg(long)]
        server: String,

        /// Path to SQLite database
        #[arg(long, default_value = "client.db")]
        db_path: PathBuf,

        /// Path to device certificate PEM
        #[arg(long)]
        cert_path: PathBuf,

        /// Path to device key PEM
        #[arg(long)]
        key_path: PathBuf,

        /// Path to CA certificate PEM
        #[arg(long)]
        ca_cert_path: PathBuf,
    },
}

/// Parse folder specs (label:path) into a vec of (label, PathBuf).
fn parse_folders(specs: &[String]) -> anyhow::Result<Vec<(String, PathBuf)>> {
    specs
        .iter()
        .map(|spec| {
            let (label, path) = spec
                .split_once(':')
                .context("folder must be label:path format")?;
            Ok((label.to_string(), PathBuf::from(path)))
        })
        .collect()
}

fn parse_conflict_strategy(s: Option<&str>) -> syncer::ConflictStrategy {
    match s {
        Some("local") => syncer::ConflictStrategy::KeepLocal,
        Some("remote") => syncer::ConflictStrategy::KeepRemote,
        Some("latest") | None => syncer::ConflictStrategy::Latest,
        Some(other) => {
            tracing::warn!(strategy = %other, "unknown conflict strategy, falling back to interactive");
            syncer::ConflictStrategy::Interactive
        }
    }
}

// ── scan ──

fn cmd_scan(folders: Vec<String>, db_path: PathBuf, json: bool) -> anyhow::Result<()> {
    let conn = db::open_db(&db_path)?;
    let folder_map = parse_folders(&folders)?;

    for (label, path) in &folder_map {
        let report = syncer::scan_folder_changes(&conn, label, path)?;

        if json {
            let json_out = serde_json::json!({
                "folder": label,
                "path": path.to_string_lossy(),
                "total_size": report.total_size,
                "entries": report.entries.iter().map(|e| {
                    serde_json::json!({
                        "path": e.path,
                        "change": format!("{:?}", e.change),
                        "size": e.size,
                        "hash": e.hash,
                        "mtime": e.mtime,
                    })
                }).collect::<Vec<_>>(),
            });
            println!("{}", serde_json::to_string_pretty(&json_out)?);
        } else {
            println!("Folder: {} ({})", label, path.display());
            if report.entries.is_empty() {
                println!("  No changes detected.");
            } else {
                for entry in &report.entries {
                    let change_str = match entry.change {
                        syncer::FileChange::Added => "+",
                        syncer::FileChange::Modified => "~",
                        syncer::FileChange::Deleted => "-",
                    };
                    println!(
                        "  {} {}  ({} bytes, {})",
                        change_str, entry.path, entry.size, entry.hash
                    );
                }
                println!(
                    "  Total: {} files, {} bytes",
                    report.entries.len(),
                    report.total_size
                );
            }
            println!();
        }
    }

    Ok(())
}

// ── status ──

fn cmd_status(folders: Vec<String>, db_path: PathBuf, json: bool) -> anyhow::Result<()> {
    let conn = db::open_db(&db_path)?;
    let folder_map = parse_folders(&folders)?;

    if json {
        let mut json_folders = Vec::new();
        for (label, path) in &folder_map {
            let files = db::list_files(&conn, label)?;
            json_folders.push(serde_json::json!({
                "label": label,
                "path": path.to_string_lossy(),
                "file_count": files.len(),
                "files": files.iter().map(|f| {
                    serde_json::json!({
                        "path": f.path,
                        "size": f.size,
                        "hash": f.hash,
                        "mtime": f.mtime,
                    })
                }).collect::<Vec<_>>(),
            }));
        }
        println!("{}", serde_json::to_string_pretty(&json_folders)?);
    } else {
        for (label, path) in &folder_map {
            let files = db::list_files(&conn, label)?;
            println!("Folder: {} ({})", label, path.display());
            println!("  Tracked files: {}", files.len());
            for f in &files {
                println!("    {}  ({} bytes, mtime={})", f.path, f.size, f.mtime);
            }
            println!();
        }
    }

    Ok(())
}

// ── sync ──

#[allow(clippy::too_many_arguments)]
async fn cmd_sync(
    folders: Vec<String>,
    device_id: String,
    server: String,
    db_path: PathBuf,
    cert_path: PathBuf,
    key_path: PathBuf,
    ca_cert_path: PathBuf,
    conflict_strategy: Option<String>,
    dry_run: bool,
) -> anyhow::Result<()> {
    let conn = db::open_db(&db_path)?;
    let folder_map = parse_folders(&folders)?;
    let strategy = parse_conflict_strategy(conflict_strategy.as_deref());

    // Load TLS credentials
    let ca_cert_der = std::fs::read(&ca_cert_path)
        .with_context(|| format!("failed to read CA cert: {}", ca_cert_path.display()))?;
    let cert_der = std::fs::read(&cert_path)
        .with_context(|| format!("failed to read cert: {}", cert_path.display()))?;
    let key_pem = std::fs::read_to_string(&key_path)
        .with_context(|| format!("failed to read key: {}", key_path.display()))?;

    let tls_config = conn::build_tls_config(&cert_der, &key_pem, &ca_cert_der)?;
    let stream = conn::connect_to_server(&server, tls_config).await?;
    let (mut reader, mut writer) = tokio::io::split(stream);

    // --- Hello handshake ---
    {
        let hello = Message::Hello {
            device_id: device_id.clone(),
            name: device_id.clone(),
            version: "0.1.0".into(),
        };
        let mut hello_buf = Vec::new();
        protocol::write_line(&mut hello_buf, &hello)?;
        writer.write_all(&hello_buf).await?;
    }

    // Read hello response (read a line from tokio stream into buffer, parse synchronously)
    let mut hello_resp_buf = Vec::new();
    {
        // Read until newline into a buffer
        let mut byte = [0u8; 1];
        loop {
            reader.read_exact(&mut byte).await?;
            hello_resp_buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
    }
    {
        let response = protocol::read_line(&mut std::io::Cursor::new(&hello_resp_buf))?;
        match response {
            Message::HelloOk {
                session,
                server_version,
            } => {
                tracing::info!(%session, %server_version, "connected to server");
            }
            Message::HelloErr { reason } => {
                anyhow::bail!("server rejected connection: {reason}");
            }
            _ => {
                anyhow::bail!("unexpected server response: expected hello_ok or hello_err");
            }
        }
    }

    // --- Upload local changes ---
    for (label, path) in &folder_map {
        let payloads = syncer::prepare_changes(&conn, label, path, &device_id)?;
        if payloads.is_empty() {
            tracing::info!(%label, "no local changes");
            continue;
        }

        for payload in &payloads {
            tracing::info!(
                folder = %label,
                name = %payload.name,
                size = %payload.size,
                deleted = %payload.deleted,
                "uploading"
            );

            if dry_run {
                println!(
                    "[dry-run] Would upload: {}/{} ({} bytes)",
                    label, payload.name, payload.size
                );
                continue;
            }

            let meta = SyncMeta {
                folder: payload.folder_label.clone(),
                name: payload.name.clone(),
                size: payload.size,
                hash: payload.hash.clone(),
                mtime: payload.mtime,
                version: serde_json::from_str(&payload.version_json)?,
                modified_by: payload
                    .modified_by
                    .parse()
                    .map_err(|e| anyhow::anyhow!("invalid modified_by device ID: {e}"))?,
                deleted: payload.deleted,
            };
            let mut frame = Vec::new();
            protocol::write_sync_frame(&mut frame, &meta, &payload.data)?;
            writer.write_all(&frame).await?;
            writer.flush().await?;
        }

        // Record mtimes after upload
        let current = polysync::scanner::scan_folder(path)?;
        syncer::record_mtimes(&conn, label, &current)?;
    }

    // --- Receive remote changes ---
    if !dry_run {
        // Shut down the write half to signal end of upload
        writer.shutdown().await?;
        drop(writer);

        // Read all remaining data
        let mut stream_buf = Vec::new();
        reader.read_to_end(&mut stream_buf).await?;

        let mut cursor = std::io::Cursor::new(&stream_buf);
        loop {
            if cursor.position() >= stream_buf.len() as u64 {
                break;
            }
            match protocol::read_sync_frame(&mut cursor) {
                Ok((meta, data)) => {
                    let folder_path = folder_map
                        .iter()
                        .find(|(l, _)| l == &meta.folder)
                        .map(|(_, p)| p);

                    let folder_path = match folder_path {
                        Some(p) => p.clone(),
                        None => {
                            tracing::warn!(
                                folder = %meta.folder,
                                "received sync for unknown folder, skipping"
                            );
                            continue;
                        }
                    };

                    let version_json = serde_json::to_string(&meta.version)?;

                    match syncer::apply_incoming(
                        &conn,
                        &folder_path,
                        &meta.folder,
                        &meta.name,
                        meta.size,
                        &meta.hash,
                        meta.mtime,
                        &meta.modified_by.to_string(),
                        meta.deleted,
                        &version_json,
                        &data,
                        strategy,
                    )? {
                        syncer::ApplyResult::Accepted => {
                            tracing::info!(name = %meta.name, "applied incoming sync");
                        }
                        syncer::ApplyResult::Rejected => {
                            tracing::info!(name = %meta.name, "rejected (local is newer)");
                        }
                        syncer::ApplyResult::Conflict => {
                            if strategy == syncer::ConflictStrategy::Interactive {
                                eprintln!(
                                    "CONFLICT: {} (local vs remote from {})",
                                    meta.name, meta.modified_by
                                );
                                eprintln!("  Choose: (l)ocal / (r)emote / (s)kip");
                                let input = tokio::task::spawn_blocking(move || {
                                    let mut buf = String::new();
                                    std::io::stdin().read_line(&mut buf)?;
                                    Ok::<_, std::io::Error>(buf)
                                })
                                .await
                                .context("spawn_blocking stdin read failed")??;
                                match input.trim() {
                                    "l" | "local" => {
                                        eprintln!("  Keeping local version.");
                                    }
                                    "r" | "remote" => {
                                        syncer::apply_incoming(
                                            &conn,
                                            &folder_path,
                                            &meta.folder,
                                            &meta.name,
                                            meta.size,
                                            &meta.hash,
                                            meta.mtime,
                                            &meta.modified_by.to_string(),
                                            meta.deleted,
                                            &version_json,
                                            &data,
                                            syncer::ConflictStrategy::KeepRemote,
                                        )?;
                                        eprintln!("  Applied remote version.");
                                    }
                                    _ => {
                                        eprintln!("  Skipped.");
                                    }
                                }
                            } else {
                                tracing::info!(name = %meta.name, "conflict resolved by strategy");
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(%e, "error reading sync frame");
                    break;
                }
            }
        }
    }

    Ok(())
}

// ── watch ──

async fn cmd_watch(
    folders: Vec<String>,
    _device_id: String,
    _server: String,
    db_path: PathBuf,
    _cert_path: PathBuf,
    _key_path: PathBuf,
    _ca_cert_path: PathBuf,
) -> anyhow::Result<()> {
    let _conn = db::open_db(&db_path)?;
    let folder_map = parse_folders(&folders)?;

    let mut watcher_rxs = Vec::new();
    for (label, path) in &folder_map {
        let rx = watcher::watch_folder(path).await?;
        watcher_rxs.push((label.clone(), path.clone(), rx));
        tracing::info!(%label, path = %path.display(), "watching folder");
    }

    tracing::info!("watch mode active, press Ctrl+C to stop");

    for (label, folder_path, mut rx) in watcher_rxs {
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                match event {
                    watcher::FsEvent::Changed(path) => {
                        tracing::info!(%label, path = %path.display(), "file changed");
                    }
                    watcher::FsEvent::Removed(path) => {
                        tracing::info!(%label, path = %path.display(), "file removed");
                    }
                }
                let _ = &folder_path;
            }
        });
    }

    // Block forever
    tokio::signal::ctrl_c().await?;
    tracing::info!("shutting down watch mode");

    Ok(())
}

// ── main ──

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();

    let args = Args::parse();

    match args.command {
        Command::Scan {
            folders,
            db_path,
            json,
        } => cmd_scan(folders, db_path, json),
        Command::Status {
            folders,
            db_path,
            json,
        } => cmd_status(folders, db_path, json),
        Command::Sync {
            folders,
            device_id,
            server,
            db_path,
            cert_path,
            key_path,
            ca_cert_path,
            conflict_strategy,
            dry_run,
        } => {
            cmd_sync(
                folders,
                device_id,
                server,
                db_path,
                cert_path,
                key_path,
                ca_cert_path,
                conflict_strategy,
                dry_run,
            )
            .await
        }
        Command::Watch {
            folders,
            device_id,
            server,
            db_path,
            cert_path,
            key_path,
            ca_cert_path,
        } => {
            cmd_watch(
                folders,
                device_id,
                server,
                db_path,
                cert_path,
                key_path,
                ca_cert_path,
            )
            .await
        }
    }
}
