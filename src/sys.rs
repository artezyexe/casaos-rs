//! Host/system information helpers built on `sysinfo`, `/proc` and `systemctl`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, UdpSocket};

use serde_json::{json, Value};
use sysinfo::{Components, System};

pub fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        "x86" => "386",
        "arm" => "arm",
        other => other,
    }
}

/// `GetDeviceTree` from the Go service reads the SBC model; we read the
/// device-tree directly and fall back to DMI/product name.
pub fn device_model() -> String {
    for path in [
        "/proc/device-tree/model",
        "/sys/firmware/devicetree/base/model",
    ] {
        if let Ok(raw) = std::fs::read(path) {
            let text = String::from_utf8_lossy(&raw)
                .trim_end_matches('\0')
                .trim()
                .to_string();
            if !text.is_empty() {
                return text;
            }
        }
    }
    for path in [
        "/sys/class/dmi/id/product_name",
        "/sys/class/dmi/id/sys_vendor",
    ] {
        if let Ok(text) = std::fs::read_to_string(path) {
            let text = text.trim().to_string();
            if !text.is_empty() {
                return text;
            }
        }
    }
    "unknown".to_string()
}

pub fn cpu_model_name(sys: &System) -> String {
    sys.cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .unwrap_or_default()
}

pub fn cpu_vendor_class(sys: &System) -> &'static str {
    let name = cpu_model_name(sys).to_ascii_lowercase();
    if name.contains("intel") {
        "intel"
    } else if name.contains("amd") {
        "amd"
    } else {
        "arm"
    }
}

pub fn cpu_temperature(components: &Components) -> i32 {
    let mut best: Option<f32> = None;
    for component in components.iter() {
        let temp = component.temperature();
        if temp.is_finite() && temp > -50.0 && temp < 200.0 {
            best = Some(best.map_or(temp, |b| b.max(temp)));
        }
    }
    best.unwrap_or(0.0).round() as i32
}

pub fn mem_info(sys: &System) -> Value {
    let total = sys.total_memory();
    let available = sys.available_memory();
    let used = sys.used_memory();
    let free = sys.free_memory();
    let pct = if total > 0 {
        ((used as f64 / total as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    json!({
        "total": total,
        "available": available,
        "used": used,
        "free": free,
        "usedPercent": pct,
    })
}

pub struct NetCounter {
    pub name: String,
    pub bytes_sent: u64,
    pub bytes_recv: u64,
    pub packets_sent: u64,
    pub packets_recv: u64,
    pub errin: u64,
    pub errout: u64,
    pub dropin: u64,
    pub dropout: u64,
    pub fifoin: u64,
    pub fifoout: u64,
}

pub fn net_counters() -> Vec<NetCounter> {
    let Ok(content) = std::fs::read_to_string("/proc/net/dev") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in content.lines().skip(2) {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.len() < 16 {
            continue;
        }
        let parse = |i: usize| fields[i].parse::<u64>().unwrap_or(0);
        out.push(NetCounter {
            name: name.trim().to_string(),
            bytes_recv: parse(0),
            packets_recv: parse(1),
            errin: parse(2),
            dropin: parse(3),
            fifoin: parse(4),
            bytes_sent: parse(8),
            packets_sent: parse(9),
            errout: parse(10),
            dropout: parse(11),
            fifoout: parse(12),
        });
    }
    out
}

/// Physical-ish interfaces: skip loopback, bridges, container and VPN links.
pub fn physical_interfaces() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        let virtual_prefixes = [
            "lo",
            "docker",
            "veth",
            "br-",
            "virbr",
            "tun",
            "tap",
            "zt",
            "tailscale",
            "wg",
            "dummy",
            "bond",
            "sit",
            "ip6tnl",
        ];
        if virtual_prefixes.iter().any(|p| lower.starts_with(p)) {
            continue;
        }
        // Interfaces with a `device` symlink are backed by real hardware.
        if entry.path().join("device").exists() {
            out.push(name);
        }
    }
    if out.is_empty() {
        // Fall back to every non-loopback interface (VMs, containers).
        if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name != "lo" {
                    out.push(name);
                }
            }
        }
    }
    out.sort();
    out
}

