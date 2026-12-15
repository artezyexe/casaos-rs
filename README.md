# CasaOS-RS

A Rust reimplementation of the **CasaOS core service** — the Go daemon from
[`IceWhaleTech/CasaOS`](https://github.com/icewhaletech/casaos) that powers the
file manager, system dashboard, Samba shares, storage mounts and notifications
of a CasaOS box.

The HTTP surface is kept compatible with the original `/v1` API (same paths,
same `{success, message, data}` envelope, same numeric error codes), so the
stock CasaOS web UI and existing API clients can talk to it without changes.
The service is **standalone**: it does not need `casaos-gateway` or
`casaos-message-bus`, and it reuses an existing CasaOS SQLite database and
`casaos.conf` as-is.

> Independent reimplementation, not affiliated with IceWhale. Upstream is
> Apache-2.0; this port keeps the same license.

---

## Status

| Area | Endpoints | State |
|---|---|---|
| System info | `/v1/sys/version*`, `/v1/sys/hardware`, `/v1/sys/utilization`, `/v1/sys/logs`, `/v1/sys/debug`, `/v1/sys/entry`, `/v1/sys/proxy`, `/v1/sys/stop`, `/v1/sys/state/:state`, `/v1/port*` | ✅ working |
| File manager | `/v1/folder*`, `/v1/file*`, `/v1/batch*`, `/v1/image` | ✅ working |
| Uploads | `/v1/file/upload` (multipart, chunked/resumable, `.temp` layout) | ✅ working |
| Archive | download `zip` / `tar` / `tar.gz`, compress & extract tasks | ✅ working |
| Samba server | `/v1/samba/shares*` + `smb.casa.conf` generation | ✅ working |
| Samba client | `/v1/samba/connections*` (smbclient + CIFS mounts) | ✅ working |
| Storage | `/v1/cloud`, `/v1/driver` | ✅ working |
| Notifications | `/v1/notify/*` (+ SSE stream) | ✅ working |
| ZeroTier | `/v1/zt/*` proxy to `zerotier-one` | ✅ working |
| Health v2 | `/v2/health/services`, `/v2/health/ports`, `/v2/health/logs` | ✅ working |
| Cloud OAuth drivers | Google Drive / Dropbox / OneDrive login + virtual FS | ❌ not ported |
| Web SSH terminal | `/v1/sys/wsssh`, `/v1/sys/ssh-login` | ❌ not ported |
| socket.io | hardware broadcast every 5 s | ❌ replaced by SSE/WS |
| Peer file transfer | `/v1/file/ws`, `/v1/file/peers` | ⚠️ peers list only |
| Self-update | `/v1/sys/update` | ❌ returns 501 |

Cloud drives can still be used: configure them in `rclone` and mount them under
`/mnt`. They then show up in `GET /v1/cloud` and in the file manager like any
other mount.

---

## Build

Requires Rust ≥ 1.75 (tested with 1.100) and a Linux host (x86_64 or arm64).

```bash
cargo build --release
```

The binary is `target/release/casaos-rs` (~15 MB, static SQLite bundled).

### Install as a systemd service

```bash
sudo install -m 0755 target/release/casaos-rs /usr/local/bin/casaos-rs
sudo install -Dm 0644 config/casaos.conf.sample /etc/casaos/casaos.conf
sudo install -Dm 0644 casaos-rs.service /etc/systemd/system/casaos-rs.service
sudo systemctl daemon-reload
sudo systemctl enable --now casaos-rs
```

The unit uses `Type=notify`; the binary implements `sd_notify` itself.

### Web UI (stock CasaOS frontend)

This repository is the API service only. To get the familiar dashboard, nginx
can serve the official CasaOS-UI build and proxy `/v1`, `/v2`, `/v3` to the
Rust service:

```bash
sudo ./scripts/install-web-ui.sh
```

Open `http://<host-ip>/`: it goes straight to the dashboard. `config/web-custom.js`
seeds a local session before the Vue app starts, so the stock login, account and
logout screens never appear (the nginx shim is the only user service; clearing
site data re-seeds it on the next load).

Working: dashboard widgets, the **Files** app (browse, upload, download,
rename, archive via the Rust API), settings that use core endpoints.

Hidden because this port has no matching backend: the **App Store** tile and
the custom-install plus button (`casaos-app-management` is not ported),
**Merge Storages** (no storage-merge service), **Terminal & Logs** / web SSH,
and the account/logout entry. Also not working: message-bus / socket.io live
events and cloud OAuth.

The installer also:

- applies `config/web-custom.css`, a translucent glass theme for the dashboard;
- injects `config/web-custom.js`, which seeds the implicit local session and
  hides the App Store, add-app, merge-storage, terminal/logs and account/logout
  entries that have no backend here;
- patches the UI bundle with `scripts/patch-web-ui.py` so dotfiles are listed;
- fills `sys_disk` in `/v1/sys/utilization`, which the Storage widget reads
  (the core also exposes `/v1/sys/disk` with the same `df` numbers).

> Port 80 is then open on the LAN without authentication, same trust model as a
> stock CasaOS box. Do not expose it to the internet without a reverse proxy
> with auth and TLS.

### Run standalone

```bash
cargo run --release -- --listen 127.0.0.1:8080 --config ./config/casaos.conf
curl -s http://127.0.0.1:8080/ping          # pong
curl -s http://127.0.0.1:8080/v1/sys/utilization | jq
```

Flags:

| Flag | Meaning |
|---|---|
| `-c, --config <PATH>` | INI file (default `/etc/casaos/casaos.conf`, env `CASAOS_CONFIG_PATH`) |
| `--db <PATH>` | Override SQLite file (default `<DBPath>/db`) |
| `--listen <ADDR>` | Override `[server] Listen` (env `CASAOS_LISTEN`) |
| `-v, --version` | Print version |

---

## Configuration

The same INI file as CasaOS, with a few extra keys (see
`config/casaos.conf.sample`):

```ini
[app]
DBPath     = /var/lib/casaos
LogPath    = /var/log/casaos/
RuntimeRootPath = /var/run/casaos
TmpPath    = /var/tmp/casaos-rs

[server]
Listen     = 127.0.0.1:8080
HttpPort   =

[auth]
Enabled    = true
ApiToken   =            ; optional static bearer token for non-loopback clients
PublicKey  = /var/run/casaos/publickey.pem

[samba]
CasaConf   = /etc/samba/smb.casa.conf
MainConf   = /etc/samba/smb.conf
Service    = smbd

[system]
AllowPowerActions = false
```

Defaults follow upstream (`/var/lib/casaos`, `/var/log/casaos`, ...), so an
existing installation keeps its database, config and logs.

### Authentication

* Requests from loopback are trusted, exactly like the Go `Skipper`.
* Other clients must send a CasaOS gateway JWT (`Authorization: Bearer …`,
  ES256 verified against `PublicKey`) **or** the static `ApiToken`.
* Set `[auth] Enabled = false` only on a trusted, isolated network.

### Security notes

* This is an admin API by design: paths are absolute and not jailed to a root,
  same as upstream. Never expose it directly to the internet.
* Power actions (`shutdown`/`reboot`) are refused unless
  `[system] AllowPowerActions = true`.
* SMB passwords are stored in SQLite in plaintext, matching the upstream schema.
  Protect the database file accordingly.
* Mounting CIFS shares and editing `/etc/samba` require root.

---

## API

Everything upstream exposes under `/v1` plus `/v2/health/*` is listed below.
Responses use the original envelope:

```json
{"success": 200, "message": "ok", "data": { }}
```

Handlers keep the upstream business codes in `success` (e.g. `20001` folder
exists, `60001` missing file, `60006` mounted directory). Successful calls and
"handled" business results answer HTTP 200; thrown API errors use the matching
4xx/5xx status with the same JSON envelope.

### System

| Method | Path |
|---|---|
| GET | `/ping` |
| GET | `/v1/sys/version/check` · `/v1/sys/version` · `/v1/sys/version/current` |
| GET | `/v1/sys/hardware` (device tree model + arch) |
| GET | `/v1/sys/utilization` (cpu/mem/net/temperature, plus `/v1/notify/system_status` fields) |
| GET | `/v1/sys/logs?line=100` |
| GET | `/v1/sys/debug` |
| GET | `/v1/sys/entry` |
| GET | `/v1/sys/proxy?url=…` |
| PUT | `/v1/sys/state/off` · `/v1/sys/state/restart` |
| POST | `/v1/sys/stop` (graceful shutdown) |
| GET | `/v1/port?type=tcp` · `/v1/port/state/:port?type=tcp` |

### Files

| Method | Path | Notes |
|---|---|---|
| GET | `/v1/folder?path=&index=&size=&sort=&order=&extract_folder=` | directory listing |
| POST | `/v1/folder` `{"path": "…"}` | mkdir -p |
| GET | `/v1/folder/size?path=…` · `/v1/folder/count?path=…` | |
| PUT | `/v1/folder/name` · `/v1/file/name` `{"old_path","new_path"}` | rename |
| GET | `/v1/file?path=…` | download, supports Range |
| POST | `/v1/file` `{"path": "…"}` | create empty file |
| PUT | `/v1/file` `{"path","content"}` | write text |
| GET | `/v1/file/content?path=…` | read text |
| GET | `/v1/batch?files=a,b&format=zip\|tar\|targz` | download archive |
| DELETE | `/v1/batch` `["/a","/b"]` | delete |
| POST | `/v1/batch/task` `{"type":"copy\|move\|compress\|extract","item":[{"from"}],"to","style"}` | background task |
| DELETE | `/v1/batch/:id/task` | cancel (`0` = all) |
| GET | `/v1/image?path=…&type=thumbnail\|original` | PNG thumbnail / original |
| POST | `/v1/file/upload` | multipart, `relativePath`, `filename`, `totalChunks`, `chunkNumber` |
| GET | `/v1/file/upload` | resumable-upload probe (204 / 200 / 409) |

### Samba

| Method | Path |
|---|---|
| GET / POST | `/v1/samba/shares` |
| DELETE | `/v1/samba/shares/:id` |
| GET | `/v1/samba/shares/status` |
| GET / POST | `/v1/samba/connections` |
| DELETE | `/v1/samba/connections/:id` |

Creating a share regenerates `/etc/samba/smb.casa.conf` and restarts `smbd`.
Connections are validated with `smbclient -L` and mounted with `mount -t cifs`
under `/mnt/<host>/<share>`.

### Storage, notifications, ZeroTier

| Method | Path |
|---|---|
| GET | `/v1/cloud` (rclone mounts under `/mnt`) |
| DELETE | `/v1/cloud` `{"mount_point": "…"}` |
| GET | `/v1/driver` (Google Drive / Dropbox / OneDrive metadata) |
| POST | `/v1/notify/:path` |
| POST | `/v1/notify/system_status` |
| ANY | `/v1/zt/*path` (proxied to `zerotier-one` with `X-ZT1-Auth`) |

### v2 health

| Method | Path |
|---|---|
| GET | `/v2/health/services` → `{"data":{"running":[],"not_running":[]}}` |
| GET | `/v2/health/ports` → `{"data":{"tcp":[],"udp":[]}}` |
| GET | `/v2/health/logs` → zipped `[app] LogPath` directory |

### Extensions beyond upstream

| Method | Path | Purpose |
|---|---|---|
| GET | `/v1/batch/tasks` | current copy/move/compress/extract tasks with progress |
| GET | `/v1/notify` | persisted notification list |
| PUT | `/v1/notify/read/:id` | mark read |
| DELETE | `/v1/notify/:id` | delete a notification |
| GET | `/v1/notify/stream` | Server-Sent Events stream (replaces socket.io) |

`casaos:file:operate` task events, `casaos:notify`-style messages and
`casaos:system:status` are emitted on the SSE stream.

---

## Architecture

```
src/
├── main.rs        bootstrap: config, logging, listener, sd_notify
├── config.rs      INI parsing + defaults
├── state.rs       AppState (db, sysinfo, task queue, broadcast channel)
├── db.rs          SQLite (o_shares, o_connections, o_notify, o_peer_drive)
├── models.rs      wire models (serde)
├── error.rs       error codes + {success,message,data} envelope
├── files.rs       fs primitives: listing, copy/move, zip/tar, thumbnails
├── tasks.rs       background file-operation queue with progress
├── samba.rs       smb.conf generation, smbclient, CIFS mount/unmount
├── storage.rs     rclone mount discovery
├── sys.rs         CPU/mem/net/disk/temperature, ports, systemctl helpers
└── api/
    ├── system.rs  /v1/sys, /v1/port
    ├── files.rs   /v1/file, /v1/folder, /v1/batch, /v1/image
    ├── samba.rs   /v1/samba
    ├── storage.rs /v1/cloud, /v1/driver
    ├── misc.rs    notify, search, ZeroTier, recover
    └── v2.rs      /v2/health
```

Notable crates: `axum` + `tokio` (HTTP), `rusqlite` (bundled SQLite),
`sysinfo` (hardware), `zip`/`tar`/`flate2` (archives), `image` (thumbnails),
`jsonwebtoken` (gateway JWT), `reqwest` (proxy + ZeroTier).

### Upstream mapping

| Go (upstream) | Rust (this port) |
|---|---|
| `main.go` | `main.rs` |
| `pkg/config/config.go` | `config.rs` |
| `pkg/utils/common_err/e.go` | `error.rs` |
| `model/*.go`, `service/model/*.go` | `models.rs` |
| `pkg/sqlite`, `model/o_*.go` | `db.rs` |
| `pkg/utils/file/{file,image,block}.go` | `files.rs` |
| `service/file.go` (in-memory queue) | `tasks.rs` |
| `service/{shares,connections}.go` | `samba.rs` |
| `pkg/utils/httper/drive.go`, rclone glue | `storage.rs` |
| `service/system.go`, `route/v1/system.go` helpers | `sys.rs` |
| `route/v1/*.go` | `api/{system,files,samba,storage,misc}.rs` |
| `route/v2/health.go` | `api/v2.rs` |

---

## Behavioural differences

These are deliberate, documented divergences from the Go service:

* **Fixed listen address** (`127.0.0.1:8080`) instead of a random loopback port,
  since there is no gateway multiplexer to discover it. Override with
  `[server] Listen` or `--listen`. The chosen address is still written to
  `<RuntimeRootPath>/casaos.url`.
* **No remote version check** — `/v1/sys/version/check` never phones home and
  always reports `need_update: false`.
* **`/v1/sys/logs` tails the last N lines** instead of returning the whole file.
* **Directory listing is unsorted by default** (same as upstream); `sort`,
  `order` and `extract_folder` query parameters are supported as an extension.
* **Compress/extract tasks actually run.** Upstream stores `compress`/`extract`
  in the queue but only implements copy/move.
* **`/v1/sys/entry` returns a real JSON array** (upstream concatenates raw
  `entry.json` fragments).
* **Power actions are opt-in** (`AllowPowerActions`), upstream always executes.
* **No socket.io**; the same event names are available over SSE.
* **Samba restarts via `systemctl restart smbd`** instead of the helper script.
* **An existing `/etc/samba/smb.conf` is never overwritten**; the port appends an
  `include=` line for `smb.casa.conf` instead (a missing file gets the full
  CasaOS template).

---

## Testing

```bash
cargo test                 # unit tests (paths, archives, chunk naming)
cargo clippy --all-targets -- -D warnings
./scripts/smoke-test.sh    # boots the server and exercises ~50 endpoints
```

`scripts/smoke-test.sh` starts the binary on a random loopback port with a
throwaway config/database and checks uploads (single + chunked), downloads
(single, range, zip, tar.gz), thumbnails, copy/compress/extract tasks, Samba
shares, notifications, SSE, the v2 health endpoints and graceful shutdown.

Tested on Armbian (aarch64, kernel 6.12) with Rust 1.100.

## Roadmap ideas

* socket.io compatibility layer (drop-in for the stock UI)
* cloud-drive OAuth flow + virtual FS (or rclone RC integration)
* SSH terminal over WebSocket (russh)
* per-user Samba accounts
* Prometheus metrics endpoint

## License

Apache-2.0. See [LICENSE](LICENSE).
