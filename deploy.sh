#!/usr/bin/env bash
# Deploy the RifRef web app + rifref-server to a Linux host over SSH.
#
#   ./deploy.sh                 # build the web app locally, upload, restart
#   SKIP_WEB=1 ./deploy.sh      # reuse the existing dist/
#
# Remote layout:
#   /opt/rifref/dist             web app        (replaced on every deploy)
#   /opt/rifref/rifref_server.py server         (replaced on every deploy)
#   /etc/rifref.env              optional env overrides, never overwritten
#
# The same code runs as several instances, each with its own boards (DATA, never touched by
# deploys), port, service and site. INSTANCES lists them as service:port:data-dir:domain.
#   rifref          8081  /var/lib/rifref/boards          https://board.64-23-171-79.sslip.io
#   rifref-myboard  8082  /var/lib/rifref-myboard/boards  https://myboard.64-23-171-79.sslip.io
# New sites get the same login as board.* (see /root/set-shared-password.sh).
set -euo pipefail
HOST="${HOST:-root@64.23.171.79}"
INSTANCES="${INSTANCES:-rifref:8081:/var/lib/rifref/boards:board.64-23-171-79.sslip.io rifref-myboard:8082:/var/lib/rifref-myboard/boards:myboard.64-23-171-79.sslip.io}"
cd "$(dirname "$0")"

if [ -z "${SKIP_WEB:-}" ]; then
  trunk build --release
fi

echo "==> uploading to $HOST"
tar czf - -C dist . \
  | ssh "$HOST" 'rm -rf /opt/rifref/dist.new && mkdir -p /opt/rifref/dist.new && tar xzf - -C /opt/rifref/dist.new'
ssh "$HOST" 'cat > /opt/rifref/rifref_server.py.new' < server/rifref_server.py

ssh "$HOST" "INSTANCES='$INSTANCES' bash -s" <<'REMOTE'
set -euo pipefail
cd /opt/rifref
mv rifref_server.py.new rifref_server.py
rm -rf dist && mv dist.new dist
[ -f /etc/rifref.env ] || printf '# Extra settings for rifref-server, e.g. RIFREF_MAX_MB=512\n' > /etc/rifref.env

for inst in $INSTANCES; do
  IFS=: read -r SERVICE PORT DATA DOMAIN <<<"$inst"
  mkdir -p "$DATA"
  cat > "/etc/systemd/system/${SERVICE}.service" <<UNIT
[Unit]
Description=RifRef web app and shared board storage (${DOMAIN})
After=network.target

[Service]
Environment=RIFREF_BIND=127.0.0.1:${PORT}
Environment=RIFREF_DIST=/opt/rifref/dist
Environment=RIFREF_DATA=${DATA}
EnvironmentFile=-/etc/rifref.env
ExecStart=/usr/bin/python3 /opt/rifref/rifref_server.py
Restart=always

[Install]
WantedBy=multi-user.target
UNIT
  systemctl daemon-reload
  systemctl enable "$SERVICE" >/dev/null 2>&1
  systemctl restart "$SERVICE"

  # Publish through Caddy (HTTPS) once, behind the same login as the other sites.
  if ! grep -q "^${DOMAIN} " /etc/caddy/Caddyfile; then
    cp /etc/caddy/Caddyfile "/etc/caddy/Caddyfile.bak-$(date +%Y%m%d-%H%M%S)"
    python3 - "$DOMAIN" "$PORT" <<'PY'
import re, sys
domain, port = sys.argv[1], sys.argv[2]
path = "/etc/caddy/Caddyfile"
s = open(path).read()
auth = re.search(r"(?m)^\tbasic_auth \{\n(?:\t\t.*\n)+\t\}\n", s)
block = f"{domain} {{\n{auth.group(0) if auth else ''}\tencode gzip\n\treverse_proxy 127.0.0.1:{port}\n}}\n\n"
# Put the site before the catch-all ":80" block.
i = s.find("# Anything else")
s = s[:i] + block + s[i:] if i >= 0 else s + "\n" + block
open(path, "w").write(s)
PY
    caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile >/dev/null
    systemctl reload caddy
  fi
done
sleep 1
for inst in $INSTANCES; do
  IFS=: read -r SERVICE PORT DATA DOMAIN <<<"$inst"
  printf '%-16s %-8s https://%s/  (boards in %s)\n' "$SERVICE" "$(systemctl is-active "$SERVICE")" "$DOMAIN" "$DATA"
done
REMOTE
echo "==> done"
