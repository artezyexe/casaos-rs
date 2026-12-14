//! Background copy/move/compress/extract tasks with progress reporting.
//!
//! The Go service keeps this queue in memory and pushes progress over
//! socket.io. We keep the same in-memory queue and broadcast the same
//! `casaos:file:operate` event (consumers can read it from
//! `GET /v1/notify/stream`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::files;
use crate::models::{FileItem, FileOperate};

struct Task {
    op: FileOperate,
    cancel: Arc<AtomicBool>,
    last_notify: Instant,
}

pub struct TaskManager {
    tasks: Mutex<Vec<Task>>,
    notify: broadcast::Sender<Value>,
    tx: UnboundedSender<String>,
}

impl TaskManager {
    pub fn new(notify: broadcast::Sender<Value>) -> (Arc<Self>, UnboundedReceiver<String>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let manager = Arc::new(Self {
            tasks: Mutex::new(Vec::new()),
            notify,
            tx,
        });
        (manager, rx)
    }

    pub fn enqueue(&self, op: FileOperate) -> String {
        let id = op.id.clone();
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Task {
                op,
                cancel: Arc::new(AtomicBool::new(false)),
                last_notify: Instant::now(),
            });
        let _ = self.tx.send(id.clone());
        id
    }

    /// Single background worker: tasks run one after another, like the Go queue.
    pub fn start_worker(self: &Arc<Self>, mut rx: UnboundedReceiver<String>) {
        let manager = self.clone();
        tokio::spawn(async move {
            while let Some(id) = rx.recv().await {
                let worker = manager.clone();
                let _ = tokio::task::spawn_blocking(move || worker.run(&id)).await;
            }
        });
    }

    pub fn list(&self) -> Vec<FileOperate> {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|t| t.op.clone())
            .collect()
    }

    pub fn cancel(&self, id: &str) -> bool {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let mut found = false;
        for task in tasks.iter_mut() {
            if id == "0" || task.op.id == id {
                task.cancel.store(true, Ordering::Relaxed);
                task.op.finished = true;
                found = true;
            }
        }
        found
    }

    fn is_cancelled(&self, id: &str) -> bool {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|t| t.op.id == id)
            .map(|t| t.cancel.load(Ordering::Relaxed))
            .unwrap_or(true)
    }

    fn add_progress(&self, id: &str, item: usize, delta: i64) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(task) = tasks.iter_mut().find(|t| t.op.id == id) else {
            return;
        };
        if let Some(it) = task.op.item.get_mut(item) {
            it.processed_size = (it.processed_size + delta).min(it.size);
        }
        task.op.processed_size = task.op.item.iter().map(|i| i.processed_size).sum();
        if task.last_notify.elapsed() >= Duration::from_secs(1) {
            task.last_notify = Instant::now();
            let payload = json!({"type": "casaos:file:operate", "data": task.op});
            let _ = self.notify.send(payload);
        }
    }

    fn finish_item(&self, id: &str, item: usize) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = tasks.iter_mut().find(|t| t.op.id == id) {
            if let Some(it) = task.op.item.get_mut(item) {
                it.processed_size = it.size;
                it.finished = true;
            }
            task.op.processed_size = task.op.item.iter().map(|i| i.processed_size).sum();
        }
    }

    fn run(self: &Arc<Self>, id: &str) {
        let op = {
            let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            match tasks.iter().find(|t| t.op.id == id) {
                Some(t) => t.op.clone(),
                None => return,
            }
        };

        if op.op_type == "compress" || op.op_type == "extract" {
            self.run_archive(&op);
            return;
        }

        let to = PathBuf::from(&op.to);
        for (idx, item) in op.item.iter().enumerate() {
            if self.is_cancelled(id) {
                break;
            }
            let from = PathBuf::from(&item.from);
            if !from.exists() {
                tracing::warn!(path = %from.display(), "task source vanished");
                self.finish_item(id, idx);
                continue;
            }
            let mut progress = |delta: u64| self.add_progress(id, idx, delta as i64);
            let result = if op.op_type == "move" {
                files::move_path(&from, &to, &op.style, &mut progress)
            } else {
                files::copy_path(&from, &to, &op.style, &mut progress)
            };
            if let Err(err) = result {
                tracing::error!(error = %err, from = %from.display(), "file operation failed");
            }
            self.finish_item(id, idx);
        }
        self.complete(id);
    }

    fn run_archive(self: &Arc<Self>, op: &FileOperate) {
        let to = PathBuf::from(&op.to);
        if op.op_type == "compress" {
            let looks_like_archive = to.extension().is_some();
            let target = if looks_like_archive {
                to.clone()
            } else {
                let first = op
                    .item
                    .first()
                    .and_then(|i| {
                        PathBuf::from(&i.from)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                    })
                    .unwrap_or_else(|| "archive".to_string());
                to.join(format!(
                    "{}-{}.zip",
                    first,
                    chrono::Local::now().format("%Y%m%d%H%M%S")
                ))
            };
            let sources: Vec<PathBuf> = op.item.iter().map(|i| PathBuf::from(&i.from)).collect();
            let name = target.to_string_lossy();
            let format = if name.ends_with(".tar.gz") {
                "targz"
            } else if name.ends_with(".tar") {
                "tar"
            } else {
                "zip"
            };
            if let Err(err) = files::create_archive(&sources, format, &target) {
                tracing::error!(error = %err, "compress failed");
            }
            for idx in 0..op.item.len() {
                self.finish_item(&op.id, idx);
            }
        } else {
            for (idx, item) in op.item.iter().enumerate() {
                if self.is_cancelled(&op.id) {
                    break;
                }
                let src = PathBuf::from(&item.from);
                if let Err(err) = files::extract_archive(&src, &to) {
                    tracing::error!(error = %err, path = %src.display(), "extract failed");
                }
                self.finish_item(&op.id, idx);
            }
        }
        self.complete(&op.id);
    }

    fn complete(&self, id: &str) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(task) = tasks.iter_mut().find(|t| t.op.id == id) {
            task.op.finished = true;
            for item in task.op.item.iter_mut() {
                if !item.finished {
                    item.finished = true;
                    item.processed_size = item.size;
                }
            }
            task.op.processed_size = task.op.total_size;
            let payload = json!({"type": "casaos:file:operate", "data": task.op});
            let _ = self.notify.send(payload);
        }
    }
}

pub fn new_task(op_type: &str, items: Vec<FileItem>, to: &str, style: &str) -> FileOperate {
    let total: i64 = items.iter().map(|i| i.size).sum();
    FileOperate {
        id: uuid::Uuid::new_v4().to_string(),
        op_type: op_type.to_string(),
        item: items,
        total_size: total,
        processed_size: 0,
        to: to.to_string(),
        style: style.to_string(),
        finished: false,
    }
}
