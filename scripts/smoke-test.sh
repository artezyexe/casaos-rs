#!/usr/bin/env bash
# End-to-end smoke test for casaos-rs.
#
#   cargo build
#   ./scripts/smoke-test.sh
#   BIN=./target/release/casaos-rs ./scripts/smoke-test.sh
#
# Runs the server on a random loopback port against a throwaway directory and
# exercises the file manager, uploads, archives, tasks, Samba shares,
# notifications, SSE and the v2 health endpoints.
set -euo pipefail

BIN=${BIN:-./target/debug/casaos-rs}
ROOT=${ROOT:-$(mktemp -d "${TMPDIR:-/tmp}/casaos-rs-smoke.XXXXXX")}
PORT=${PORT:-$((20000 + RANDOM % 20000))}
BASE="http://127.0.0.1:${PORT}"
DATA="$ROOT/data"
PASS=0
FAIL=0

if [[ ! -x "$BIN" ]]; then
  echo "binary not found: $BIN (run cargo build first)" >&2
  exit 1
fi

mkdir -p "$DATA/sub" "$ROOT/samba" "$ROOT/logs" "$ROOT/run" "$ROOT/conf" "$ROOT/tmp"
cat >"$ROOT/casaos.conf" <<EOF
[app]
DBPath = $ROOT/db
LogPath = $ROOT/logs
RuntimeRootPath = $ROOT/run
UserDataPath = $ROOT/conf
TmpPath = $ROOT/tmp
ShellPath = $ROOT/shell

[server]
Listen = 127.0.0.1:$PORT

[auth]
Enabled = true

[samba]
CasaConf = $ROOT/samba/smb.casa.conf
MainConf = $ROOT/samba/smb.conf
Service = smbd

[storage]
RcloneConfig = $ROOT/rclone.conf

[zerotier]
Url = http://127.0.0.1:1
TokenFile = $ROOT/zt.token
EOF

"$BIN" -c "$ROOT/casaos.conf" >"$ROOT/server.log" 2>&1 &
PID=$!
cleanup() {
  kill "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true
  if [[ "${KEEP:-0}" != "1" ]]; then rm -rf "$ROOT"; fi
}
trap cleanup EXIT

for _ in $(seq 1 100); do
  if curl -fsS "$BASE/ping" >/dev/null 2>&1; then break; fi
  sleep 0.1
done

check() { # name, command...
  local name=$1
  shift
  if "$@" >/dev/null 2>&1; then
    PASS=$((PASS + 1))
    printf '  ok   %s\n' "$name"
  else
    FAIL=$((FAIL + 1))
    printf '  FAIL %s\n' "$name"
  fi
}

jget() { curl -fsS "$BASE$1" | jq -r "$2"; }

echo "== boot"
check "ping" bash -c "[[ \$(curl -fsS '$BASE/ping') == pong ]]"
check "version/current" bash -c "curl -fsS '$BASE/v1/sys/version/current' | grep -q '0.4.11'"
check "version/check" bash -c "curl -fsS '$BASE/v1/sys/version/check' | jq -e '.success == 200'"
check "hardware" bash -c "curl -fsS '$BASE/v1/sys/hardware' | jq -e '.data.arch != null'"
check "utilization" bash -c "curl -fsS '$BASE/v1/sys/utilization' | jq -e '.data.cpu.percent >= 0'"
check "sys/disk" bash -c "curl -fsS '$BASE/v1/sys/disk' | jq -e '.data.total > 0'"
check "sys/entry" bash -c "curl -fsS '$BASE/v1/sys/entry' | jq -e '.success == 200'"
check "port" bash -c "curl -fsS '$BASE/v1/port?type=tcp' | jq -e '.data > 1024'"

