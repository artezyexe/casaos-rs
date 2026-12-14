//! `/v1/cloud`, `/v1/driver` handlers.

use axum::{
    extract::State,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::error::*;
use crate::models::DriveInfo;
use crate::state::AppState;
use crate::storage;

pub async fn list_storages(State(state): State<AppState>) -> Response {
    ok(json!(storage::rclone_mounts(&state.cfg)))
}

pub async fn unmount(State(state): State<AppState>, Json(body): Json<Value>) -> Response {
    let mount_point = body
        .get("mount_point")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if mount_point.is_empty() {
        return ApiError::bad(CLIENT_ERROR, json!("mount_point is empty")).into_response();
    }
    if let Err(err) = storage::unmount(&mount_point) {
        return ApiError::internal(SERVICE_ERROR, json!(err.to_string())).into_response();
    }
    let remote = mount_point.replace("/mnt/", "");
    let _ = storage::delete_remote(&state.cfg, &remote);
    ok(json!("success"))
}

fn google_auth_url() -> String {
    let client_id = std::env::var("GOOGLE_DRIVE_CLIENT_ID").unwrap_or_default();
    format!(
        "https://accounts.google.com/o/oauth2/auth/oauthchooseaccount?response_type=code&client_id={client_id}&redirect_uri=https%3A%2F%2Fcloudoauth.files.casaos.app&scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fdrive&access_type=offline&approval_prompt=force&state=${{HOST}}%2Fv1%2Frecover%2FGoogleDrive&service=lso&o2v=1&flowName=GeneralOAuthFlow"
    )
}

fn dropbox_auth_url() -> String {
    let app_key = std::env::var("DROPBOX_APP_KEY").unwrap_or_default();
    format!(
        "https://www.dropbox.com/oauth2/authorize?client_id={app_key}&redirect_uri=https://cloudoauth.files.casaos.app&response_type=code&token_access_type=offline&state=${{HOST}}%2Fv1%2Frecover%2FDropbox&&force_reapprove=true&force_reauthentication=true"
    )
}

fn onedrive_auth_url() -> String {
    let client_id = std::env::var("ONEDRIVE_CLIENT_ID").unwrap_or_default();
    format!(
        "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?client_id={client_id}&response_type=code&redirect_uri=https%3A%2F%2Fcloudoauth.files.casaos.app&scope=offline_access+files.readwrite.all&state=${{HOST}}%2Fv1%2Frecover%2FOnedrive"
    )
}

pub async fn drivers() -> Response {
    ok(json!([
        DriveInfo {
            name: "Google Drive".to_string(),
            icon: storage::ICON_DRIVE.to_string(),
            auth_url: google_auth_url(),
        },
        DriveInfo {
            name: "Dropbox".to_string(),
            icon: storage::ICON_DROPBOX.to_string(),
            auth_url: dropbox_auth_url(),
        },
        DriveInfo {
            name: "OneDrive".to_string(),
            icon: storage::ICON_ONEDRIVE.to_string(),
            auth_url: onedrive_auth_url(),
        },
    ]))
}
