#!/usr/bin/env python3
"""Continue a Qwen Code conversation from a cut-off turn without sending a new user message
(POST /v1/admin/conversations/{id}/continue; see docs/HARNESSES.md). Audited by magpie.

Usage:
  python3 yyc/infra/conv-continue.py <conversation-id>

Requires YYC_TOKEN_ADMIN_MAGPIE and either AVIARY_ADMIN (an admin email) or YYC_CATALOGUE_JSON in env,
plus a port-forward to magpie (default MAGPIE_URL=http://127.0.0.1:18081).
"""
import json
import os
import sys
import urllib.error
import urllib.request

if len(sys.argv) < 2:
    sys.exit(__doc__)

BASE = os.environ.get("MAGPIE_URL", "http://127.0.0.1:18081").rstrip("/")
tok = os.environ["YYC_TOKEN_ADMIN_MAGPIE"]
admin = os.environ.get("AVIARY_ADMIN") or json.loads(os.environ["YYC_CATALOGUE_JSON"])["admins"][0]
req = urllib.request.Request(
    f"{BASE}/v1/admin/conversations/{sys.argv[1]}/continue",
    data=b"{}",
    method="POST",
    headers={"Authorization": "Bearer " + tok, "Aviary-Admin": admin, "Content-Type": "application/json"},
)
try:
    print(json.dumps(json.load(urllib.request.urlopen(req, timeout=60)), indent=1))
except urllib.error.HTTPError as e:
    print(e.code, e.read().decode()[:600])
    sys.exit(1)
