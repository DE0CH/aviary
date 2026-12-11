#!/bin/bash
set -euo pipefail
: "${TUNNEL_SERVICE_TOKEN_ID:?}" "${TUNNEL_SERVICE_TOKEN_SECRET:?}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
HOST=${KAMYEE_DEPLOY_HOST:-k8s-deploy.kamyeegroup.com}
CA=${KAMYEE_DEPLOY_CA:-$ROOT/cluster/kamyee-talos-ca.pem}
T=${RUNNER_TEMP:-$(mktemp -d)}
export TUNNEL_SERVICE_TOKEN_ID TUNNEL_SERVICE_TOKEN_SECRET
nohup cloudflared access tcp --hostname "$HOST" --url 127.0.0.1:6443 > "$T/cloudflared.log" 2>&1 &
echo $! > "$T/cloudflared.pid"
unset TUNNEL_SERVICE_TOKEN_ID TUNNEL_SERVICE_TOKEN_SECRET
KC="$T/kubeconfig"
umask 077
cat > "$KC" <<YAML
apiVersion: v1
kind: Config
clusters:
  - name: kamyee
    cluster:
      server: https://127.0.0.1:6443
      certificate-authority: $CA
users:
  - name: gha
    user:
      exec:
        apiVersion: client.authentication.k8s.io/v1
        command: $HERE/gha-token.sh
        interactiveMode: Never
        provideClusterInfo: false
contexts:
  - name: kamyee
    context: {cluster: kamyee, user: gha}
current-context: kamyee
YAML
[ -n "${GITHUB_ENV:-}" ] && echo "KUBECONFIG=$KC" >> "$GITHUB_ENV"
for i in 1 2 3; do
  if KUBECONFIG="$KC" kubectl version --request-timeout=15s >/dev/null 2>&1; then
    KUBECONFIG="$KC" kubectl auth whoami -o jsonpath='{.status.userInfo.username}{"\n"}' || true
    echo "connected to the API server through $HOST"; exit 0
  fi
  [ $i = 3 ] || sleep 20
done
echo "no answer from the API server through $HOST; cloudflared said:" >&2
tail -n 20 "$T/cloudflared.log" >&2
exit 1
