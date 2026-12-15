//! `/v1/sys/*` and `/v1/port/*` handlers.

use std::collections::HashMap;
use std::path::PathBuf;

use axum::{
    body::Body,
    extract::{Path as AxumPath, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::config::VERSION;
use crate::error::*;
use crate::state::AppState;
use crate::sys;

pub async fn ping() -> &'static str {
    "pong"
}

pub async fn version_current() -> String {
    VERSION.to_string()
}

pub async fn version_check() -> Response {
    // The Go service asks api.casaos.io here; a self-hosted rewrite keeps the
    // same response shape without phoning home. `need_update` is always false.
    ok(json!({
        "need_update": false,
        "version": {
            "id": 0,
            "change_log": "",
            "version": VERSION,
            "created_at": "0001-01-01T00:00:00Z",
            "updated_at": "0001-01-01T00:00:00Z"
        },
        "current_version": VERSION
    }))
}

pub async fn hardware() -> Response {
    ok(json!({
        "drive_model": sys::device_model(),
        "arch": sys::arch(),
    }))
}

pub async fn disk() -> Response {
    ok(sys::disk_usage("/"))
}

pub async fn utilization(State(state): State<AppState>) -> Response {
    let (cpu_percent, cpu_num, temperature, cpu_model, mem, net) = {
        let mut guard = state.sys.lock().unwrap_or_else(|e| e.into_inner());
        guard.refresh();
        let system = &guard.sys;
        let percent = ((system.global_cpu_info().cpu_usage() as f64) * 10.0).round() / 10.0;
        (
            percent,
            system.cpus().len(),
            sys::cpu_temperature(&guard.components),
            sys::cpu_vendor_class(system),
            sys::mem_info(system),
            sys::net_stats_json(),
        )
    };

    let disk = sys::disk_usage("/");
    let disk_total = disk["total"].as_u64().unwrap_or(0);
    let disk_used = disk["used"].as_u64().unwrap_or(0);
    let disk_avail = disk["free"].as_u64().unwrap_or(0);
    let disk_health = if disk["usedPercent"].as_f64().unwrap_or(0.0) >= 90.0 {
        "Damage"
    } else {
        "Healthy"
    };

    let mut data = json!({
        "cpu": {
            "percent": cpu_percent,
            "num": cpu_num,
            "temperature": temperature,
            "power": {},
            "model": cpu_model,
        },
        "mem": mem,
        "net": net,
        // The stock UI's Storage widget reads these merged system values
        // instead of calling /v1/sys/disk.
        "sys_disk": {
            "size": disk_total,
            "used": disk_used,
            "avail": disk_avail,
            "health": disk_health,
        },
        "sys_usb": [],
    });

    if let Ok(extra) = state.system_temp.lock() {
        for (key, value) in extra.iter() {
            data[key.as_str()] = value.clone();
        }
    }
    ok(data)
}

pub async fn logs(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let lines = q
        .get("line")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(100);
    let path = state.cfg.log_file();
    match crate::files::tail_file(&path, lines) {
        Ok(text) => ok(json!(text)),
        Err(err) => ok(json!(err.to_string())),
    }
}

pub async fn debug(State(state): State<AppState>) -> Response {
    let info = sys::sys_info_lines();
    let disk = sys::disk_usage("/");
    let total = disk["total"].as_u64().unwrap_or(0) >> 20;
    let used = disk["used"].as_u64().unwrap_or(0) >> 20;
    let text = format!(
        "\n\t - OS: {}\n\t - CasaOS Version: {}\n\t - Disk Total: {} \n\t - Disk Used: {} \n\t - System Info: {}\n\t - Remote Version: \n\t - Browser: $Browser$ \n\t - Version: $Version$\n",
        sys::host_os(),
        VERSION,
        total,
        used,
        info.join(" | ")
    );
    let _ = &state;
    ok(json!(text))
}

pub async fn proxy(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(url) = q
        .get("url")
        .filter(|v| v.starts_with("http://") || v.starts_with("https://"))
    else {
        return ApiError::bad(INVALID_PARAMS, json!("url is required")).into_response();
    };
    let response = match state.http.get(url).send().await {
        Ok(r) => r,
        Err(err) => {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
        }
    };
    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.to_string());
    let bytes = match response.bytes().await {
        Ok(b) => b,
        Err(err) => {
            return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response()
        }
    };
    let mut out = Response::new(Body::from(bytes));
    *out.status_mut() = StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if let Some(ct) = content_type {
        if let Ok(value) = axum::http::HeaderValue::from_str(&ct) {
            out.headers_mut().insert(header::CONTENT_TYPE, value);
        }
    }
    out
}

