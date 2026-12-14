//! API error codes and the CasaOS-compatible response envelope.
//!
//! The original service always answers with `{success, message, data}` and
//! frequently returns HTTP 200 while `success` carries the real status code.
//! We keep that behaviour so existing CasaOS clients keep working.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

pub const SUCCESS: i32 = 200;
pub const SERVICE_ERROR: i32 = 500;
pub const CLIENT_ERROR: i32 = 400;
pub const ERROR_AUTH_TOKEN: i32 = 401;

pub const INVALID_PARAMS: i32 = 4000;

pub const INSUFFICIENT_PERMISSIONS: i32 = 10011;

pub const DIR_ALREADY_EXISTS: i32 = 20001;
pub const FILE_ALREADY_EXISTS: i32 = 20002;
pub const FILE_OR_DIR_EXISTS: i32 = 20003;
pub const PORT_IS_OCCUPIED: i32 = 20004;
pub const VERIFICATION_FAILURE: i32 = 20006;
pub const RECORD_NOT_EXIST: i32 = 20007;
pub const RECORD_ALREADY_EXIST: i32 = 20008;
pub const SERVICE_NOT_RUNNING: i32 = 20009;
pub const CHARACTER_LIMIT: i32 = 20010;

pub const FILE_DOES_NOT_EXIST: i32 = 60001;
pub const FILE_READ_ERROR: i32 = 60002;
pub const FILE_DELETE_ERROR: i32 = 60003;
pub const DIR_NOT_EXISTS: i32 = 60004;
pub const SOURCE_DES_SAME: i32 = 60005;
pub const MOUNTED_DIRECTORIES: i32 = 60006;

pub const SHARE_ALREADY_EXISTS: i32 = 70001;
pub const SHARE_NAME_ALREADY_EXISTS: i32 = 70002;

/// Same messages as `pkg/utils/common_err/e.go` in the Go service.
pub fn message(code: i32) -> &'static str {
    match code {
        SUCCESS => "ok",
        SERVICE_ERROR | CLIENT_ERROR => "Fail",
        ERROR_AUTH_TOKEN => "Error auth token",
        INVALID_PARAMS => "Parameters Error",
        INSUFFICIENT_PERMISSIONS => "Insufficient permissions",
        DIR_ALREADY_EXISTS => "Folder already exists",
        FILE_ALREADY_EXISTS => "File already exists",
        FILE_OR_DIR_EXISTS => "File or folder already exists",
        PORT_IS_OCCUPIED => "Port is occupied",
        VERIFICATION_FAILURE => "Verification failure",
        RECORD_NOT_EXIST => "Record does not exist",
        RECORD_ALREADY_EXIST => "Record already exists",
        SERVICE_NOT_RUNNING => "Service is not running",
        CHARACTER_LIMIT => {
            "Only uppercase letters, lowercase letters and numbers are allowed for username and password."
        }
        FILE_DOES_NOT_EXIST => "File does not exist",
        FILE_READ_ERROR => "File read error",
        FILE_DELETE_ERROR => "Delete error",
        DIR_NOT_EXISTS => "Directory does not exist",
        SOURCE_DES_SAME => "Source and destination cannot be the same.",
        MOUNTED_DIRECTORIES => "The directory is mounted, please unmount it first.",
        SHARE_ALREADY_EXISTS => "Share already exists",
        SHARE_NAME_ALREADY_EXISTS => "Share name already exists",
        _ => "Fail",
    }
}

pub fn body(code: i32, data: Value) -> Value {
    json!({
        "success": code,
        "message": message(code),
        "data": data,
    })
}

/// Successful response, always HTTP 200 like the Go handlers.
pub fn ok(data: Value) -> Response {
    Json(body(SUCCESS, data)).into_response()
}

/// Success envelope carrying a non-200 business code (Go does this a lot).
pub fn ok_code(code: i32, data: Value) -> Response {
    Json(body(code, data)).into_response()
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: i32,
    pub data: Value,
}

impl ApiError {
    pub fn new(status: StatusCode, code: i32, data: Value) -> Self {
        Self { status, code, data }
    }

    pub fn bad(code: i32, data: Value) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, data)
    }

    pub fn internal(code: i32, data: Value) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, code, data)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", message(self.code), self.code)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // Handlers pass the Go-style `err.Error()` string as `data`; the Go
        // service puts that text in `message` and leaves `data` null. Keep the
        // wire shape identical while leaving structured payloads untouched.
        let (message, data) = match self.data {
            Value::String(text) if self.status != StatusCode::OK => (text, Value::Null),
            other => (message(self.code).to_string(), other),
        };
        (
            self.status,
            Json(json!({"success": self.code, "message": message, "data": data})),
        )
            .into_response()
    }
}
