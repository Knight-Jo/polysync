#![allow(dead_code)]

mod api;
mod auth;
mod coordinator;
mod db;

#[cfg(test)]
mod integration_tests;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use clap::Parser;
use tokio::net::TcpListener;

/// PolySync server — LAN file sync coordinator.
#[derive(Parser, Debug)]
#[command(name = "polysync-server", version = "0.1.0")]
struct Args {
    /// Listen address
    #[arg(long, default_value = "0.0.0.0:22000")]
    listen: String,

    /// Path to SQLite database
    #[arg(long, default_value = "server.db")]
    db_path: PathBuf,

    /// Path to CA certificate PEM (auto-generated if missing)
    #[arg(long, default_value = "ca.crt")]
    ca_cert: PathBuf,

    /// Path to CA private key PEM (auto-generated if missing)
    #[arg(long, default_value = "ca.key")]
    ca_key: PathBuf,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();

    let args = Args::parse();

    // Open or create the database
    let conn = db::open_db(&args.db_path)?;
    tracing::info!(path = %args.db_path.display(), "database opened");

    // Load or generate CA certificate and key
    let (ca_cert_der, ca_key_pem) = if args.ca_cert.exists() && args.ca_key.exists() {
        tracing::info!("loading existing CA certificate and key");
        let cert = auth::load_cert(&args.ca_cert)?;
        let key = auth::load_key(&args.ca_key)?;
        (cert, key)
    } else {
        tracing::info!("generating new CA certificate and key");
        let (ca_cert, ca_key) = auth::generate_ca()?;
        let ca_cert_der = ca_cert.der().as_ref().to_vec();
        let ca_key_pem = ca_key.serialize_pem();

        auth::write_cert_pem(&args.ca_cert, &ca_cert)?;
        auth::write_key_pem(&args.ca_key, &ca_key_pem)?;
        tracing::info!(
            ca_cert = %args.ca_cert.display(),
            ca_key = %args.ca_key.display(),
            "CA certificate generated"
        );
        (ca_cert_der, ca_key_pem)
    };

    // Build application state
    let state = Arc::new(api::AppState {
        db: tokio::sync::Mutex::new(conn),
        ca_cert: ca_cert_der,
        ca_key_pem,
    });

    let app = api::router(state);

    let addr: SocketAddr = args.listen.parse().context("invalid listen address")?;
    tracing::info!(%addr, "server starting");

    let listener = TcpListener::bind(addr).await.context("failed to bind")?;
    axum::serve(listener, app).await.context("server error")?;

    Ok(())
}
