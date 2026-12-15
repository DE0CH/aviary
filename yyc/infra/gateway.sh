#!/bin/bash
# YYC AI sandbox gateway wrapper (shared logic in deploy/org/gateway.sh).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export DEPLOY_DIR="$here/../deploy/hermit"
export SERVER=yyc-sbx-gw1
export JUMP_HOST=jump.yyc-internal.com
export S=${SECRETS:-$HOME/.yyc-cluster}
export ENV_PREFIX=YYC
export NETWORK=yyc
export FIREWALL=yyc-sandbox-gateway
exec bash "$here/../../deploy/org/gateway.sh" "$@"
