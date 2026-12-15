#!/bin/bash
# Kam Yee Chat sandbox gateway wrapper (shared logic in deploy/org/gateway.sh).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export DEPLOY_DIR="$here/../deploy/hermit"
export SERVER=kamyee-sbx-gw1
export JUMP_HOST=jump.kamyeegroup.com
export S=${SECRETS:-$HOME/.kamyee-cluster}
export ENV_PREFIX=KAMYEE
export NETWORK=kamyee
export FIREWALL=kamyee-sandbox-gateway
exec bash "$here/../../deploy/org/gateway.sh" "$@"
