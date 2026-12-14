//! Cloud-storage mounts. CasaOS mounts rclone remotes under `/mnt`; we read
//! the live mount table (instead of rclone's RC socket) and enrich it with the
//! remote type from `rclone.conf`.

use std::io;
use std::path::Path;

use crate::config::Config;
use crate::files::mount_entries;
use crate::models::MountPointOut;

#[derive(Debug, Clone)]
pub struct Remote {
    pub name: String,
    pub kind: String,
}

pub const ICON_DRIVE: &str = "./img/driver/GoogleDrive.svg";
pub const ICON_DROPBOX: &str = "./img/driver/Dropbox.svg";
pub const ICON_ONEDRIVE: &str = "./img/driver/OneDrive.svg";

pub fn read_rclone_conf(path: &Path) -> Vec<Remote> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut current: Option<Remote> = None;
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            if let Some(remote) = current.take() {
                out.push(remote);
            }
            current = Some(Remote {
                name: line[1..line.len() - 1].to_string(),
                kind: String::new(),
            });
        } else if let Some((key, value)) = line.split_once('=') {
            if key.trim() == "type" {
                if let Some(remote) = current.as_mut() {
                    remote.kind = value.trim().to_string();
                }
            }
        }
    }
    if let Some(remote) = current {
        out.push(remote);
    }
    out
}

pub fn icon_for(kind: &str) -> &'static str {
    match kind {
        "drive" => ICON_DRIVE,
        "dropbox" => ICON_DROPBOX,
        "onedrive" => ICON_ONEDRIVE,
        _ => "",
    }
}

pub fn rclone_mounts(cfg: &Config) -> Vec<MountPointOut> {
    let remotes = read_rclone_conf(&cfg.rclone_config);
    mount_entries()
        .into_iter()
        .filter(|m| {
            m.fstype.starts_with("fuse.rclone")
                || (m.mount_point.starts_with("/mnt/") && m.fstype.starts_with("fuse."))
        })
        .map(|m| {
            let remote_name = m.source.split(':').next().unwrap_or(&m.source).to_string();
            let remote = remotes.iter().find(|r| r.name == remote_name);
            MountPointOut {
                mount_point: m.mount_point,
                fs: remote_name.clone(),
                icon: remote
                    .map(|r| icon_for(&r.kind).to_string())
                    .unwrap_or_default(),
                name: remote.map(|r| r.name.clone()).unwrap_or(remote_name),
            }
        })
        .collect()
}

pub fn unmount(mount_point: &str) -> io::Result<()> {
    crate::samba::unmount(mount_point)
}

/// Remove a `[remote]` section from rclone.conf.
pub fn delete_remote(cfg: &Config, name: &str) -> io::Result<()> {
    let Ok(content) = std::fs::read_to_string(&cfg.rclone_config) else {
        return Ok(());
    };
    let mut out = String::new();
    let mut skipping = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let section = &trimmed[1..trimmed.len() - 1];
            skipping = section == name;
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    std::fs::write(&cfg.rclone_config, out)
}