echo "== files"
echo "hello world" >"$DATA/hello.txt"
echo "you found me" >"$DATA/.hidden.txt"
printf 'abcdefghij' >"$DATA/sub/big.bin"
check "folder list" bash -c "curl -fsS '$BASE/v1/folder?path=$DATA' | jq -e '.data.total >= 2'"
check "folder shows dotfiles" bash -c "curl -fsS '$BASE/v1/folder?path=$DATA' | jq -e '.data.content[] | select(.name == \".hidden.txt\")'"
check "folder sort" bash -c "curl -fsS '$BASE/v1/folder?path=$DATA&sort=name&order=desc&extract_folder=front' | jq -e '.data.content[0].is_dir == true'"
check "mkdir" bash -c "curl -fsS -X POST '$BASE/v1/folder' -H 'content-type: application/json' -d '{\"path\":\"$DATA/newdir\"}' | jq -e '.success == 200'"
check "mkdir duplicate" bash -c "curl -fsS -X POST '$BASE/v1/folder' -H 'content-type: application/json' -d '{\"path\":\"$DATA/newdir\"}' | jq -e '.success == 20001'"
check "create file" bash -c "curl -fsS -X POST '$BASE/v1/file' -H 'content-type: application/json' -d '{\"path\":\"$DATA/notes.txt\"}' | jq -e '.success == 200'"
check "write content" bash -c "curl -fsS -X PUT '$BASE/v1/file' -H 'content-type: application/json' -d '{\"path\":\"$DATA/notes.txt\",\"content\":\"casaos in rust\"}' | jq -e '.success == 200'"
check "read content" bash -c "[[ \$(curl -fsS '$BASE/v1/file/content?path=$DATA/notes.txt' | jq -r .data) == 'casaos in rust' ]]"
check "rename" bash -c "curl -fsS -X PUT '$BASE/v1/file/name' -H 'content-type: application/json' -d '{\"old_path\":\"$DATA/notes.txt\",\"new_path\":\"$DATA/renamed.txt\"}' | jq -e '.success == 200' && test -f '$DATA/renamed.txt'"
check "folder size" bash -c "curl -fsS '$BASE/v1/folder/size?path=$DATA' | jq -e '.data > 10'"
check "folder count" bash -c "curl -fsS '$BASE/v1/folder/count?path=$DATA' | jq -e '.data >= 3'"
check "download single" bash -c "[[ \$(curl -fsS -o '$ROOT/single.txt' -w '%{http_code}' '$BASE/v1/file?path=$DATA/hello.txt') == 200 ]] && grep -q hello '$ROOT/single.txt'"
check "download range" bash -c "[[ \$(curl -fsS -H 'Range: bytes=0-4' '$BASE/v1/file?path=$DATA/hello.txt') == hello ]]"
check "download zip" bash -c "curl -fsS -o '$ROOT/batch.zip' '$BASE/v1/batch?files=$DATA/hello.txt,$DATA/sub&format=zip' && unzip -l '$ROOT/batch.zip' | grep -q hello.txt"
check "download tar.gz" bash -c "curl -fsS -o '$ROOT/batch.tar.gz' '$BASE/v1/batch?files=$DATA/hello.txt,$DATA/sub&format=targz' && tar tzf '$ROOT/batch.tar.gz' | grep -q hello.txt"

echo "== image"
python3 - "$ROOT/pic.png" <<'PY'
import struct, sys, zlib


def chunk(kind, data):
    body = struct.pack(">I", len(data)) + kind + data
    return body + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)


w = h = 2
raw = b"".join(b"\x00" + bytes([220, 40, 40, 255]) * w for _ in range(h))
png = (
    b"\x89PNG\r\n\x1a\n"
    + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    + chunk(b"IDAT", zlib.compress(raw))
    + chunk(b"IEND", b"")
)
open(sys.argv[1], "wb").write(png)
PY
check "image original" bash -c "[[ \$(curl -fsS -o '$ROOT/orig.png' -w '%{http_code}' '$BASE/v1/image?path=$ROOT/pic.png') == 200 ]]"
check "image thumbnail" bash -c "curl -fsS -o '$ROOT/thumb.png' '$BASE/v1/image?path=$ROOT/pic.png&type=thumbnail' && head -c 4 '$ROOT/thumb.png' | grep -q PNG"

echo "== upload"
printf 'chunked-upload-content' >"$ROOT/upload.bin"
check "upload single" bash -c "curl -fsS -X POST '$BASE/v1/file/upload' -F 'file=@$ROOT/upload.bin' -F 'path=$DATA' -F 'filename=upload.bin' | jq -e '.success == 200' && cmp -s '$ROOT/upload.bin' '$DATA/upload.bin'"
split -b 8 -d "$ROOT/upload.bin" "$ROOT/chunk-"
TOTAL=$(ls "$ROOT"/chunk-* | wc -l)
I=1
for CHUNK in "$ROOT"/chunk-*; do
  check "upload chunk $I/$TOTAL" bash -c "curl -fsS -X POST '$BASE/v1/file/upload' -F 'file=@$CHUNK' -F 'path=$DATA' -F 'filename=chunked.bin' -F 'relativePath=chunked.bin' -F 'totalChunks=$TOTAL' -F 'chunkNumber=$I' | jq -e '.success == 200'"
  I=$((I + 1))
done
check "chunked reassembly" cmp -s "$ROOT/upload.bin" "$DATA/chunked.bin"
check "upload probe 409" bash -c "[[ \$(curl -s -o /dev/null -w '%{http_code}' '$BASE/v1/file/upload?path=$DATA&relativePath=upload.bin&filename=upload.bin&totalChunks=1&chunkNumber=1') == 409 ]]"

