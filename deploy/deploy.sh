#!/usr/bin/env bash
# Build the client and the server image here, ship both to the VPS, restart the server.
#
#   DEPLOY_HOST=203.0.113.7 deploy/deploy.sh [client|server]     (default: both)
#
# Needs: trunk, docker, ssh access as the deploy user. Nothing else is needed on the VPS.
# VPS_DIR is where the vps-infra repo is checked out there (its compose.yaml and sites/).
set -euo pipefail
cd "$(dirname "$0")/.."

: "${DEPLOY_HOST:?set DEPLOY_HOST to the VPS address}"
DEPLOY_USER="${DEPLOY_USER:-deploy}"
VPS_DIR="${VPS_DIR:-/srv/infra/vps-infra}"
what="${1:-both}"
target="$DEPLOY_USER@$DEPLOY_HOST"

if [[ $what == client || $what == both ]]; then
  echo "== building the client"
  trunk build --release
  echo "== shipping it to $VPS_DIR/sites/vox"
  # Unpack beside the live copy and swap, so visitors never see a half-written site.
  tar -C dist -czf - . | ssh "$target" "set -e; d=$VPS_DIR/sites; rm -rf \$d/vox.new; mkdir -p \$d/vox.new; tar -xzf - -C \$d/vox.new; rm -rf \$d/vox.old; if [ -d \$d/vox ]; then mv \$d/vox \$d/vox.old; fi; mv \$d/vox.new \$d/vox; rm -rf \$d/vox.old"
fi

if [[ $what == server || $what == both ]]; then
  echo "== building the server image"
  docker build -t vox-server:latest .
  echo "== shipping it"
  docker save vox-server:latest | gzip | ssh "$target" 'gunzip | docker load'
  echo "== restarting it if it is running (it starts on demand: vps-infra, games/vox.env)"
  ssh "$target" "$VPS_DIR/scripts/game.sh update vox"
fi
echo "== done"
