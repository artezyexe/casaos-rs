//! `/v1/samba/*` handlers (server shares + client CIFS connections).

use std::path::Path;

use axum::{
    extract::{Path as AxumPath, State},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::error::*;
use crate::models::{Connection, ConnectionRequest, ShareRequest};
use crate::samba;
use crate::state::AppState;

pub async fn list_shares(State(state): State<AppState>) -> Response {
    match state.db.list_shares() {
        Ok(shares) => ok(json!(shares)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn create_shares(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let requests: Vec<ShareRequest> = match body {
        Value::Array(_) => match serde_json::from_value(body) {
            Ok(list) => list,
            Err(err) => {
                return ApiError::bad(INVALID_PARAMS, json!(err.to_string())).into_response()
            }
        },
        Value::Object(_) => match serde_json::from_value::<ShareRequest>(body) {
            Ok(single) => vec![single],
            Err(err) => {
                return ApiError::bad(INVALID_PARAMS, json!(err.to_string())).into_response()
            }
        },
        _ => return ApiError::bad(INVALID_PARAMS, json!(null)).into_response(),
    };

    for request in &requests {
        if request.path.is_empty() {
            return ApiError::bad(INSUFFICIENT_PERMISSIONS, json!(null)).into_response();
        }
        if !Path::new(&request.path).exists() {
            return ApiError::internal(DIR_NOT_EXISTS, json!(null)).into_response();
        }
        if !state
            .db
            .shares_by_path(&request.path)
            .unwrap_or_default()
            .is_empty()
        {
            return ApiError::bad(SHARE_ALREADY_EXISTS, json!(null)).into_response();
        }
        let basename = Path::new(&request.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !state
            .db
            .shares_by_path(&basename)
            .unwrap_or_default()
            .is_empty()
        {
            return ApiError::bad(SHARE_NAME_ALREADY_EXISTS, json!(null)).into_response();
        }
    }

    for request in &requests {
        let name = Path::new(&request.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&request.path, std::fs::Permissions::from_mode(0o777));
        }
        if let Err(err) = state.db.create_share(&request.path, &name, true) {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
        }
    }

    let _ = samba::init_main_conf(&state.cfg);
    let shares = state.db.list_shares().unwrap_or_default();
    let _ = samba::write_share_conf(&state.cfg, &shares);

    ok(json!(requests))
}

pub async fn delete_share(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if id.is_empty() {
        return ApiError::bad(INSUFFICIENT_PERMISSIONS, json!(null)).into_response();
    }
    let Ok(id_num) = id.parse::<i64>() else {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    };
    if let Err(err) = state.db.delete_share(id_num) {
        return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
    }
    let shares = state.db.list_shares().unwrap_or_default();
    let _ = samba::write_share_conf(&state.cfg, &shares);
    ok(json!(id))
}

pub async fn status(State(state): State<AppState>) -> Response {
    if !samba::is_running(&state.cfg) {
        return ApiError::internal(SERVICE_NOT_RUNNING, json!(null)).into_response();
    }
    let need_init = samba::need_init(&state.cfg);
    ok(json!({"need_init": need_init.to_string()}))
}

pub async fn list_connections(State(state): State<AppState>) -> Response {
    match state.db.list_connections() {
        Ok(list) => ok(json!(list)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn create_connection(
    State(state): State<AppState>,
    Json(body): Json<ConnectionRequest>,
) -> Response {
    let port = if body.port.is_empty() {
        "445".to_string()
    } else {
        body.port.clone()
    };
    if body.username.is_empty() || body.host.is_empty() {
        return ApiError::bad(CHARACTER_LIMIT, json!(null)).into_response();
    }
    let host = body
        .host
        .split('/')
        .next()
        .unwrap_or(&body.host)
        .to_string();
    if state.db.connection_by_host(&host).unwrap_or(None).is_some() {
        return ApiError::internal(RECORD_ALREADY_EXIST, json!(message(RECORD_ALREADY_EXIST)))
            .into_response();
    }

    let shares = match samba::remote_shares(&host, &port, &body.username, &body.password) {
        Ok(shares) => shares,
        Err(err) => {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
        }
    };

    let base = format!("/mnt/{host}");
    let _ = std::fs::create_dir_all(&base);
    for share in &shares {
        let mount_point = format!("{base}/{share}");
        let _ = std::fs::create_dir_all(&mount_point);
        if let Err(err) = samba::mount_share(
            &host,
            share,
            &mount_point,
            &port,
            &body.username,
            &body.password,
        ) {
            // The Go service ignores individual mount failures and keeps the
            // connection record; we log and continue for the same behaviour.
            tracing::warn!(error = %err, mount = %mount_point, "cifs mount failed");
        }
    }

    let directories = shares.join(",");
    let id = match state.db.create_connection(
        &body.username,
        &body.password,
        &host,
        &port,
        &directories,
        &base,
    ) {
        Ok(id) => id,
        Err(err) => {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
        }
    };

    ok(json!(Connection {
        id,
        username: body.username,
        password: None,
        host,
        port,
        mount_point: base,
    }))
}

pub async fn delete_connection(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Ok(id_num) = id.parse::<i64>() else {
        return ApiError::bad(INVALID_PARAMS, json!(null)).into_response();
    };
    let Some((username, password, host, port)) =
        state.db.connection_credentials(id_num).unwrap_or(None)
    else {
        return ApiError::internal(RECORD_NOT_EXIST, json!(null)).into_response();
    };
    let shares = match samba::remote_shares(&host, &port, &username, &password) {
        Ok(shares) => shares,
        Err(err) => {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
        }
    };
    let base = format!("/mnt/{host}");
    for share in &shares {
        let mount_point = format!("{base}/{share}");
        if crate::files::is_mounted(&mount_point) {
            if let Err(err) = samba::unmount(&mount_point) {
                tracing::error!(error = %err, mount = %mount_point, "unmount failed");
                return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
            }
        }
    }
    if let Ok(mut entries) = std::fs::read_dir(&base) {
        if entries.next().is_none() {
            let _ = std::fs::remove_dir_all(&base);
        }
    }
    if let Err(err) = state.db.delete_connection(id_num) {
        return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
    }
    ok(json!(id))
}
