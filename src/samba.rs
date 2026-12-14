//! Samba server management: share generation, `smbd` status, CIFS mounts.
//!
//! Mirrors `service/shares.go` + `service/connections.go` of the Go service.

use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

use crate::config::Config;
use crate::files;
use crate::models::Share;

const MAIN_CONF: &str = r#"# Copyright (c) 2021-2022 CasaOS Inc. All rights reserved.
#
#
#                          ______     _______
#                        (  __  \   (  ___  )
#                        | (  \  )  | (   ) |
#                        | |   ) |  | |   | |
#                        | |   | |  | |   | |
#                        | |   ) |  | |   | |
#                        | (__/  )  | (___) |
#                        (______/   (_______)
#
#                   _          _______   _________
#                  ( (    /|  (  ___  )  \__   __/
#                  |  \  ( |  | (   ) |     ) (
#                  |   \ | |  | |   | |     | |
#                  | (\\ \) |  | |   | |     | |
#                  | | \   |  | |   | |     | |
#                  | )  \  |  | (___) |     | |
#                  |/    )_)  (_______)     )_(
#
#   _______    _______    ______    _________   _______
#  (       )  (  ___  )  (  __  \   \__   __/  (  ____ \  |\     /|
#  | () () |  | (   ) |  | (  \  )     ) (     | (    \/  ( \   / )
#  | || || |  | |   | |  | |   ) |     | |     | (__       \ (_) /
#  | |(_)| |  | |   | |  | |   | |     | |     |  __)       \   /
#  | |   | |  | |   | |  | |   ) |     | |     | (           ) (
#  | )   ( |  | (___) |  | (__/  )  ___) (___  | )           | |
#  |/     \|  (_______)  (______/   \_______/  |/            \_/
#
#
# IMPORTANT: CasaOS will not provide technical support for any issues
#            caused by unauthorized modification to the configuration.

[global]
## fruit settings
   min protocol = SMB2
   ea support = yes
## vfs objects = fruit streams_xattr
   fruit:metadata = stream
   fruit:model = Macmini
   fruit:veto_appledouble = no
   fruit:posix_rename = yes
   fruit:zero_file_id = yes
   fruit:wipe_intentionally_left_blank_rfork = yes
   fruit:delete_empty_adfiles = yes
   map to guest = bad user
   include=/etc/samba/smb.casa.conf
"#;

pub fn share_conf(shares: &[Share]) -> String {
    let mut out = String::new();
    for share in shares {
        let dir_name = Path::new(&share.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| share.path.clone());
        out.push_str(&format!(
            "\n[{dir_name}]\ncomment = CasaOS share {dir_name}\npublic = Yes\npath = {path}\nbrowseable = Yes\nread only = No\nguest ok = Yes\ncreate mask = 0777\ndirectory mask = 0777\nforce user = root\n\n",
            path = share.path
        ));
    }
    out
}

pub fn restart_smbd(cfg: &Config) -> io::Result<()> {
    Command::new("systemctl")
        .args(["restart", &cfg.samba_service])
        .output()
        .map(|_| ())
}

/// Rebuild `/etc/samba/smb.casa.conf` and restart Samba when it changed.
pub fn write_share_conf(cfg: &Config, shares: &[Share]) -> io::Result<()> {
    let content = share_conf(shares);
    let changed = fs::read_to_string(&cfg.samba_conf)
        .map(|old| old != content)
        .unwrap_or(true);
    if changed {
        if let Some(parent) = cfg.samba_conf.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&cfg.samba_conf, content)?;
        let _ = restart_smbd(cfg);
    }
    Ok(())
}

/// Install or extend the system `smb.conf` so it includes our shares file.
///
/// A missing file gets the full CasaOS template. An existing (distro-managed)
/// file is never rewritten: we append an `include=` line instead, which keeps
/// other Samba services on the host working.
pub fn init_main_conf(cfg: &Config) -> io::Result<()> {
    use std::io::Write;

    let include_line = format!("include={}", cfg.samba_conf.display());
    if !cfg.samba_main_conf.exists() {
        if let Some(parent) = cfg.samba_main_conf.parent() {
            fs::create_dir_all(parent)?;
        }
        let template = MAIN_CONF.replace("include=/etc/samba/smb.casa.conf", &include_line);
        fs::write(&cfg.samba_main_conf, template)?;
        return Ok(());
    }
    let content = fs::read_to_string(&cfg.samba_main_conf).unwrap_or_default();
    if content.contains(&include_line) {
        return Ok(());
    }
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&cfg.samba_main_conf)?;
    writeln!(file, "\n# Added by casaos-rs\n{include_line}")?;
    Ok(())
}

pub fn need_init(cfg: &Config) -> bool {
    let include_line = format!("include={}", cfg.samba_conf.display());
    match fs::read_to_string(&cfg.samba_main_conf) {
        Ok(content) => !content.contains(&include_line),
        Err(_) => true,
    }
}

pub fn is_running(cfg: &Config) -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", &cfg.samba_service])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// List share names on a remote SMB server (`smbclient -L ... -g`).
pub fn remote_shares(
    host: &str,
    port: &str,
    user: &str,
    password: &str,
) -> io::Result<Vec<String>> {
    let target = format!("//{host}");
    let credentials = format!("{user}%{password}");
    let output = Command::new("smbclient")
        .args(["-L", &target, "-p", port, "-U", &credentials, "-g"])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    let mut shares = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(rest) = line.strip_prefix("Disk|") {
            if let Some(name) = rest.split('|').next() {
                if !name.is_empty() {
                    shares.push(name.to_string());
                }
            }
        }
    }
    Ok(shares)
}

pub fn mount_share(
    host: &str,
    share: &str,
    mount_point: &str,
    port: &str,
    user: &str,
    password: &str,
) -> io::Result<()> {
    if files::is_mounted(mount_point) {
        return Ok(());
    }
    fs::create_dir_all(mount_point)?;
    let options = format!(
        "username={user},password={password},port={port},vers=3.0,iocharset=utf8,uid=0,gid=0"
    );
    let output = Command::new("mount")
        .args([
            "-t",
            "cifs",
            &format!("//{host}/{share}"),
            mount_point,
            "-o",
            &options,
        ])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

pub fn unmount(mount_point: &str) -> io::Result<()> {
    let output = Command::new("umount").arg(mount_point).output()?;
    if output.status.success() {
        return Ok(());
    }
    let output = Command::new("umount").args(["-l", mount_point]).output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    }
}