pub fn net_state(name: &str) -> String {
    std::fs::read_to_string(format!("/sys/class/net/{name}/operstate"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn net_stats_json() -> Vec<Value> {
    let physical = physical_interfaces();
    let now = chrono::Utc::now().timestamp();
    net_counters()
        .into_iter()
        .filter(|n| physical.is_empty() || physical.contains(&n.name))
        .map(|n| {
            json!({
                "name": n.name,
                "bytesSent": n.bytes_sent,
                "bytesRecv": n.bytes_recv,
                "packetsSent": n.packets_sent,
                "packetsRecv": n.packets_recv,
                "errin": n.errin,
                "errout": n.errout,
                "dropin": n.dropin,
                "dropout": n.dropout,
                "fifoin": n.fifoin,
                "fifoout": n.fifoout,
                "state": net_state(&n.name),
                "time": now,
            })
        })
        .collect()
}

pub fn disk_usage(path: &str) -> Value {
    let c_path = match std::ffi::CString::new(path) {
        Ok(p) => p,
        Err(_) => return json!({}),
    };
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return json!({});
    }
    let frsize = stat.f_frsize as u64;
    let total = stat.f_blocks as u64 * frsize;
    let free = stat.f_bfree as u64 * frsize;
    let used = (stat.f_blocks as u64).saturating_sub(stat.f_bfree as u64) * frsize;
    let inodes_total = stat.f_files as u64;
    let inodes_free = stat.f_ffree as u64;
    let inodes_used = inodes_total.saturating_sub(inodes_free);
    let pct = if used + free > 0 {
        ((used as f64 / (used + free) as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let inode_pct = if inodes_total > 0 {
        ((inodes_used as f64 / inodes_total as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    json!({
        "path": path,
        "fstype": "",
        "total": total,
        "free": free,
        "used": used,
        "usedPercent": pct,
        "inodesTotal": inodes_total,
        "inodesUsed": inodes_used,
        "inodesFree": inodes_free,
        "inodesUsedPercent": inode_pct,
    })
}

pub fn host_os() -> String {
    System::name().unwrap_or_else(|| std::env::consts::OS.to_string())
}

pub fn hostname() -> String {
    System::host_name().unwrap_or_else(|| "casaos".to_string())
}

pub fn sys_info_lines() -> Vec<String> {
    let mut out = Vec::new();
    out.push(format!(
        "OS: {} {}",
        host_os(),
        System::os_version().unwrap_or_default()
    ));
    out.push(format!(
        "Kernel: {}",
        System::kernel_version().unwrap_or_default()
    ));
    out.push(format!("Hostname: {}", hostname()));
    out.push(format!("Arch: {}", arch()));
    out.push(format!("Model: {}", device_model()));
    out.push(format!("Uptime: {}h", System::uptime() / 3600));
    if let Ok(release) = std::fs::read_to_string("/etc/os-release") {
        for line in release.lines() {
            if line.starts_with("PRETTY_NAME=") || line.starts_with("VERSION=") {
                out.push(line.replace('"', ""));
            }
        }
    }
    let release = read_os_release();
    if let Some(name) = release.get("PRETTY_NAME") {
        out.push(format!("Pretty: {name}"));
    }
    out
}

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(0)
}

pub fn port_available(port: u16, kind: &str) -> bool {
    if kind.eq_ignore_ascii_case("udp") {
        UdpSocket::bind(("0.0.0.0", port)).is_ok()
    } else {
        TcpListener::bind(("0.0.0.0", port)).is_ok()
    }
}

fn hex_port(entry: &str) -> Option<u16> {
    let addr = entry.split_whitespace().nth(1)?;
    let port = addr.rsplit(':').next()?;
    u16::from_str_radix(port, 16).ok()
}

/// TCP/UDP ports currently listening, from `/proc/net/*`.
pub fn ports_in_use() -> (Vec<u16>, Vec<u16>) {
    let read = |path: &str| -> Vec<u16> {
        let mut out = Vec::new();
        if let Ok(file) = std::fs::File::open(path) {
            for line in BufReader::new(file).lines().skip(1).flatten() {
                if let Some(port) = hex_port(&line) {
                    out.push(port);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    };
    let mut tcp = read("/proc/net/tcp");
    tcp.extend(read("/proc/net/tcp6"));
    tcp.sort_unstable();
    tcp.dedup();
    let mut udp = read("/proc/net/udp");
    udp.extend(read("/proc/net/udp6"));
    udp.sort_unstable();
    udp.dedup();
    (tcp, udp)
}

/// `systemctl list-units --type=service 'casaos*' --plain --no-legend`
pub fn casaos_services() -> (Vec<String>, Vec<String>) {
    let mut running = Vec::new();
    let mut stopped = Vec::new();
    let output = std::process::Command::new("systemctl")
        .args([
            "list-units",
            "--type=service",
            "--all",
            "--plain",
            "--no-legend",
            "casaos*",
        ])
        .output();
    if let Ok(output) = output {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let mut fields = line.split_whitespace();
            let Some(unit) = fields.next() else { continue };
            let active = fields.next().unwrap_or("");
            if active == "active" {
                running.push(unit.to_string());
            } else {
                stopped.push(unit.to_string());
            }
        }
    }
    (running, stopped)
}

pub fn read_os_release() -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(content) = std::fs::read_to_string("/etc/os-release") {
        for line in content.lines() {
            if let Some((k, v)) = line.split_once('=') {
                map.insert(k.to_string(), v.trim_matches('"').to_string());
            }
        }
    }
    map
}
