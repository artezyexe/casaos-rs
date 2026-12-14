//! Notifications, search proxy, ZeroTier proxy and OAuth recovery stub.

use std::collections::HashMap;
use std::convert::Infallible;

use axum::{
    body::Body,
    extract::{Path as AxumPath, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse, Response,
    },
    Json,
};
use futures_util::stream;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::error::*;
use crate::models::AppNotify;
use crate::state::AppState;

pub async fn notify(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let now = chrono::Utc::now().timestamp().to_string();
    let id = uuid::Uuid::new_v4().to_string();
    let record = AppNotify {
        state: 1,
        message: serde_json::to_string(&body).unwrap_or_default(),
        created_at: now.clone(),
        updated_at: now,
        id: id.clone(),
        kind: 1,
        icon: String::new(),
        name: name.clone(),
        class: 0,
        custom_id: id,
    };
    if let Err(err) = state.db.add_notify(&record) {
        return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
    }
    let _ = state.notify_tx.send(json!({"type": name, "data": body}));
    ok(json!(null))
}

pub async fn system_status(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    if let Value::Object(map) = body {
        if let Ok(mut extra) = state.system_temp.lock() {
            for (key, value) in map {
                extra.insert(key, value);
            }
        }
    }
    let _ = state
        .notify_tx
        .send(json!({"type": "casaos:system:status", "data": null}));
    ok(json!(null))
}

pub async fn list_notify(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let limit = q
        .get("limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(100);
    match state.db.list_notify(limit) {
        Ok(list) => ok(json!(list)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn read_notify(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.db.mark_notify_read(&id, 2) {
        Ok(()) => ok(json!(null)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn delete_notify(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.db.delete_notify(&id) {
        Ok(()) => ok(json!(null)),
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn notify_stream(
    State(state): State<AppState>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let receiver = state.notify_tx.subscribe();
    let events = stream::unfold(receiver, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(value) => {
                    return Some((Ok(Event::default().data(value.to_string())), receiver));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(events).keep_alive(KeepAlive::default())
}

pub async fn search(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
    req: Request,
) -> Response {
    let mut url = q.get("url").cloned().unwrap_or_default();
    if url.is_empty() {
        let body = axum::body::to_bytes(req.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap_or_default();
        if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&body) {
            url = map
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
        }
    }
    if url.is_empty() {
        return ApiError::bad(INVALID_PARAMS, json!("key is empty")).into_response();
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return ApiError::bad(INVALID_PARAMS, json!("url must be http(s)")).into_response();
    }
    match state.http.get(&url).send().await {
        Ok(response) => match response.text().await {
            Ok(text) => ok(json!(text)),
            Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
        },
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn zerotier_proxy(
    State(state): State<AppState>,
    AxumPath(path): AxumPath<String>,
    req: Request,
) -> Response {
    let token = std::fs::read_to_string(&state.cfg.zerotier_token_file)
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    if token.is_empty() {
        return ApiError::internal(
            SERVICE_ERROR,
            json!("ZeroTier authtoken not found; is zerotier-one installed?"),
        )
        .into_response();
    }

    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let url = format!(
        "{}/{}{}",
        state.cfg.zerotier_url.trim_end_matches('/'),
        path.trim_start_matches('/'),
        query
    );
    let method = reqwest::Method::from_bytes(req.method().as_str().as_bytes())
        .unwrap_or(reqwest::Method::GET);
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.to_string());
    let body = axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024)
        .await
        .unwrap_or_default();

    let mut outbound = state.http.request(method, &url).header("X-ZT1-Auth", token);
    if let Some(ct) = content_type {
        outbound = outbound.header("Content-Type", ct);
    }
    if !body.is_empty() {
        outbound = outbound.body(body.to_vec());
    }

    match outbound.send().await {
        Ok(response) => {
            let status = response.status();
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.to_string());
            let bytes = response.bytes().await.unwrap_or_default();
            let mut out = Response::new(Body::from(bytes));
            *out.status_mut() =
                StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            if let Some(ct) = content_type {
                if let Ok(value) = HeaderValue::from_str(&ct) {
                    out.headers_mut().insert(header::CONTENT_TYPE, value);
                }
            }
            out
        }
        Err(err) => ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response(),
    }
}

pub async fn recover(AxumPath(kind): AxumPath<String>) -> Response {
    let kind = kind.trim_end_matches('/').to_string();
    let message = format!(
        "Cloud drive authorization ({kind}) is not implemented in casaos-rs. Configure the remote in rclone and mount it under /mnt instead."
    );
    Html(format!("<p>{message}</p><script>window.close()</script>")).into_response()
}