pub async fn set_state(
    State(state): State<AppState>,
    AxumPath(action): AxumPath<String>,
) -> Response {
    let action = action.to_ascii_lowercase();
    if action != "off" && action != "restart" {
        return ApiError::bad(INVALID_PARAMS, json!("state must be off or restart"))
            .into_response();
    }
    if !state.cfg.allow_power_actions {
        return ApiError::internal(
            SERVICE_ERROR,
            json!("power actions are disabled; set [system] AllowPowerActions = true"),
        )
        .into_response();
    }
    let command = if action == "off" {
        "poweroff"
    } else {
        "reboot"
    };
    std::process::Command::new("systemctl")
        .arg(command)
        .spawn()
        .ok();
    ok(json!("The operation will be completed shortly."))
}

pub async fn stop(State(state): State<AppState>) -> Response {
    let shutdown = state.shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        shutdown.notify_waiters();
    });
    ok(json!(null))
}

pub async fn entry(State(state): State<AppState>) -> Response {
    let modules: PathBuf = state.cfg.db_path.join("www/modules");
    let mut entries: Vec<Value> = Vec::new();
    if let Ok(dir) = std::fs::read_dir(&modules) {
        for item in dir.flatten() {
            let file = item.path().join("entry.json");
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            match serde_json::from_str::<Value>(&text) {
                Ok(Value::Array(values)) => entries.extend(values),
                Ok(value) => entries.push(value),
                Err(err) => {
                    tracing::warn!(error = %err, path = %file.display(), "invalid entry.json")
                }
            }
        }
    }
    let data = Value::Array(entries);
    ok(data)
}

pub async fn get_port(Query(q): Query<HashMap<String, String>>) -> Response {
    let kind = q.get("type").map(|s| s.as_str()).unwrap_or("tcp");
    let mut port = sys::free_port();
    if kind.eq_ignore_ascii_case("udp") {
        // UDP has no listener handle; probe until an unused port shows up.
        for _ in 0..16 {
            if sys::port_available(port, "udp") {
                break;
            }
            port = sys::free_port();
        }
    }
    ok(json!(port))
}

pub async fn port_check(
    AxumPath(port): AxumPath<u16>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let kind = q.get("type").map(|s| s.as_str()).unwrap_or("tcp");
    ok(json!(sys::port_available(port, kind)))
}

pub async fn ssh_login(Json(body): Json<Value>) -> Response {
    let username = body.get("username").and_then(|v| v.as_str()).unwrap_or("");
    let password = body.get("password").and_then(|v| v.as_str()).unwrap_or("");
    let port = body.get("port").and_then(|v| v.as_str()).unwrap_or("");
    if username.is_empty() || password.is_empty() || port.is_empty() {
        return ApiError::bad(
            INVALID_PARAMS,
            json!("Username or password or port is empty"),
        )
        .into_response();
    }
    ApiError::internal(
        SERVICE_ERROR,
        json!("SSH credential verification is not implemented in casaos-rs; use the OpenSSH server directly"),
    )
    .into_response()
}

pub async fn wsssh() -> Response {
    ApiError::internal(
        SERVICE_ERROR,
        json!("the web SSH terminal is not implemented in casaos-rs"),
    )
    .into_response()
}

pub async fn system_update() -> Response {
    ApiError::internal(
        SERVICE_ERROR,
        json!("self-update is not implemented in casaos-rs; update the binary with your package manager"),
    )
    .into_response()
}
