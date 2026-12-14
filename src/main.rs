//! casaos-rs — a Rust reimplementation of the CasaOS core service.
//!
//! Serves the same `/v1` API as `github.com/IceWhaleTech/CasaOS` (file manager,
//! system info, Samba shares, storage, notifications) plus the `/v2` health
//! endpoints. Runs standalone: no gateway or message-bus required.

mod api;
mod config;
mod db;
mod error;
mod files;
mod models;
mod samba;
mod state;
mod storage;
mod sys;
mod tasks;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use crate::config::{Args, Config, VERSION};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse()?;
    if args.version {
        println!("v{VERSION}");
        return Ok(());
    }

    let mut cfg = Config::load(args.config.clone())?;
    if let Some(listen) = &args.listen {
        cfg.listen = listen
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid --listen value: {listen}"))?;
    }
    cfg.ensure_dirs()?;
    let _guard = init_tracing(&cfg);

    tracing::info!(
        version = VERSION,
        config = %cfg.path.display(),
        "starting casaos-rs"
    );
    if !config::is_root() {
        tracing::warn!(
            "not running as root: creating Samba shares and mounting CIFS shares will fail"
        );
    }

    let db_path = args.db.clone().unwrap_or_else(|| cfg.db_file());
    let db = db::Db::open(&db_path)?;
    let cfg = Arc::new(cfg);
    let (state, task_rx) = state::AppState::new(cfg.clone(), db);
    state.tasks.start_worker(task_rx);

    run_start_scripts(&cfg);

    let app = api::build(state.clone());
    let listener = tokio::net::TcpListener::bind(cfg.listen).await?;
    let actual = listener.local_addr()?;
    write_url_file(&cfg, actual);
    tracing::info!(address = %actual, "CasaOS-RS is listening");

    sd_notify("READY=1");

    let shutdown = state.shutdown.clone();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move { shutdown.notified().await })
    .await?;

    sd_notify("STOPPING=1");
    Ok(())
}

fn init_tracing(cfg: &Config) -> tracing_appender::non_blocking::WorkerGuard {
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let file = tracing_appender::rolling::never(
        &cfg.log_path,
        format!("{}.{}", cfg.log_save_name, cfg.log_file_ext),
    );
    let (writer, guard) = tracing_appender::non_blocking(file);
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(false),
        )
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .try_init();
    guard
}

fn write_url_file(cfg: &Config, addr: SocketAddr) {
    let path = cfg.runtime_path.join("casaos.url");
    let content = format!("http://{addr}");
    if let Err(err) = std::fs::write(&path, content) {
        tracing::warn!(error = %err, path = %path.display(), "cannot write address file");
    }
}

fn run_start_scripts(cfg: &Config) {
    let dir = Path::new("/etc/casaos/start.d");
    let _ = cfg;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut scripts: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().map(|e| e == "sh").unwrap_or(false))
        .collect();
    scripts.sort();
    for script in scripts {
        tracing::info!(script = %script.display(), "running start script");
        let _ = std::process::Command::new("bash").arg(&script).status();
    }
}

/// Minimal sd_notify without an extra crate (supports abstract sockets).
#[cfg(unix)]
fn sd_notify(state: &str) {
    use std::os::unix::net::UnixDatagram;

    let Ok(socket_path) = std::env::var("NOTIFY_SOCKET") else {
        return;
    };
    if socket_path.is_empty() {
        return;
    }

    if let Some(abstract_name) = socket_path.strip_prefix('@') {
        unsafe {
            let fd = libc::socket(libc::AF_UNIX, libc::SOCK_DGRAM, 0);
            if fd < 0 {
                return;
            }
            let mut addr: libc::sockaddr_un = std::mem::zeroed();
            addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
            addr.sun_path[0] = 0;
            let bytes = abstract_name.as_bytes();
            for (index, byte) in bytes.iter().take(106).enumerate() {
                addr.sun_path[index + 1] = *byte as libc::c_char;
            }
            let length =
                (std::mem::size_of::<libc::sa_family_t>() + 1 + bytes.len()) as libc::socklen_t;
            libc::sendto(
                fd,
                state.as_ptr() as *const libc::c_void,
                state.len(),
                0,
                &addr as *const libc::sockaddr_un as *const libc::sockaddr,
                length,
            );
            libc::close(fd);
        }
    } else if let Ok(socket) = UnixDatagram::unbound() {
        let _ = socket.send_to(state.as_bytes(), &socket_path);
    }
}

#[cfg(not(unix))]
fn sd_notify(_state: &str) {}
