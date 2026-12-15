#!/bin/bash
# Shared sandbox gateway management script for all Aviary Talos orgs.
# Org wrappers (yyc/infra/gateway.sh, kamyee/infra/gateway.sh) set:
#   DEPLOY_DIR, SERVER, JUMP_HOST, S (secrets dir), ENV_PREFIX, NETWORK, FIREWALL
# and exec this script.
set -euo pipefail

: "${DEPLOY_DIR:?}" "${SERVER:?}" "${JUMP_HOST:?}" "${S:?}" "${ENV_PREFIX:?}" "${NETWORK:?}" "${FIREWALL:?}"
ADDR=${ADDR:-10.0.0.8}
JUMP=${JUMP:-10.0.0.30}
SSHO=(-i "$S/admin" -o UserKnownHostsFile="$S/known_hosts" -o StrictHostKeyChecking=accept-new -o ConnectTimeout=20 -o LogLevel=ERROR)

gw() {
  ssh "${SSHO[@]}" -o "ProxyCommand=ssh -i $S/admin -o UserKnownHostsFile=$S/known_hosts -o LogLevel=ERROR \
-o 'ProxyCommand=cloudflared access tcp --hostname $JUMP_HOST' -W %h:%p root@$JUMP" "root@$ADDR" "$@"
}

release() {
  local r
  r=$(tr -d ' \n' < "$DEPLOY_DIR/gateway.release")
  [[ $r =~ ^aviary-[0-9a-f]{12}$ ]] || { echo "gateway.sh: $DEPLOY_DIR/gateway.release is not aviary-<sha12>: '$r'" >&2; exit 1; }
  echo "$r"
}

case "${1:-}" in
  setup)
    rel=$(release)
    t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
    mkdir -p "$t/fabric/host"
    for f in gateway-setup.sh fetch-sandboxd.sh; do
      curl -fsSL -o "$t/fabric/host/$f" "https://raw.githubusercontent.com/DE0CH/aviary/$rel/fabric/host/$f"
    done
    bash "$t/fabric/host/fetch-sandboxd.sh" "$t/fabric" "$rel" >/dev/null
    cp "$DEPLOY_DIR/gateway-host.json" "$t/fabric/host.json"
    if [ "${2:-}" = --keys ]; then
      wg_var="${ENV_PREFIX}_HERMIT_GATEWAY_WG_KEY"
      cert_var="${ENV_PREFIX}_HERMIT_FABRIC_GATEWAY_CERT"
      key_var="${ENV_PREFIX}_HERMIT_FABRIC_GATEWAY_KEY"
      ca_var="${ENV_PREFIX}_HERMIT_FABRIC_CA"
      : "${!wg_var:?}" "${!cert_var:?}" "${!key_var:?}" "${!ca_var:?}"
      gw 'install -d -m 700 /etc/sbx /etc/sbx/tls'
      put() { printf '%s\n' "$1" | gw "umask 077; cat > $2"; }
      put "${!wg_var}" /etc/sbx/wg.key
      put "${!cert_var}" /etc/sbx/tls/host.crt
      put "${!key_var}" /etc/sbx/tls/host.key
      put "${!ca_var}" /etc/sbx/tls/ca.crt
    fi
    tar -cz -C "$t" fabric | gw 'rm -rf /root/fabric && tar -xz -C /root &&
      SBX_HOST_JSON=/root/fabric/host.json bash /root/fabric/host/gateway-setup.sh && cat /root/fabric/bin/RELEASE > /etc/sbx/release'
    ;;
  status)
    gw 'echo "release $(cat /etc/sbx/release 2>/dev/null) ($(/usr/local/bin/sandboxd --version)), unit $(systemctl is-active sandboxd), up since $(systemctl show sandboxd -p ActiveEnterTimestamp --value)"
        ip -6 -o addr show scope global | awk "{print \"public \" \$4}"
        now=$(date +%s); wg show wg0 latest-handshakes | awk -v now="$now" "{print \"peer \" substr(\$1,1,8) \"… handshake \" (\$2 ? now-\$2 \" s ago\" : \"never\")}"
        nft list table ip sbxhost | grep -c . | sed "s/^/nft lines /"'
    ;;
  ssh) shift; gw "$@" ;;
  move)
    old=${2:?usage: gateway.sh move OLD}
    : "${HCLOUD_TOKEN:?}"
    rel=$(release)
    t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
    curl -fsSL -o "$t/gateway-move.sh" "https://raw.githubusercontent.com/DE0CH/aviary/$rel/fabric/host/gateway-move.sh"
    gw 'systemctl is-active -q sandboxd && [ -s /var/lib/sbx/peers.json ]' \
      || { echo "gateway.sh: $SERVER is not set up, or has no peers.json (copy the running gateway's first)" >&2; exit 1; }
    NETWORK="$NETWORK" FIREWALL="$FIREWALL" bash "$t/gateway-move.sh" "$old" "$SERVER"
    for _ in $(seq 24); do gw true 2>/dev/null && break; sleep 5; done
    if [ "$(gw 'wg show wg0 peers | wc -l')" = 0 ]; then echo "gateway.sh: $SERVER is up; no host runs"; exit 0; fi
    for _ in $(seq 60); do
      if gw 'now=$(date +%s); wg show wg0 latest-handshakes | awk -v now="$now" "\$2 && now-\$2 < 30 {n++} END {exit !n}"' 2>/dev/null; then
        echo "gateway.sh: hosts are connected to $SERVER"; exit 0
      fi
      sleep 5
    done
    echo "gateway.sh: no host has connected to $SERVER within 5 min" >&2; exit 1
    ;;
  *) echo "usage: gateway.sh {setup [--keys]|status|ssh [cmd...]|move OLD}" >&2; exit 2 ;;
esac
