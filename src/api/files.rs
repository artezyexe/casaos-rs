//! `/v1/file`, `/v1/folder`, `/v1/batch`, `/v1/image` handlers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use axum::{
    body::Body,
    extract::{Multipart, Path as AxumPath, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::error::*;
use crate::files;
use crate::models::{FileItem, FileOperateReq, FileUpdate, FsListResp, ObjResp};
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    pub path: Option<String>,
    pub page: Option<String>,
    pub index: Option<String>,
    pub size: Option<String>,
    pub sort: Option<String>,
    pub order: Option<String>,
    pub extract_folder: Option<String>,
}

fn content_disposition(name: &str) -> String {
    format!(
        "attachment; filename*=utf-8''{}",
        utf8_percent_encode(name, NON_ALPHANUMERIC)
    )
}

async fn serve_file(path: &Path, name: &str, req: Request) -> Response {
    let response = match ServeFile::new(path).oneshot(req).await {
        Ok(response) => response,
        Err(_) => {
            return ApiError::internal(SERVICE_ERROR, json!("cannot serve file")).into_response()
        }
    };
    let (mut parts, body) = response.into_parts();
    if let Ok(value) = HeaderValue::from_str(&content_disposition(name)) {
        parts.headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Response::from_parts(parts, Body::new(body))
}

pub async fn list_folder(State(state): State<AppState>, Query(q): Query<ListQuery>) -> Response {
    let path = q.path.clone().unwrap_or_default();
    let page = q
        .index
        .as_deref()
        .or(q.page.as_deref())
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(1);
    let size = q
        .size
        .as_deref()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(100_000);

    let infos = match files::read_dir(Path::new(&path)) {
        Ok(infos) => infos,
        Err(err) => {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
        }
    };

    let shares = state.db.list_shares().unwrap_or_default();
    let share_map: HashMap<String, i64> = shares.iter().map(|s| (s.path.clone(), s.id)).collect();
    let under_media = path.starts_with("/mnt") || path.starts_with("/media");

    let mut content: Vec<ObjResp> = Vec::new();
    for info in &infos {
        if info.is_dir && info.name == ".temp" {
            continue;
        }
        let mut obj = ObjResp::from(info);
        let mut extensions = Map::new();
        if let Some(id) = share_map.get(&info.path) {
            extensions.insert(
                "share".to_string(),
                json!({"shared": "true", "id": id.to_string()}),
            );
            extensions.insert("mounted".to_string(), json!(false));
        }
        if under_media && !extensions.contains_key("mounted") {
            extensions.insert("mounted".to_string(), json!(files::is_mounted(&info.path)));
        }
        if !extensions.is_empty() {
            obj.extensions = Some(Value::Object(extensions));
        }
        content.push(obj);
    }

    if let Some(sort) = q.sort.as_deref() {
        match sort {
            "name" => content.sort_by(|a, b| natord::compare(&a.name, &b.name)),
            "size" => content.sort_by_key(|item| item.size),
            "modified" => content.sort_by_key(|item| item.modified),
            _ => {}
        }
        if q.order.as_deref() == Some("desc") {
            content.reverse();
        }
    }
    match q.extract_folder.as_deref() {
        Some("front") => content.sort_by_key(|item| !item.is_dir),
        Some("back") => content.sort_by_key(|item| item.is_dir),
        _ => {}
    }

    let total = content.len() as i64;
    let start = page
        .saturating_sub(1)
        .saturating_mul(size)
        .min(content.len());
    let end = (start + size).min(content.len());
    let page_content = content[start..end].to_vec();

    ok(json!(FsListResp {
        content: page_content,
        total,
        index: page,
        size,
    }))
}

pub async fn mkdir(Json(body): Json<Value>) -> Response {
    let path = body.get("path").and_then(|v| v.as_str()).unwrap_or("");
    if path.is_empty() {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    }
    let target = Path::new(path);
    if target.exists() {
        return ok_code(DIR_ALREADY_EXISTS, json!(null));
    }
    match std::fs::create_dir_all(target) {
        Ok(()) => ok(json!(null)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn create_file(Json(body): Json<Value>) -> Response {
    let path = body.get("path").and_then(|v| v.as_str()).unwrap_or("");
    if path.is_empty() {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    }
    let target = Path::new(path);
    if target.exists() {
        return ok_code(FILE_OR_DIR_EXISTS, json!(null));
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
    {
        Ok(_) => ok(json!(null)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct RenameReq {
    pub old_path: String,
    pub new_path: String,
}

pub async fn rename(Json(body): Json<RenameReq>) -> Response {
    if body.old_path.is_empty() || body.new_path.is_empty() {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    }
    if files::is_mounted(&body.old_path) {
        return ApiError::internal(MOUNTED_DIRECTORIES, json!(message(MOUNTED_DIRECTORIES)))
            .into_response();
    }
    match std::fs::rename(&body.old_path, &body.new_path) {
        Ok(()) => ok(json!(null)),
        Err(err) => ok_code(SERVICE_ERROR, json!(err.to_string())),
    }
}

pub async fn read_content(Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(path) = q.get("path").filter(|p| !p.is_empty()) else {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    };
    if !Path::new(path).exists() {
        return ApiError::internal(FILE_DOES_NOT_EXIST, json!(null)).into_response();
    }
    match std::fs::read(path) {
        Ok(bytes) => ok(json!(String::from_utf8_lossy(&bytes))),
        Err(err) => ApiError::internal(FILE_READ_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn write_content(Json(body): Json<FileUpdate>) -> Response {
    if !Path::new(&body.file_path).exists() {
        return ApiError::internal(FILE_ALREADY_EXISTS, json!(null)).into_response();
    }
    match std::fs::write(&body.file_path, body.content.as_bytes()) {
        Ok(()) => ok(json!(null)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn download_single(Query(q): Query<HashMap<String, String>>, req: Request) -> Response {
    let Some(path) = q.get("path").filter(|p| !p.is_empty()) else {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    };
    if !Path::new(path).exists() {
        return ApiError::internal(FILE_DOES_NOT_EXIST, json!(null)).into_response();
    }
    let name = Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_string());
    serve_file(Path::new(path), &name, req).await
}

pub async fn download_batch(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
    req: Request,
) -> Response {
    let Some(files_param) = q.get("files").filter(|f| !f.is_empty()) else {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    };
    let paths: Vec<PathBuf> = files_param
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .collect();
    if paths.is_empty() {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    }
    for path in &paths {
        if !path.exists() {
            return ApiError::internal(FILE_DOES_NOT_EXIST, json!(null)).into_response();
        }
    }

    if paths.len() == 1 && paths[0].is_file() {
        let name = paths[0]
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "download".to_string());
        return serve_file(&paths[0], &name, req).await;
    }

    let format = q.get("format").cloned().unwrap_or_default();
    let Some(extension) = files::archive_extension(&format) else {
        return ApiError::bad(INVALID_PARAMS, json!("format not implemented")).into_response();
    };
    let base = files::common_parent(&paths);
    let name = files::unique_archive_name(base.as_deref(), extension);
    let target = state
        .cfg
        .tmp_dir
        .join(format!("download-{}{}", uuid::Uuid::new_v4(), extension));

    let sources = paths.clone();
    let fmt = format.clone();
    let out = target.clone();
    let archive =
        tokio::task::spawn_blocking(move || files::create_archive(&sources, &fmt, &out)).await;
    match archive {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
        }
        Err(err) => {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
        }
    }

    let file = match tokio::fs::File::open(&target).await {
        Ok(file) => file,
        Err(err) => {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
        }
    };
    let stream = ReaderStream::new(file);
    let mut response = Response::new(Body::from_stream(stream));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&content_disposition(&name))
            .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));

    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(600)).await;
        let _ = tokio::fs::remove_file(&target).await;
    });
    response
}

pub async fn delete_files(State(_state): State<AppState>, Json(body): Json<Value>) -> Response {
    let paths: Vec<String> = match &body {
        Value::Array(items) => items
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect(),
        Value::Object(map) => map
            .get("paths")
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    if paths.is_empty() {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    }
    for path in &paths {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() || trimmed == "/" {
            return ApiError::internal(FILE_DELETE_ERROR, json!("refusing to delete the root"))
                .into_response();
        }
        if files::is_mounted(path) {
            return ApiError::internal(MOUNTED_DIRECTORIES, json!(message(MOUNTED_DIRECTORIES)))
                .into_response();
        }
    }
    for path in &paths {
        if let Err(err) = files::remove_path(Path::new(path)) {
            return ApiError::internal(FILE_DELETE_ERROR, json!(err.to_string())).into_response();
        }
    }
    ok(json!(null))
}

pub async fn create_task(
    State(state): State<AppState>,
    Json(body): Json<FileOperateReq>,
) -> Response {
    if body.item.is_empty() {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    }
    if !matches!(
        body.op_type.as_str(),
        "copy" | "move" | "compress" | "extract"
    ) {
        return ApiError::bad(
            INVALID_PARAMS,
            json!("type must be copy, move, compress or extract"),
        )
        .into_response();
    }
    if body.to.is_empty() {
        return ApiError::bad(INVALID_PARAMS, json!("destination is required")).into_response();
    }
    let first = &body.item[0].from;
    if let Some(parent) = Path::new(first).parent() {
        if parent.to_string_lossy().trim_end_matches('/') == body.to.trim_end_matches('/') {
            return ApiError::internal(SOURCE_DES_SAME, json!(message(SOURCE_DES_SAME)))
                .into_response();
        }
    }
    if body.op_type == "move" {
        for item in &body.item {
            if files::is_mounted(&item.from) {
                return ApiError::internal(
                    MOUNTED_DIRECTORIES,
                    json!(message(MOUNTED_DIRECTORIES)),
                )
                .into_response();
            }
        }
    }

    let sources: Vec<String> = body.item.iter().map(|i| i.from.clone()).collect();
    let sizes = tokio::task::spawn_blocking(move || {
        sources
            .iter()
            .map(|path| files::dir_size(Path::new(path)).unwrap_or(0) as i64)
            .collect::<Vec<i64>>()
    })
    .await
    .unwrap_or_default();

    let items: Vec<FileItem> = body
        .item
        .iter()
        .enumerate()
        .map(|(index, item)| FileItem {
            from: item.from.clone(),
            finished: false,
            size: sizes.get(index).copied().unwrap_or(0),
            processed_size: 0,
        })
        .collect();

    let task = crate::tasks::new_task(&body.op_type, items, &body.to, &body.style);
    state.tasks.enqueue(task);
    ok(json!(null))
}

pub async fn cancel_task(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    state.tasks.cancel(&id);
    ok(json!(null))
}

pub async fn list_tasks(State(state): State<AppState>) -> Response {
    ok(json!(state.tasks.list()))
}

pub async fn upload_check(Query(q): Query<HashMap<String, String>>) -> Response {
    let path = q.get("path").cloned().unwrap_or_default();
    let relative = q.get("relativePath").cloned().unwrap_or_default();
    let filename = q.get("filename").cloned().unwrap_or_default();
    let total_chunks = q
        .get("totalChunks")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let chunk_number = q.get("chunkNumber").cloned().unwrap_or_default();

    if !path.is_empty() && !relative.is_empty() && Path::new(&path).join(&relative).exists() {
        return (
            StatusCode::CONFLICT,
            Json(json!({"success": 409, "message": message(FILE_ALREADY_EXISTS), "data": null})),
        )
            .into_response();
    }

    let hash = files::chunk_hash(&filename);
    let mut temp_dir = Path::new(&path)
        .join(".temp")
        .join(format!("{hash}{total_chunks}"));
    if !filename.is_empty() && filename != relative {
        let dir_path = relative.trim_end_matches(&filename).trim_end_matches('/');
        temp_dir = temp_dir.join(dir_path);
    }
    let chunk = temp_dir.join(&chunk_number);
    if chunk.exists() {
        (
            StatusCode::OK,
            Json(json!({"success": 200, "message": message(FILE_ALREADY_EXISTS), "data": null})),
        )
            .into_response()
    } else {
        StatusCode::NO_CONTENT.into_response()
    }
}

pub async fn upload(State(state): State<AppState>, mut multipart: Multipart) -> Response {
    let mut path = String::new();
    let mut relative = String::new();
    let mut filename = String::new();
    let mut total_chunks: usize = 0;
    let mut chunk_number = String::new();
    let mut temp_file: Option<PathBuf> = None;
    let mut original_name = String::new();

    while let Some(field) = match multipart.next_field().await {
        Ok(field) => field,
        Err(err) => {
            return ApiError::bad(INVALID_PARAMS, json!(err.to_string())).into_response();
        }
    } {
        let name = field.name().unwrap_or_default().to_string();
        match name.as_str() {
            "file" => {
                original_name = field.file_name().unwrap_or("upload.bin").to_string();
                let tmp = state
                    .cfg
                    .tmp_dir
                    .join(format!("upload-{}", uuid::Uuid::new_v4()));
                let mut out = match tokio::fs::File::create(&tmp).await {
                    Ok(file) => file,
                    Err(err) => {
                        return ApiError::internal(SERVICE_ERROR, json!(err.to_string()))
                            .into_response()
                    }
                };
                let mut field = field;
                loop {
                    match field.chunk().await {
                        Ok(Some(chunk)) => {
                            if let Err(err) = out.write_all(&chunk).await {
                                return ApiError::internal(SERVICE_ERROR, json!(err.to_string()))
                                    .into_response();
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            return ApiError::bad(INVALID_PARAMS, json!(err.to_string()))
                                .into_response()
                        }
                    }
                }
                let _ = out.flush().await;
                temp_file = Some(tmp);
            }
            "path" => path = field.text().await.unwrap_or_default(),
            "relativePath" => relative = field.text().await.unwrap_or_default(),
            "filename" => filename = field.text().await.unwrap_or_default(),
            "totalChunks" => {
                total_chunks = field.text().await.unwrap_or_default().parse().unwrap_or(0)
            }
            "chunkNumber" => chunk_number = field.text().await.unwrap_or_default(),
            _ => {
                let _ = field.text().await;
            }
        }
    }

    if path.is_empty() {
        return ApiError::bad(INVALID_PARAMS, json!("path should not be empty")).into_response();
    }
    if filename.is_empty() {
        filename = original_name;
    }
    if relative.is_empty() {
        relative = filename.clone();
    }

    let hash = files::chunk_hash(&filename);
    let mut temp_dir = Path::new(&path)
        .join(".temp")
        .join(format!("{hash}{total_chunks}"));
    if filename != relative {
        let dir_path = relative.trim_end_matches(&filename).trim_end_matches('/');
        temp_dir = temp_dir.join(dir_path);
        if let Err(err) = std::fs::create_dir_all(Path::new(&path).join(dir_path)) {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
        }
    }
    let destination = Path::new(&path).join(&relative);

    if total_chunks > 1 {
        if let Err(err) = std::fs::create_dir_all(&temp_dir) {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
        }
        let chunk_file = temp_dir.join(if chunk_number.is_empty() {
            "1".to_string()
        } else {
            chunk_number.clone()
        });
        if chunk_file.exists() {
            let _ = std::fs::remove_file(&chunk_file);
        }
        if let Some(tmp) = temp_file {
            if let Err(err) = tokio::fs::rename(&tmp, &chunk_file).await {
                return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
            }
        }
        let count = std::fs::read_dir(&temp_dir).map(|d| d.count()).unwrap_or(0);
        if count >= total_chunks {
            if let Some(parent) = destination.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Err(err) = splice_chunks(&temp_dir, &destination) {
                return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
            }
            let cleanup = temp_dir.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(11)).await;
                let _ = tokio::fs::remove_dir_all(cleanup).await;
            });
        }
    } else if let Some(tmp) = temp_file {
        if let Some(parent) = destination.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(err) = tokio::fs::rename(&tmp, &destination).await {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
        }
    }

    ok(json!(null))
}

fn splice_chunks(dir: &Path, destination: &Path) -> std::io::Result<()> {
    let mut chunks: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)?
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name.parse::<u64>().unwrap_or(u64::MAX), entry.path())
        })
        .collect();
    chunks.sort_by_key(|(number, _)| *number);
    let mut output = std::fs::File::create(destination)?;
    for (_, path) in chunks {
        let mut input = std::fs::File::open(path)?;
        std::io::copy(&mut input, &mut output)?;
    }
    Ok(())
}

