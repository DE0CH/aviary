#!/usr/bin/env python3
"""CI parity guard across all 3 Aviary orgs (yyc, kamyee, jarvis).

Prevents agent-driven drift when one org is edited without the others in context.
Runs on every PR via .github/workflows/branch.yml (stdlib only, < 1 s).
"""
import json
import os
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
ORGS = ("yyc", "kamyee", "jarvis")

# Explicit allowlist of keys that are intentionally org-specific in hermit.json.
# Adding a new feature/knob to one org without adding it to the other two will fail CI
# unless it is explicitly justified here.
ORG_SPECIFIC_HERMIT_KEYS = {
    # AWS fleet / Spot / storage differences (each org has its own AWS account & fleet sizing)
    "fabric.aws.instanceType",
    "fabric.aws.instanceTypes",
    "fabric.aws.pruneImages",
    "fabric.aws.rebalanceCooldownSeconds",
    "fabric.aws.securityGroup",
    "fabric.aws.spot",
    "fabric.aws.subnets",
    "fabric.checkpoints",
    "fabric.freeze",
    "fabric.migration.maxScratchMib",
    "ops.chat",  # Jarvis 4 ops chat integration
    "prompt.skills",  # YYC/Kam Yee mount org skills dir
    "sandbox.compactAtImages",  # JuiceFS compaction (not used on nvmeS3-only Jarvis 4)
    "sandbox.drive",  # YYC/Kam Yee Drive mount
    "sandbox.env.AVIARY_SECRETS_URL",  # Jarvis 4 kernel vault proxy
    "sandbox.env.PIP_INDEX_URL",  # YYC/Kam Yee PyPI mirror
    "sandbox.env.PIP_TRUSTED_HOST",
    "sandbox.env.npm_config_registry",  # YYC/Kam Yee npm mirror
    "sandbox.mounts",  # Jarvis 4 explicit empty mounts
    "sandbox.storage",  # nvmeS3 (enabled on YYC & Jarvis 4; Kam Yee still on JuiceFS)
}

ORG_SPECIFIC_EGRESS_KEYS = {
    "budget",  # YYC/Kam Yee monthly OpenRouter budget cap
    "devPolicy",  # Jarvis 4 dev-sandbox blocklist egress
    "devPorts",  # Jarvis 4 allowed TCP ports (e.g. 22, 6443)
    "devBlocklist",  # Jarvis 4 dev-sandbox blocklist
    "embedding",  # Optional org embedding model
    "transcription",  # Optional org STT model
    "vertex",  # YYC Vertex AI routing
    "feishu",  # YYC Feishu integration
    "allowedDomains",  # Org-specific egress allowlist
    "blockedDomains",  # Org-specific egress blocklist
    "exit",  # YYC/Kam Yee SOCKS/WARP exit proxy
    "retiredModels",  # YYC retired model aliases for historical chats
    "roles",  # Jarvis 4 dev/chat egress role split
}

CORE_OPS_DEPLOYMENTS = {"pigeon", "magpie", "hermit", "egress"}

THIN_WRAPPERS = [
    ("yyc/infra/openrouter.py", "deploy/org/openrouter.py", 45),
    ("kamyee/infra/openrouter.py", "deploy/org/openrouter.py", 45),
    ("yyc/infra/gateway.sh", "deploy/org/gateway.sh", 25),
    ("kamyee/infra/gateway.sh", "deploy/org/gateway.sh", 25),
    ("yyc/tests/test_zdr.py", "deploy/org/test_zdr.py", 35),
    ("kamyee/tests/test_zdr.py", "deploy/org/test_zdr.py", 35),
]


def leaf_keys(obj, prefix=""):
    keys = set()
    if isinstance(obj, dict):
        for k, v in obj.items():
            p = f"{prefix}.{k}" if prefix else k
            if isinstance(v, dict) and v:
                keys |= leaf_keys(v, p)
            else:
                keys.add(p)
    return keys


def check_json_parity(rel_path, allowlist, errors):
    per_org = {}
    for org in ORGS:
        p = os.path.join(ROOT, org, rel_path)
        if not os.path.exists(p):
            errors.append(f"missing {org}/{rel_path}")
            continue
        with open(p) as f:
            per_org[org] = leaf_keys(json.load(f))

    all_keys = set().union(*per_org.values())
    for k in sorted(all_keys):
        # Match exact key or parent prefix in allowlist
        if any(k == a or k.startswith(a + ".") for a in allowlist):
            continue
        missing = [o for o in ORGS if o in per_org and k not in per_org[o]]
        if missing:
            present = [o for o in ORGS if o in per_org and k in per_org[o]]
            errors.append(
                f"{rel_path}: key '{k}' exists in {present} but is missing in {missing} "
                f"(add it to {missing} or explicitly allowlist in deploy/org/check_parity.py)"
            )


def main():
    errors = []

    # 1. hermit.json key parity across all 3 orgs
    check_json_parity("deploy/hermit/hermit.json", ORG_SPECIFIC_HERMIT_KEYS, errors)

    # 2. ops.deployments must include all 4 core roles in every org
    for org in ORGS:
        p = os.path.join(ROOT, org, "deploy/hermit/hermit.json")
        with open(p) as f:
            cfg = json.load(f)
        deps = set((cfg.get("ops") or {}).get("deployments") or [])
        missing = sorted(CORE_OPS_DEPLOYMENTS - deps)
        if missing:
            errors.append(f"{org}/deploy/hermit/hermit.json: ops.deployments missing core roles {missing}")

    # 3. egress.json top-level key parity across all 3 orgs
    per_org_egress = {}
    for org in ORGS:
        p = os.path.join(ROOT, org, "deploy/egress/egress.json")
        if not os.path.exists(p):
            errors.append(f"missing {org}/deploy/egress/egress.json")
            continue
        with open(p) as f:
            per_org_egress[org] = set(json.load(f).keys())
    for k in sorted(set().union(*per_org_egress.values())):
        if k in ORG_SPECIFIC_EGRESS_KEYS:
            continue
        missing = [o for o in ORGS if o in per_org_egress and k not in per_org_egress[o]]
        if missing:
            present = [o for o in ORGS if o in per_org_egress and k in per_org_egress[o]]
            errors.append(
                f"deploy/egress/egress.json: top-level key '{k}' exists in {present} but is missing in {missing}"
            )

    # 4. HERMIT_OPENROUTER_KEY must be wired in every org's hermit.yaml
    for org in ORGS:
        p = os.path.join(ROOT, org, "deploy/hermit/hermit.yaml")
        with open(p) as f:
            txt = f.read()
        if "HERMIT_OPENROUTER_KEY" not in txt:
            errors.append(f"{org}/deploy/hermit/hermit.yaml: missing HERMIT_OPENROUTER_KEY env var")

    # 5. Thin org wrappers must stay thin and delegate to deploy/org/
    for wrapper, target, max_lines in THIN_WRAPPERS:
        p = os.path.join(ROOT, wrapper)
        if not os.path.exists(p):
            errors.append(f"missing wrapper {wrapper}")
            continue
        with open(p) as f:
            lines = f.readlines()
        if len(lines) > max_lines:
            errors.append(f"{wrapper} has {len(lines)} lines (> {max_lines}): keep shared logic in {target}")
        if "deploy/org" not in "".join(lines) and '"deploy", "org"' not in "".join(lines):
            errors.append(f"{wrapper} does not delegate to {target}")

    if errors:
        print("3-org parity check FAILED:", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        sys.exit(1)
    print(f"3-org parity check OK ({', '.join(ORGS)})")


if __name__ == "__main__":
    main()
