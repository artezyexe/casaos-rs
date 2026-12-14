//! Shared application state handed to every axum handler.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use sysinfo::{Components, Disks, System};
use tokio::sync::{broadcast, Notify};

use crate::config::Config;
use crate::db::Db;
use crate::tasks::TaskManager;

pub struct SysState {
    pub sys: System,
    pub components: Components,
    pub disks: Disks,
    last_refresh: Instant,
}

impl SysState {
    pub fn new() -> Self {
        Self {
            sys: System::new_all(),
            components: Components::new_with_refreshed_list(),
            disks: Disks::new_with_refreshed_list(),
            last_refresh: Instant::now(),
        }
    }

    /// CPU usage needs two samples; refresh at most every second.
    pub fn refresh(&mut self) {
        if self.last_refresh.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.sys.refresh_cpu();
        self.sys.refresh_memory();
        self.components.refresh();
        self.disks.refresh();
        self.last_refresh = Instant::now();
    }
}

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub db: Db,
    pub sys: Arc<Mutex<SysState>>,
    pub tasks: Arc<TaskManager>,
    pub http: reqwest::Client,
    pub notify_tx: broadcast::Sender<Value>,
    pub system_temp: Arc<Mutex<HashMap<String, Value>>>,
    pub shutdown: Arc<Notify>,
}

impl AppState {
    pub fn new(cfg: Arc<Config>, db: Db) -> (Self, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let (notify_tx, _) = broadcast::channel(256);
        let (tasks, rx) = TaskManager::new(notify_tx.clone());
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("casaos-rs/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        (
            Self {
                cfg,
                db,
                sys: Arc::new(Mutex::new(SysState::new())),
                tasks,
                http,
                notify_tx,
                system_temp: Arc::new(Mutex::new(HashMap::new())),
                shutdown: Arc::new(Notify::new()),
            },
            rx,
        )
    }
}
