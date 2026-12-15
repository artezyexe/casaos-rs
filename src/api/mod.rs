//! HTTP layer: route table, auth middleware and shared extractors.

pub mod files;
pub mod misc;
pub mod samba;
pub mod storage;
pub mod system;
pub mod v2;

use std::net::SocketAddr;

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::Response,
    routing::{any, delete, get, post, put},
    Router,
};
use serde_json::json;

use crate::error::{self, ApiError};
use crate::state::AppState;

pub fn build(state: AppState) -> Router {
    // Public endpoints (registered outside the JWT-protected group in Go).
    let public = Router::new()
        .route("/ping", get(system::ping))
        .route("/v1/sys/debug", get(system::debug))
        .route("/v1/sys/version/check", get(system::version_check))
        .route("/v1/sys/version/current", get(system::version_current))
        .route("/v1/recover/:kind", get(misc::recover))
        .route("/v2/health/services", get(v2::health_services))
        .route("/v2/health/ports", get(v2::health_ports))
        .route("/v2/health/logs", get(v2::health_logs))
        .route("/v2/file/test", get(v2::file_test));

    let protected = Router::new()
        // ---- system
        .route("/v1/sys/version", get(system::version_check))
        .route("/v1/sys/update", post(system::system_update))
        .route("/v1/sys/hardware", get(system::hardware))
        .route("/v1/sys/disk", get(system::disk))
        .route("/v1/sys/logs", get(system::logs))
        .route("/v1/sys/utilization", get(system::utilization))
        .route("/v1/sys/proxy", get(system::proxy))
        .route("/v1/sys/state/:state", put(system::set_state))
        .route("/v1/sys/entry", get(system::entry))
        .route("/v1/sys/stop", post(system::stop))
        .route("/v1/sys/ssh-login", post(system::ssh_login))
        .route("/v1/sys/wsssh", get(system::wsssh))
        // ---- ports
        .route("/v1/port", get(system::get_port))
        .route("/v1/port/", get(system::get_port))
        .route("/v1/port/state/:port", get(system::port_check))
        // ---- files
        .route(
            "/v1/file",
            get(files::download_single)
                .post(files::create_file)
                .put(files::write_content),
        )
        .route("/v1/file/name", put(files::rename))
        .route("/v1/file/content", get(files::read_content))
        .route(
            "/v1/file/upload",
            get(files::upload_check).post(files::upload),
        )
        .route("/v1/file/peers", get(files::peers))
        .route("/v1/file/ws", get(files::file_ws))
        .route("/v1/folder", get(files::list_folder).post(files::mkdir))
        .route("/v1/folder/name", put(files::rename))
        .route("/v1/folder/size", get(files::folder_size))
        .route("/v1/folder/count", get(files::folder_count))
        .route(
            "/v1/batch",
            get(files::download_batch).delete(files::delete_files),
        )
        .route("/v1/batch/task", post(files::create_task))
        .route("/v1/batch/tasks", get(files::list_tasks))
        .route("/v1/batch/:id/task", delete(files::cancel_task))
        .route("/v1/image", get(files::image))
        // ---- samba
        .route(
            "/v1/samba/shares",
            get(samba::list_shares).post(samba::create_shares),
        )
        .route("/v1/samba/shares/status", get(samba::status))
        .route("/v1/samba/shares/:id", delete(samba::delete_share))
        .route(
            "/v1/samba/connections",
            get(samba::list_connections).post(samba::create_connection),
        )
        .route(
            "/v1/samba/connections/:id",
            delete(samba::delete_connection),
        )
        // ---- storage
        .route(
            "/v1/cloud",
            get(storage::list_storages).delete(storage::unmount),
        )
        .route("/v1/driver", get(storage::drivers))
        // ---- notify
        .route("/v1/notify/system_status", post(misc::system_status))
        .route("/v1/notify/stream", get(misc::notify_stream))
        .route("/v1/notify", get(misc::list_notify))
        .route("/v1/notify/read/:id", put(misc::read_notify))
        .route(
            "/v1/notify/:path",
            post(misc::notify).delete(misc::delete_notify),
        )
        // ---- misc
        .route("/v1/other/search", get(misc::search).post(misc::search))
        .route("/v1/zt/*path", any(misc::zerotier_proxy))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), auth));

    Router::new()
        .merge(public)
        .merge(protected)
        .layer(axum::extract::DefaultBodyLimit::max(
            16 * 1024 * 1024 * 1024,
        ))
        .layer(tower_http::compression::CompressionLayer::new())
        .layer(
            tower_http::cors::CorsLayer::new()
                .allow_origin(tower_http::cors::Any)
                .allow_methods(tower_http::cors::Any)
                .allow_headers(tower_http::cors::Any),
        )
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .with_state(state)
}

/// JWT (ES256, CasaOS gateway public key) or static API token, with loopback
/// trusted exactly like the Go `Skipper`.
async fn auth(
    State(state): State<AppState>,
    connect: Option<ConnectInfo<SocketAddr>>,
    req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if !state.cfg.auth_enabled {
        return Ok(next.run(req).await);
    }
    if let Some(ConnectInfo(addr)) = connect {
        if addr.ip().is_loopback() {
            return Ok(next.run(req).await);
        }
    }

    let mut token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim_start_matches("Bearer ").trim().to_string())
        .unwrap_or_default();
    if token.is_empty() {
        token = req
            .uri()
            .query()
            .and_then(|q| {
                q.split('&').find_map(|pair| {
                    let (k, v) = pair.split_once('=')?;
                    if k == "token" {
                        Some(v.to_string())
                    } else {
                        None
                    }
                })
            })
            .unwrap_or_default();
    }

    if !state.cfg.api_token.is_empty() && token == state.cfg.api_token {
        return Ok(next.run(req).await);
    }

    if token.is_empty() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            error::ERROR_AUTH_TOKEN,
            json!(null),
        ));
    }

    let pem = std::fs::read(&state.cfg.public_key).map_err(|_| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            error::ERROR_AUTH_TOKEN,
            json!("public key not available"),
        )
    })?;
    let key = jsonwebtoken::DecodingKey::from_ec_pem(&pem).map_err(|_| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            error::ERROR_AUTH_TOKEN,
            json!("invalid public key"),
        )
    })?;
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::ES256);
    validation.required_spec_claims.clear();
    validation.validate_exp = true;
    match jsonwebtoken::decode::<serde_json::Value>(&token, &key, &validation) {
        Ok(_) => Ok(next.run(req).await),
        Err(err) => Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            error::ERROR_AUTH_TOKEN,
            json!(err.to_string()),
        )),
    }
}
