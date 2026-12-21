#!/usr/bin/env bash
# Deploy the RifRef web app + rifref-server to a Linux host over SSH.
#
#   ./deploy.sh                 # build the web app locally, upload, restart
#   SKIP_WEB=1 ./deploy.sh      # reuse the existing dist/
#
# Remote layout:
#   /opt/rifref/dist             web app        (replaced on every deploy)
#   /opt/rifref/rifref_server.py server         (replaced on every deploy)
#   /var/lib/rifref/boards/      DATA: shared boards (never touched by deploys)
#   /etc/rifref.env              optional env overrides, never overwritten
# Served on 127.0.0.1:8081, published by Caddy at https://board.64-23-171-79.sslip.io
set -euo pipefail
HOST="${HOST:-root@64.23.171.79}"
PORT="${PORT:-8081}"
DOMAIN="${DOMAIN:-board.64-23-171-79.sslip.io}"
cd "$(dirname "$0")"

if [ -z "${SKIP_WEB:-}" ]; then
  trunk build --release
fi

echo "==> uploading to $HOST"
tar czf - -C dist . \
  | ssh "$HOST" 'rm -rf /opt/rifref/dist.new && mkdir -p /opt/rifref/dist.new && tar xzf - -C /opt/rifref/dist.new'
ssh "$HOST" 'cat > /opt/rifref/rifref_server.py.new' < server/rifref_server.py

ssh "$HOST" PORT="$PORT" DOMAIN="$DOMAIN" bash -s <<'REMOTE'
set -euo pipefail
cd /opt/rifref
mv rifref_server.py.new rifref_server.py
rm -rf dist && mv dist.new dist
mkdir -p /var/lib/rifref/boards
[ -f /etc/rifref.env ] || printf '# Extra settings for rifref-server, e.g. RIFREF_MAX_MB=512\n' > /etc/rifref.env

cat > /etc/systemd/system/rifref.service <<UNIT
[Unit]
Description=RifRef web app and shared board storage
After=network.target

[Service]
Environment=RIFREF_BIND=127.0.0.1:${PORT}
Environment=RIFREF_DIST=/opt/rifref/dist
Environment=RIFREF_DATA=/var/lib/rifref/boards
EnvironmentFile=-/etc/rifref.env
ExecStart=/usr/bin/python3 /opt/rifref/rifref_server.py
Restart=always

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable rifref >/dev/null 2>&1
systemctl restart rifref

# Publish through Caddy (HTTPS) once.
if ! grep -q "^${DOMAIN} " /etc/caddy/Caddyfile; then
  # Put the site before the catch-all ":80" block.
  python3 - "$DOMAIN" "$PORT" <<'PY'
import sys
domain, port = sys.argv[1], sys.argv[2]
path = "/etc/caddy/Caddyfile"
s = open(path).read()
block = f"{domain} {{\n\tencode gzip\n\treverse_proxy 127.0.0.1:{port}\n}}\n\n"
i = s.find("# Anything else")
s = s[:i] + block + s[i:] if i >= 0 else s + "\n" + block
open(path, "w").write(s)
PY
  caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile >/dev/null
  systemctl reload caddy
fi
sleep 1
systemctl --no-pager status rifref | head -8
REMOTE
echo "==> done: https://${DOMAIN}/"
