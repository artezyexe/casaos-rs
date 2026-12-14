//! Wire models shared by the HTTP handlers.
//!
//! Field names mirror the Go structs (`model/*.go`) so the stock CasaOS web UI
//! and API clients keep parsing our responses.

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct PathInfo {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub date: DateTime<Local>,
    pub size: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ObjResp {
    pub name: String,
    pub size: i64,
    pub is_dir: bool,
    pub modified: DateTime<Local>,
    pub sign: String,
    pub thumb: String,
    #[serde(rename = "type")]
    pub kind: i32,
    pub path: String,
    pub date: DateTime<Local>,
    pub extensions: Option<Value>,
}

impl From<&PathInfo> for ObjResp {
    fn from(p: &PathInfo) -> Self {
        Self {
            name: p.name.clone(),
            size: p.size,
            is_dir: p.is_dir,
            modified: p.date,
            sign: String::new(),
            thumb: String::new(),
            kind: 0,
            path: p.path.clone(),
            date: p.date,
            extensions: None,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct FsListResp {
    pub content: Vec<ObjResp>,
    pub total: i64,
    pub index: usize,
    pub size: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Share {
    pub id: i64,
    pub anonymous: bool,
    pub path: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ShareRequest {
    #[serde(default)]
    pub anonymous: bool,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Connection {
    pub id: i64,
    pub username: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    pub host: String,
    pub port: String,
    pub mount_point: String,
}

#[derive(Debug, Deserialize)]
pub struct ConnectionRequest {
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MountPointOut {
    pub mount_point: String,
    pub fs: String,
    pub icon: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DriveInfo {
    pub name: String,
    pub icon: String,
    pub auth_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileItem {
    pub from: String,
    pub finished: bool,
    pub size: i64,
    pub processed_size: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileOperate {
    pub id: String,
    #[serde(rename = "type")]
    pub op_type: String,
    pub item: Vec<FileItem>,
    pub total_size: i64,
    pub processed_size: i64,
    pub to: String,
    pub style: String,
    pub finished: bool,
}

#[derive(Debug, Deserialize)]
pub struct FileItemReq {
    pub from: String,
}

#[derive(Debug, Deserialize)]
pub struct FileOperateReq {
    #[serde(rename = "type")]
    pub op_type: String,
    #[serde(default)]
    pub item: Vec<FileItemReq>,
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub style: String,
}

#[derive(Debug, Deserialize)]
pub struct FileUpdate {
    #[serde(alias = "path")]
    pub file_path: String,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppNotify {
    pub state: i32,
    pub message: String,
    pub created_at: String,
    pub updated_at: String,
    pub id: String,
    #[serde(rename = "type")]
    pub kind: i32,
    pub icon: String,
    pub name: String,
    pub class: i32,
    pub custom_id: String,
}
