#!/usr/bin/env python3
"""Read one conversation's events from magpie's admin route, or list recent conversations. Audited by magpie.

Usage:
  python3 yyc/infra/conv-events.py --list
  python3 yyc/infra/conv-events.py <conversation-id> [SEARCH_TEXT...]

Requires YYC_TOKEN_ADMIN_MAGPIE and either AVIARY_ADMIN (an admin email) or YYC_CATALOGUE_JSON in env,
plus a port-forward to magpie (default MAGPIE_URL=http://127.0.0.1:18081).
Saves raw events to OUT (default ./conv-events.json).
"""
import json
import os
import sys
import urllib.request

BASE = os.environ.get("MAGPIE_URL", "http://127.0.0.1:18081").rstrip("/")
tok = os.environ["YYC_TOKEN_ADMIN_MAGPIE"]
admin = os.environ.get("AVIARY_ADMIN") or json.loads(os.environ["YYC_CATALOGUE_JSON"])["admins"][0]


def get(path):
    r = urllib.request.Request(BASE + path, headers={"Authorization": "Bearer " + tok, "Aviary-Admin": admin})
    return json.load(urllib.request.urlopen(r, timeout=60))


if len(sys.argv) < 2:
    sys.exit(__doc__)

if sys.argv[1] == "--list":
    items = get("/v1/admin/conversations")
    items = items if isinstance(items, list) else next(v for v in items.values() if isinstance(v, list))
    for c in items[:20]:
        print(
            c["id"],
            c["updatedAt"][:19],
            c["person"].split("@")[0],
            c.get("model"),
            c.get("harness"),
            (c.get("title") or "")[:40],
        )
    sys.exit(0)

conv, words = sys.argv[1], sys.argv[2:]
d = get(f"/v1/admin/conversations/{conv}/events?tail=1")
ev = d["events"]
while d.get("hasOlder"):
    d = get(f"/v1/admin/conversations/{conv}/events?before={ev[0]['seq']}")
    ev = d["events"] + ev
with open(os.environ.get("OUT", "conv-events.json"), "w") as f:
    json.dump(ev, f, ensure_ascii=False)
for e in ev:
    k, at = e["kind"], (e.get("at") or "")[11:19]
    if k == "user.sent":
        print(f"\n[{e['seq']}] USER {at}", repr(e["data"].get("text", "")[:300]))
    elif k in ("turn.started", "turn.ended", "turn.stop_requested") or k.startswith("ask."):
        print(f"[{e['seq']}] {k} {at}", json.dumps(e["data"], ensure_ascii=False)[:200])
    elif k == "cc.assistant":
        for b in e["data"]["message"]["content"]:
            if b.get("type") == "text" and b.get("text", "").strip():
                print(f"[{e['seq']}] AGENT:", b["text"][:600].replace("\n", " "))
    elif k == "cc.user":
        s = json.dumps(e["data"], ensure_ascii=False)
        for w in words:
            if w in s:
                i = s.find(w)
                print(f"[{e['seq']}] TOOL RESULT has {w!r}:", s[max(0, i - 80) : i + 220])
