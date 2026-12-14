//! `/v2/*` endpoints from the OpenAPI spec (health + file test).

use std::fs;
use std::io::Write;

use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

use crate::error::{self, ApiError};
use crate::state::AppState;
use crate::sys;

pub async fn health_services() -> Response {
    let (running, not_running) = sys::casaos_services();
    Json(json!({"data": {"running": running, "not_running": not_running}})).into_response()
}

pub async fn health_ports() -> Response {
    let (tcp, udp) = sys::ports_in_use();
    Json(json!({"data": {"tcp": tcp, "udp": udp}})).into_response()
}

pub async fn health_logs(State(state): State<AppState>) -> Response {
    let dir = state.cfg.log_path.clone();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"message": err.to_string()})),
            )
                .into_response()
        }
    };

    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buffer);
        let options =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if zip.start_file(name, options).is_err() {
                continue;
            }
            if let Ok(bytes) = fs::read(&path) {
                let _ = zip.write_all(&bytes);
            }
        }
        if zip.finish().is_err() {
            return ApiError::internal(error::SERVICE_ERROR, json!("cannot build log archive"))
                .into_response();
        }
    }

    let mut response = Response::new(Body::from(buffer.into_inner()));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename*=utf-8''casaos-logs.zip"),
    );
    response
}

pub async fn file_test() -> Response {
    Json(json!({"data": "ok"})).into_response()
}
