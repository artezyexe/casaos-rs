#!/usr/bin/env bash
# Install the stock CasaOS web UI and put nginx in front of casaos-rs.
#
#   sudo ./scripts/install-web-ui.sh
#
# The UI release is the official IceWhale build; the nginx site serves it from
# /var/lib/casaos/www and proxies /v1, /v2, /v3 to the Rust service on
# 127.0.0.1:8080. User-service endpoints are shimmed (single implicit "admin"),
# because this port does not include CasaOS-UserService.
set -euo pipefail

UI_VERSION="${UI_VERSION:-v0.4.25}"
UI_URL="https://github.com/IceWhaleTech/CasaOS-UI/releases/download/${UI_VERSION}/linux-all-casaos-${UI_VERSION}.tar.gz"
REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [[ $EUID -ne 0 ]]; then
    echo "run as root" >&2
    exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo ">> downloading CasaOS-UI ${UI_VERSION}"
curl -fsSL "$UI_URL" -o "$tmp/ui.tar.gz"
tar xzf "$tmp/ui.tar.gz" -C "$tmp"

install -d /var/lib/casaos/www
cp -a "$tmp/build/sysroot/var/lib/casaos/www/." /var/lib/casaos/www/
install -Dm644 "$REPO_DIR/config/web-custom.js" /var/lib/casaos/www/js/custom.js
install -Dm644 "$REPO_DIR/config/web-custom.css" /var/lib/casaos/www/css/custom.css
python3 "$REPO_DIR/scripts/patch-web-ui.py" /var/lib/casaos/www
# Bust the cached references from older installs.
sed -i 's#/js/custom.js[^"]*"#/js/custom.js?v=5"#; s#/css/custom.css[^"]*"#/css/custom.css?v=2"#' /var/lib/casaos/www/index.html

echo ">> installing nginx site"
install -Dm644 "$REPO_DIR/config/nginx-upgrade.conf" /etc/nginx/conf.d/casaos-upgrade.conf
install -Dm644 "$REPO_DIR/config/nginx-casaos.conf" /etc/nginx/sites-available/casaos
ln -sf /etc/nginx/sites-available/casaos /etc/nginx/sites-enabled/casaos

nginx -t
systemctl enable --now nginx
systemctl reload nginx

echo ">> done: http://$(hostname -I | awk '{print $1}')/"
echo "   login with any username/password (implicit local admin)"
