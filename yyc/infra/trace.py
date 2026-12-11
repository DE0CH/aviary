#!/usr/bin/env python3
"""Trace one YYC AI conversation end-to-end: one time-ordered list of
  - JSON log lines from pigeon, magpie, hermit, egress, and tools whose `conversation` matches the ID (kubectl logs);
  - magpie's events for it (GET /v1/admin/conversations/{id}/events; contents only with --content, audited by magpie);
  - hermit's sandboxes for it (GET /v1/admin/sandboxes?conversation=<id>: starts, phases, releases);
  - egress's rows for it (GET /v1/admin/egress-log?conversation=<id>: model and proxy calls, cost, decisions).

Usage:
  KUBECONFIG=<admin-kubeconfig> python3 yyc/infra/trace.py <conversation-id> [--since 6h] [--content] [--json]

Requires YYC_TOKEN_ADMIN_MAGPIE, YYC_TOKEN_ADMIN_HERMIT, and YYC_TOKEN_ADMIN_EGRESS in the environment
(sent only as Bearer headers, never printed). Uses `kubectl port-forward` to reach cluster Services.
"""
import argparse
import contextlib
import json
import os
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

NS = os.environ.get("YYC_AI_NAMESPACE", "yyc-ai")
APPS = "pigeon,magpie,hermit,egress,tools"


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@contextlib.contextmanager
def forward(svc, port=80):
    local = free_port()
    p = subprocess.Popen(
        ["kubectl", "-n", NS, "port-forward", f"svc/{svc}", f"{local}:{port}"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        for _ in range(50):
            with contextlib.suppress(OSError), socket.create_connection(("127.0.0.1", local), 0.2):
                break
            time.sleep(0.1)
        yield f"http://127.0.0.1:{local}"
    finally:
        p.terminate()


def admin_get(base, path, token_env):
    tok = os.environ.get(token_env)
    if not tok:
        return {"error": f"{token_env} is not set in the environment"}
    req = urllib.request.Request(
        base + path,
        headers={"Authorization": "Bearer " + tok, "User-Agent": "yyc-ai-trace/1"},
    )
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return json.load(r)
    except urllib.error.HTTPError as e:
        return {"error": f"HTTP {e.code}: {e.read().decode()[:300]}"}
    except OSError as e:
        return {"error": str(e)}


def logs(conv, since):
    out = subprocess.run(
        [
            "kubectl",
            "-n",
            NS,
            "logs",
            "-l",
            f"app in ({APPS})",
            "--all-containers",
            "--prefix",
            "--since",
            since,
            "--max-log-requests",
            "30",
            "--tail",
            "-1",
        ],
        capture_output=True,
        text=True,
    )
    rows = []
    for ln in out.stdout.splitlines():
        pod, _, body = ln.partition("] ")
        try:
            o = json.loads(body)
        except ValueError:
            continue
        if o.get("conversation") == conv:
            rows.append(
                {
                    "at": o.get("t") or o.get("at") or "",
                    "from": o.get("svc") or pod.strip("[").split("/")[1],
                    "what": o.get("msg") or o.get("message"),
                    **{k: o[k] for k in ("level", "turn", "sandbox", "route", "status", "ms", "error", "pod") if k in o},
                }
            )
    if out.returncode and not rows:
        rows.append({"at": "", "from": "kubectl", "what": out.stderr.strip()[:300]})
    return rows


def rows_of(answer, keys, source):
    if isinstance(answer, dict) and "error" in answer:
        return [{"at": "", "from": source, "what": answer["error"]}]
    items = answer
    for k in keys:
        if isinstance(items, dict) and k in items:
            items = items[k]
    if not isinstance(items, list):
        items = [items]
    out = []
    for it in items:
        if not isinstance(it, dict):
            continue
        at = it.get("at") or it.get("createdAt") or it.get("startedAt") or it.get("time") or ""
        out.append({"at": at, "from": source, **{k: v for k, v in it.items() if k not in ("at",)}})
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("conversation")
    ap.add_argument("--since", default="6h")
    ap.add_argument("--content", action="store_true", help="include magpie event contents (audited by magpie)")
    ap.add_argument("--json", action="store_true")
    a = ap.parse_args()
    c = urllib.parse.quote(a.conversation)
    rows = logs(a.conversation, a.since)
    with forward("magpie") as m:
        rows += rows_of(
            admin_get(
                m,
                f"/v1/admin/conversations/{c}/events" + ("?content=1" if a.content else ""),
                "YYC_TOKEN_ADMIN_MAGPIE",
            ),
            ["events"],
            "magpie events",
        )
    with forward("hermit") as h:
        rows += rows_of(
            admin_get(h, f"/v1/admin/sandboxes?conversation={c}", "YYC_TOKEN_ADMIN_HERMIT"),
            ["sandboxes"],
            "hermit sandboxes",
        )
    with forward("egress") as e:
        rows += rows_of(
            admin_get(e, f"/v1/admin/egress-log?conversation={c}&limit=500", "YYC_TOKEN_ADMIN_EGRESS"),
            ["rows"],
            "egress log",
        )
    rows.sort(key=lambda r: str(r.get("at") or ""))
    if a.json:
        json.dump(rows, sys.stdout, indent=1, ensure_ascii=False)
        print()
        return
    for r in rows:
        rest = {k: v for k, v in r.items() if k not in ("at", "from", "what")}
        print(
            f"{r.get('at') or '-':<26} {r['from']:<17} {r.get('what') or r.get('kind') or ''} "
            f"{json.dumps(rest, ensure_ascii=False) if rest else ''}"
        )


if __name__ == "__main__":
    main()
