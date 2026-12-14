//! Configuration handling.
//! Reads the same INI file as CasaOS (`/etc/casaos/casaos.conf`) and falls back
//! to the stock defaults when a key or the file itself is missing.

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result};
use configparser::ini::Ini;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct Config {
    pub path: PathBuf,
    pub db_path: PathBuf,
    pub log_path: PathBuf,
    pub log_save_name: String,
    pub log_file_ext: String,
    pub runtime_path: PathBuf,
    pub user_data_path: PathBuf,
    /// Kept for compatibility with the stock `casaos.conf`; the shell helpers
    /// are replaced by systemd units in this port.
    #[allow(dead_code)]
    pub shell_path: PathBuf,
    pub listen: SocketAddr,
    /// Only meaningful behind the CasaOS gateway; reported for parity.
    #[allow(dead_code)]
    pub http_port: String,
    pub auth_enabled: bool,
    pub api_token: String,
    pub public_key: PathBuf,
    pub samba_conf: PathBuf,
    pub samba_main_conf: PathBuf,
    pub samba_service: String,
    pub tmp_dir: PathBuf,
    pub allow_power_actions: bool,
    pub zerotier_url: String,
    pub zerotier_token_file: PathBuf,
    pub rclone_config: PathBuf,
    #[allow(dead_code)]
    pub server_api: String,
}

fn lookup(ini: &Ini, section: &str, key: &str) -> Option<String> {
    for (s, kv) in ini.get_map_ref() {
        if s.eq_ignore_ascii_case(section) {
            for (k, v) in kv {
                if k.eq_ignore_ascii_case(key) {
                    return v.as_ref().map(|v| v.trim().to_string());
                }
            }
        }
    }
    None
}

fn get(ini: &Ini, section: &str, key: &str, default: &str) -> String {
    lookup(ini, section, key)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn get_bool(ini: &Ini, section: &str, key: &str, default: bool) -> bool {
    match lookup(ini, section, key) {
        Some(v) => matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"),
        None => default,
    }
}

impl Config {
    pub fn load(explicit: Option<PathBuf>) -> Result<Self> {
        let path = explicit
            .or_else(|| std::env::var("CASAOS_CONFIG_PATH").ok().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/etc/casaos/casaos.conf"));

        let mut ini = Ini::new();
        if path.exists() {
            ini.load(path.to_string_lossy().to_string())
                .map_err(|e| anyhow::anyhow!("cannot parse {}: {e}", path.display()))?;
        }

        let db_path = PathBuf::from(get(&ini, "app", "DBPath", "/var/lib/casaos"));
        let runtime_path = PathBuf::from(get(&ini, "app", "RuntimeRootPath", "/var/run/casaos"));
        let listen_raw = std::env::var("CASAOS_LISTEN")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| get(&ini, "server", "Listen", "127.0.0.1:8080"));
        let listen: SocketAddr = listen_raw
            .parse()
            .with_context(|| format!("invalid server.Listen value: {listen_raw}"))?;

        Ok(Self {
            path,
            db_path,
            log_path: PathBuf::from(get(&ini, "app", "LogPath", "/var/log/casaos")),
            log_save_name: get(&ini, "app", "LogSaveName", "log"),
            log_file_ext: get(&ini, "app", "LogFileExt", "log"),
            runtime_path,
            user_data_path: PathBuf::from(get(&ini, "app", "UserDataPath", "/var/lib/casaos/conf")),
            shell_path: PathBuf::from(get(&ini, "app", "ShellPath", "/usr/share/casaos/shell")),
            listen,
            http_port: get(&ini, "server", "HttpPort", ""),
            auth_enabled: get_bool(&ini, "auth", "Enabled", true),
            api_token: get(&ini, "auth", "ApiToken", ""),
            public_key: PathBuf::from(get(
                &ini,
                "auth",
                "PublicKey",
                "/var/run/casaos/publickey.pem",
            )),
            samba_conf: PathBuf::from(get(&ini, "samba", "CasaConf", "/etc/samba/smb.casa.conf")),
            samba_main_conf: PathBuf::from(get(&ini, "samba", "MainConf", "/etc/samba/smb.conf")),
            samba_service: get(&ini, "samba", "Service", "smbd"),
            tmp_dir: PathBuf::from(get(&ini, "app", "TmpPath", "/var/tmp/casaos-rs")),
            allow_power_actions: get_bool(&ini, "system", "AllowPowerActions", false),
            zerotier_url: get(&ini, "zerotier", "Url", "http://127.0.0.1:9993"),
            zerotier_token_file: PathBuf::from(get(
                &ini,
                "zerotier",
                "TokenFile",
                "/var/lib/zerotier-one/authtoken.secret",
            )),
            rclone_config: PathBuf::from(get(
                &ini,
                "storage",
                "RcloneConfig",
                "/root/.config/rclone/rclone.conf",
            )),
            server_api: get(&ini, "server", "ServerApi", ""),
        })
    }

    pub fn log_file(&self) -> PathBuf {
        self.log_path
            .join(format!("{}.{}", self.log_save_name, self.log_file_ext))
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            &self.db_path,
            &self.log_path,
            &self.runtime_path,
            &self.user_data_path,
            &self.tmp_dir,
        ] {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        Ok(())
    }

    pub fn db_file(&self) -> PathBuf {
        self.db_path.join("db")
    }
}

/// Consume short/long CLI flags without pulling in a full arg-parser crate.
pub struct Args {
    pub config: Option<PathBuf>,
    pub db: Option<PathBuf>,
    pub listen: Option<String>,
    pub version: bool,
}

impl Args {
    pub fn parse() -> Result<Self> {
        let mut args = Self {
            config: None,
            db: None,
            listen: None,
            version: false,
        };
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "-c" | "--config" => {
                    args.config = it.next().map(PathBuf::from);
                }
                "--db" => args.db = it.next().map(PathBuf::from),
                "--listen" => args.listen = it.next(),
                "-v" | "--version" => args.version = true,
                "-h" | "--help" => {
                    println!(
                        "casaos-rs {VERSION}\n\nUSAGE:\n    casaos-rs [OPTIONS]\n\nOPTIONS:\n    -c, --config <PATH>   Path to casaos.conf\n        --db <PATH>       Override sqlite database path\n        --listen <ADDR>   Override listen address (e.g. 0.0.0.0:8080)\n    -v, --version         Print version\n    -h, --help            Print help"
                    );
                    std::process::exit(0);
                }
                other => eprintln!("warning: ignoring unknown argument {other}"),
            }
        }
        Ok(args)
    }
}

pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}
