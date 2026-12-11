#!/bin/bash
set -euo pipefail
: "${ACTIONS_ID_TOKEN_REQUEST_URL:?no OIDC request URL: the job needs permissions id-token: write}"
: "${ACTIONS_ID_TOKEN_REQUEST_TOKEN:?}"
printf 'Authorization: bearer %s\n' "$ACTIONS_ID_TOKEN_REQUEST_TOKEN" |
  curl -fsS --retry 3 -H @- "${ACTIONS_ID_TOKEN_REQUEST_URL}&audience=kamyee-cluster" |
  python3 -c '
import base64, datetime, json, sys
tok = json.load(sys.stdin)["value"]
p = tok.split(".")[1]
claims = json.loads(base64.urlsafe_b64decode(p + "=" * (-len(p) % 4)))
exp = datetime.datetime.fromtimestamp(claims["exp"] - 30, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
print(json.dumps({"apiVersion": "client.authentication.k8s.io/v1", "kind": "ExecCredential",
                  "status": {"token": tok, "expirationTimestamp": exp}}))'