echo "== tasks"
check "copy task" bash -c "curl -fsS -X POST '$BASE/v1/batch/task' -H 'content-type: application/json' -d '{\"type\":\"copy\",\"item\":[{\"from\":\"$DATA/hello.txt\"}],\"to\":\"$DATA/newdir\",\"style\":\"skip\"}' | jq -e '.success == 200'"
sleep 1
check "copy result" test -f "$DATA/newdir/hello.txt"
check "tasks list" bash -c "curl -fsS '$BASE/v1/batch/tasks' | jq -e '.data | length >= 1'"
check "compress task" bash -c "curl -fsS -X POST '$BASE/v1/batch/task' -H 'content-type: application/json' -d '{\"type\":\"compress\",\"item\":[{\"from\":\"$DATA/sub\"}],\"to\":\"$DATA/archive.zip\",\"style\":\"\"}' | jq -e '.success == 200'"
sleep 1
check "compress result" test -f "$DATA/archive.zip"
check "extract task" bash -c "curl -fsS -X POST '$BASE/v1/batch/task' -H 'content-type: application/json' -d '{\"type\":\"extract\",\"item\":[{\"from\":\"$DATA/archive.zip\"}],\"to\":\"$DATA/unpacked\",\"style\":\"\"}' | jq -e '.success == 200'"
sleep 1
check "extract result" test -f "$DATA/unpacked/sub/big.bin"

echo "== samba"
check "samba status" bash -c "curl -sS '$BASE/v1/samba/shares/status' | jq -e '.success != null'"
check "share create" bash -c "curl -fsS -X POST '$BASE/v1/samba/shares' -H 'content-type: application/json' -d '[{\"path\":\"$DATA\",\"anonymous\":true}]' | jq -e '.success == 200'"
check "share listed" bash -c "curl -fsS '$BASE/v1/samba/shares' | jq -e '.data[0].path == \"$DATA\"'"
check "smb.casa.conf" grep -q "$DATA" "$ROOT/samba/smb.casa.conf"
SHARE_ID=$(jget /v1/samba/shares '.data[0].id')
check "share delete" bash -c "curl -fsS -X DELETE '$BASE/v1/samba/shares/$SHARE_ID' | jq -e '.success == 200'"

echo "== notifications"
check "notify post" bash -c "curl -fsS -X POST '$BASE/v1/notify/test' -H 'content-type: application/json' -d '{\"title\":\"hello\"}' | jq -e '.success == 200'"
check "notify list" bash -c "curl -fsS '$BASE/v1/notify' | jq -e '.data | length >= 1'"
check "system_status" bash -c "curl -fsS -X POST '$BASE/v1/notify/system_status' -H 'content-type: application/json' -d '{\"example\":{\"value\":1}}' | jq -e '.success == 200'"
check "utilization merged" bash -c "curl -fsS '$BASE/v1/sys/utilization' | jq -e '.data.example.value == 1'"
NOTIFY_ID=$(jget /v1/notify '.data[0].custom_id')
check "notify read" bash -c "curl -fsS -X PUT '$BASE/v1/notify/read/$NOTIFY_ID' | jq -e '.success == 200'"
check "sse event" bash -c "
  (curl -fsS -N '$BASE/v1/notify/stream' >'$ROOT/sse.txt' & echo \$! >'$ROOT/sse.pid')
  sleep 0.5
  curl -fsS -X POST '$BASE/v1/notify/broadcast' -H 'content-type: application/json' -d '{}' >/dev/null
  sleep 0.7
  kill \$(cat '$ROOT/sse.pid') 2>/dev/null || true
  grep -q broadcast '$ROOT/sse.txt'"

echo "== v2 + cloud"
check "health services" bash -c "curl -fsS '$BASE/v2/health/services' | jq -e '.data.running != null'"
check "health ports" bash -c "curl -fsS '$BASE/v2/health/ports' | jq -e '.data.tcp != null'"
check "health logs" bash -c "curl -fsS -o '$ROOT/logs.zip' '$BASE/v2/health/logs' && unzip -l '$ROOT/logs.zip' | grep -q log"
check "cloud list" bash -c "curl -fsS '$BASE/v1/cloud' | jq -e '.success == 200'"
check "drivers" bash -c "curl -fsS '$BASE/v1/driver' | jq -e '.data | length == 3'"

echo "== cleanup"
check "delete file" bash -c "curl -fsS -X DELETE '$BASE/v1/batch' -H 'content-type: application/json' -d '[\"$DATA/upload.bin\"]' | jq -e '.success == 200'"
check "file gone" bash -c "test ! -f '$DATA/upload.bin'"
check "stop endpoint" bash -c "curl -fsS -X POST '$BASE/v1/sys/stop' | jq -e '.success == 200'"
sleep 1
check "server stopped" bash -c "! curl -fsS --max-time 1 '$BASE/ping'"

echo
echo "passed: $PASS  failed: $FAIL  (log: $ROOT/server.log)"
if [[ $FAIL -gt 0 ]]; then
  echo "--- server log tail ---"
  tail -40 "$ROOT/server.log"
  exit 1
fi
