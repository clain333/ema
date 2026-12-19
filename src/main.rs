//! Zero-argument startup: resolve paths, open the database, and serve the API.

#![forbid(unsafe_code)]

use ema::http::AppState;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const EXIT_DIR: i32 = 2;
const EXIT_BUSY: i32 = 3;
const EXIT_VERSION: i32 = 4;
const EXIT_CONFIG: i32 = 5;
const EXIT_PORT: i32 = 6;

fn db_path() -> PathBuf {
    if cfg!(debug_assertions) {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ema.db")
    } else {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("ema.db")))
            .unwrap_or_else(|| PathBuf::from("ema.db"))
    }
}

#[tokio::main]
async fn main() {
    let code = match run().await {
        Ok(()) => 0,
        Err(code) => code,
    };
    std::process::exit(code);
}

async fn run() -> Result<(), i32> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("ema=info,warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let path = db_path();
    if let Some(dir) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("cannot create data directory {}: {e}", dir.display());
            return Err(EXIT_DIR);
        }
        if std::fs::metadata(dir)
            .map(|m| m.permissions().readonly())
            .unwrap_or(false)
        {
            eprintln!("data directory is not writable: {}", dir.display());
            return Err(EXIT_DIR);
        }
    }

    let store = match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        ema::store::Store::open(&path),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(ema::store::StoreError::VersionTooNew { found, supported })) => {
            eprintln!("database schema {found} is newer than this build ({supported})");
            return Err(EXIT_VERSION);
        }
        Ok(Err(ema::store::StoreError::Busy)) => {
            eprintln!("database is locked by another process");
            return Err(EXIT_BUSY);
        }
        Ok(Err(e)) => {
            eprintln!("cannot open database: {e}");
            return Err(EXIT_DIR);
        }
        Err(_) => {
            eprintln!("database is locked for more than 5s");
            return Err(EXIT_BUSY);
        }
    };

    let resolved = match store.resolve_config(None).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("configuration is invalid: {e}");
            return Err(EXIT_CONFIG);
        }
    };
    let cfg = resolved.config.clone();
    let loopback_host = matches!(cfg.web.host.as_str(), "localhost" | "127.0.0.1" | "::1")
        || cfg
            .web
            .host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !loopback_host && !ema::http::auth::Auth::required(&cfg.web) {
        eprintln!(
            "refusing to listen on {} without an access password; set web.password_hash or bind 127.0.0.1",
            cfg.web.host
        );
        return Err(EXIT_CONFIG);
    }
    if ema::http::auth::Auth::required(&cfg.web) {
        tracing::info!("access password is set");
    }

    let registry = Arc::new(ema::tools::Registry::builtin());
    let http = ema::net::client(None).map_err(|e| {
        eprintln!("cannot build http client: {e}");
        EXIT_CONFIG
    })?;
    let mcp = Arc::new(ema::mcp::McpManager::new(store.clone(), http.clone()));
    let hub = ema::http::hub::Hub::new();
    let state = Arc::new(AppState {
        store: store.clone(),
        cfg: tokio::sync::RwLock::new(cfg.clone()),
        registry,
        http,
        mcp,
        hub,
        auth: ema::http::auth::Auth::new(),
        started: Instant::now(),
        db_path: path.to_string_lossy().to_string(),
        port: cfg.web.port,
        runs: Default::default(),
        approvals: Default::default(),
        early_approvals: Default::default(),
        steers: Default::default(),
        role_active: Default::default(),
        schedule_active: Default::default(),
    });

    let ip: IpAddr = cfg.web.host.parse().map_err(|_| {
        eprintln!("web.host is not a valid IP address: {}", cfg.web.host);
        EXIT_CONFIG
    })?;
    let addr = SocketAddr::new(ip, cfg.web.port);
    let listener = match TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            eprintln!("port {} is already in use", cfg.web.port);
            return Err(EXIT_PORT);
        }
        Err(e) => {
            eprintln!("cannot bind {addr}: {e}");
            return Err(EXIT_PORT);
        }
    };
    let url = format!("http://{}:{}/", cfg.web.host, cfg.web.port);
    tracing::info!(%url, db = %path.display(), "ema is ready");

    let cancel = CancellationToken::new();
    let shutdown = cancel.clone();
    let cleanup_state = state.clone();
    let retention_days = cfg.storage.retention_days;
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(24 * 3600));
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if retention_days > 0 {
                        if let Err(e) = cleanup_state.store.prune_llm_calls(retention_days).await {
                            tracing::warn!(error = %e, retention_days, "failed to prune expired llm calls");
                        }
                    }
                }
                _ = shutdown.cancelled() => break,
            }
        }
    });

    ema::http::scheduler::spawn(state.clone(), cancel.clone());

    let router = ema::http::router(state.clone());
    let server = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let _ = tokio::signal::ctrl_c().await;
        cancel.cancel();
    });
    if let Err(e) = server.await {
        eprintln!("server error: {e}");
        return Err(EXIT_PORT);
    }
    if cfg.storage.shutdown_backup {
        // The fixed filename is overwritten on each shutdown so only the most
        // recent snapshot is kept; disable storage.shutdown_backup to opt out.
        let db_backup = path.with_extension("db.bak");
        if let Err(e) = state.store.backup(&db_backup).await {
            tracing::warn!(path = %db_backup.display(), error = %e, "shutdown database backup failed");
        }
        let config_path = ema::store::config_db_path(&path);
        let config_backup = config_path.with_extension("db.bak");
        if let Err(e) = state.store.backup_config(&config_backup).await {
            tracing::warn!(path = %config_backup.display(), error = %e, "shutdown config backup failed");
        }
    }
    ema::http::shutdown(&state).await;
    Ok(())
}