pub async fn image(Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(path) = q.get("path").filter(|p| !p.is_empty()) else {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    };
    if !Path::new(path).exists() {
        return ApiError::internal(FILE_ALREADY_EXISTS, json!(null)).into_response();
    }
    if q.get("type").map(|t| t.as_str()) == Some("thumbnail") {
        let source = PathBuf::from(path);
        match tokio::task::spawn_blocking(move || files::thumbnail(&source, 100)).await {
            Ok(Ok(bytes)) => {
                let mut response = Response::new(Body::from(bytes));
                response
                    .headers_mut()
                    .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
                response
            }
            Ok(Err(err)) => {
                ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
            }
            Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
        }
    } else {
        match std::fs::read(path) {
            Ok(bytes) => {
                let mime = mime_guess::from_path(path).first_or_octet_stream();
                let mut response = Response::new(Body::from(bytes));
                if let Ok(value) = HeaderValue::from_str(mime.as_ref()) {
                    response.headers_mut().insert(header::CONTENT_TYPE, value);
                }
                response
            }
            Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
        }
    }
}

pub async fn folder_size(Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(path) = q.get("path").filter(|p| !p.is_empty()) else {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    };
    match files::dir_size(Path::new(path)) {
        Ok(size) => ok(json!(size)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn folder_count(Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(path) = q.get("path").filter(|p| !p.is_empty()) else {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    };
    match files::count_entries(Path::new(path)) {
        Ok(count) => ok(json!(count)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn peers(State(state): State<AppState>) -> Response {
    match state.db.list_peers() {
        Ok(list) => ok(json!(list)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn file_ws() -> Response {
    ApiError::internal(
        SERVICE_ERROR,
        json!("the legacy file-transfer websocket is not implemented in casaos-rs"),
    )
    .into_response()
}
