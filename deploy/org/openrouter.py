#!/usr/bin/env python3
"""Shared OpenRouter key & ZDR guardrail reconciliation for all Aviary orgs.

Org wrappers (e.g. yyc/infra/openrouter.py, kamyee/infra/openrouter.py) call configure()
with their org directory, key/guardrail name, description, and env var names so every org
runs the exact same budget + ZDR guardrail logic.
"""
import json, os, sys, urllib.request, urllib.error

API = "https://openrouter.ai/api/v1"


def load_egress(org_dir):
    for d in ("deploy", "next"):
        p = os.path.join(org_dir, d, "egress", "egress.json")
        if os.path.exists(p):
            return json.load(open(p))
    raise SystemExit(f"no model list: egress.json not found under {org_dir}")


def limit_usd(egress):
    # Monthly OpenRouter safety cap tracks egress.json's budget.limitUsd (default 200 if omitted).
    b = egress.get("budget") or {}
    val = b.get("limitUsd")
    if isinstance(val, (int, float)) and val > 0:
        return val
    return 200


def models_from_egress(egress):
    vertex_ids = {m["id"] for m in egress["models"] if m.get("upstream") == "vertex"}
    ids = {m["id"] for m in egress["models"] if m["id"] not in vertex_ids} | (
        {egress[k] for k in ("defaultModel", "smallModel", "titleModel") if egress.get(k)} - vertex_ids
    )
    if egress.get("embedding"):
        ids.add(egress["embedding"]["id"])
    if egress.get("transcription"):
        ids.add(egress["transcription"]["id"])
    if not ids:
        raise SystemExit("no model list: egress.json empty")
    return sorted(ids)


def _call(mgmt_key_env, method, path, body=None):
    token = os.environ.get(mgmt_key_env) or os.environ.get("OPENROUTER_MANAGEMENT_KEY")
    if not token:
        raise SystemExit(f"missing {mgmt_key_env} (or OPENROUTER_MANAGEMENT_KEY)")
    req = urllib.request.Request(
        API + path,
        method=method,
        data=json.dumps(body).encode() if body is not None else None,
        headers={
            "Authorization": "Bearer " + token,
            "Content-Type": "application/json",
            "User-Agent": "aviary-org-infra/1",
        },
    )
    try:
        return json.load(urllib.request.urlopen(req))
    except urllib.error.HTTPError as e:
        raise SystemExit(f"{method} {path}: HTTP {e.code} {e.read().decode()[:400]}")


def verify(models, api_key_env):
    """Check the key's guardrail with real requests (a few tokens each)."""
    msg = [{"role": "user", "content": "Say OK."}]
    model = next((m for m in models if "haiku" in m), models[0])
    zdr = {"zdr": True, "data_collection": "deny"}
    first_party = {"only": ["anthropic"], "allow_fallbacks": False}
    cases = [
        ("ZDR request on a listed model", {"model": model, "messages": msg, "max_tokens": 16, "provider": zdr}, True),
        ("first-party Anthropic endpoint (not ZDR)", {"model": model, "messages": msg, "max_tokens": 16, "provider": first_party}, False),
        (
            "first-party endpoint asking for zdr false, data_collection allow",
            {"model": model, "messages": msg, "max_tokens": 16, "provider": {**first_party, "zdr": False, "data_collection": "allow"}},
            False,
        ),
        ("a model off the list", {"model": "openai/gpt-4o-mini", "messages": msg, "max_tokens": 16}, False),
    ]
    bad = 0
    for what, body, want in cases:
        req = urllib.request.Request(
            API + "/chat/completions",
            method="POST",
            data=json.dumps(body).encode(),
            headers={
                "Authorization": "Bearer " + os.environ[api_key_env],
                "Content-Type": "application/json",
                "User-Agent": "aviary-org-infra/1",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=120) as r:
                code, detail = r.status, "provider " + str(json.load(r).get("provider"))
        except urllib.error.HTTPError as e:
            code, detail = e.code, e.read().decode()[:200]
        ok = (code == 200) == want
        bad += not ok
        print(f"{'ok  ' if ok else 'FAIL'} {what}: HTTP {code} ({'must pass' if want else 'must be refused'}) {detail}")
    sys.exit(1 if bad else 0)


def run_cli(*, org_dir, name, description, mgmt_key_env, api_key_env, call_fn=None):
    egress = load_egress(org_dir)
    cap = limit_usd(egress)
    models = models_from_egress(egress)
    out = sys.argv[1]
    mode = sys.argv[2] if len(sys.argv) > 2 else ""
    if mode == "--verify":
        verify(models, api_key_env)
    os.makedirs(out, mode=0o700, exist_ok=True)
    call = call_fn or (lambda method, path, body=None: _call(mgmt_key_env, method, path, body))
    if mode == "--finish-rotate":
        keys = call("GET", "/keys")["data"]
        nxt = next(k for k in keys if k.get("name") == name + "-next")
        for k in keys:
            if k.get("name") == name:
                call("DELETE", f"/keys/{k['hash']}")
                print(f"deleted old key {name} ({k['hash'][:12]}…)")
        call("PATCH", f"/keys/{nxt['hash']}", {"name": name})
        print(f"renamed {name}-next ({nxt['hash'][:12]}…) to {name}")
        sys.exit(0)
    name_key = name + "-next" if mode == "--rotate" else name

    keys = call("GET", "/keys")["data"]
    key = next((k for k in keys if k.get("name") == name_key), None)
    if key is None:
        if mode == "--reconcile":
            raise SystemExit(f"key {name_key} does not exist (refusing to mint a new key in --reconcile mode)")
        r = call("POST", "/keys", {"name": name_key, "limit": cap, "limit_reset": "monthly"})
        path = os.path.join(out, "openrouter-key")
        with open(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
            f.write(r["key"])
        key = r["data"]
        print(f"made key {name_key} (hash {key['hash'][:12]}…), written to {path}: store it as {api_key_env}")
    else:
        call("PATCH", f"/keys/{key['hash']}", {"limit": cap, "limit_reset": "monthly"})
        print(f"key {name_key} reconciled (hash {key['hash'][:12]}…, limit USD {cap}/month)")

    policy = {
        "name": name,
        "description": description,
        "enforce_zdr_anthropic": True,
        "enforce_zdr_openai": True,
        "enforce_zdr_google": True,
        "enforce_zdr_xai": True,
        "enforce_zdr_other": True,
        "allow_safety_retention_google": False,
        "allow_safety_retention_other": False,
        "enable_paid_model_training": False,
        "enable_free_model_training": False,
        "enable_free_model_publication": False,
        "allowed_models": models,
    }
    grs = call("GET", "/guardrails")["data"]
    gr = next((g for g in grs if g.get("name") == name), None)
    if gr is None:
        gr = call("POST", "/guardrails", policy)["data"]
        print(f"made guardrail {name} ({gr['id']})")
    else:
        gr = call("PATCH", f"/guardrails/{gr['id']}", policy)["data"]
        print(f"updated guardrail {name} ({gr['id']})")

    assigned = call("GET", f"/guardrails/{gr['id']}/assignments/keys")["data"]
    if not any(a.get("key_hash") == key["hash"] for a in assigned):
        call("POST", f"/guardrails/{gr['id']}/assignments/keys", {"key_hashes": [key["hash"]]})
        print(f"assigned guardrail {name} to key {name_key}")
    print(json.dumps({k: gr.get(k) for k in policy if k not in ("name", "description")}))
