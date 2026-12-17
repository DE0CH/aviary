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

    # 2b. fabric.runsc must match across all 3 orgs so no org silently drifts onto an old gVisor fork
    runsc_versions = {}
    for org in ORGS:
        p = os.path.join(ROOT, org, "deploy/hermit/hermit.json")
        with open(p) as f:
            cfg = json.load(f)
        runsc_versions[org] = (cfg.get("fabric") or {}).get("runsc")
        if not (cfg.get("prompt") or {}).get("skills"):
            errors.append(f"{org}/deploy/hermit/hermit.json: prompt.skills must be set")
        for pf in ("system-prompt.md", "sandbox-rules.md", "title-system.md"):
            fp = os.path.join(ROOT, org, "deploy/hermit", pf)
            if not os.path.exists(fp) or open(fp).read().strip().startswith("Not used:"):
                errors.append(f"{org}/deploy/hermit/{pf}: missing or still a 'Not used:' placeholder")
        pm = os.path.join(ROOT, org, "deploy/hermit/skills/project-memory/SKILL.md")
        if not os.path.exists(pm):
            errors.append(f"{org}/deploy/hermit/skills/project-memory/SKILL.md: missing core skill")
    if len(set(runsc_versions.values())) > 1:
        errors.append(f"deploy/hermit/hermit.json: fabric.runsc differs across orgs: {runsc_versions}")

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

    # 6. Workflow & replica anti-drift invariants (prevents re-forking deploy/check or drifting replica off prod)
    ci_yml = open(os.path.join(ROOT, ".github/workflows/ci.yml")).read()
    if "yyc/deploy/hermit/hermit.json" not in ci_yml:
        errors.append(".github/workflows/ci.yml: fabric-host must test against production yyc/deploy/hermit/hermit.json")

    deploy_yml = open(os.path.join(ROOT, ".github/workflows/deploy.yml")).read()
    if deploy_yml.count("uses: ./.github/actions/talos-deploy") < 2:
        errors.append(".github/workflows/deploy.yml: yyc and kamyee must both delegate to ./.github/actions/talos-deploy")

    for org_wf in (".github/workflows/yyc.yml", ".github/workflows/kamyee.yml"):
        txt = open(os.path.join(ROOT, org_wf)).read()
        if "uses: ./.github/actions/org-check" not in txt:
            errors.append(f"{org_wf}: must delegate to ./.github/actions/org-check")

    talos_act = open(os.path.join(ROOT, ".github/actions/talos-deploy/action.yml")).read()
    ami_idx = talos_act.find("the host AMI")
    apply_idx = talos_act.find("yyc-apply apply")
    if ami_idx == -1 or apply_idx == -1 or ami_idx > apply_idx:
        errors.append(".github/actions/talos-deploy/action.yml: host AMI bake must run BEFORE yyc-apply apply")

    # 7. Cross-file egress/hermit contract: AVIARY_SECRETS_URL must use authority routing matching an egress.json route
    for org in ORGS:
        h_cfg = json.load(open(os.path.join(ROOT, org, "deploy/hermit/hermit.json")))
        e_cfg = json.load(open(os.path.join(ROOT, org, "deploy/egress/egress.json")))
        sec_url = ((h_cfg.get("sandbox") or {}).get("env") or {}).get("AVIARY_SECRETS_URL")
        if sec_url:
            routes = {r.get("name") for r in (e_cfg.get("routes") or [])}
            if "{vip}" in sec_url:
                errors.append(
                    f"{org}/deploy/hermit/hermit.json: AVIARY_SECRETS_URL={sec_url!r} uses {{vip}} path routing, "
                    "but egress routes sandbox routes by authority (use http://sbx:{token}@<route-name>)"
                )
            else:
                host = sec_url.split("@")[-1].split("/")[0].split(":")[0]
                if host not in routes:
                    errors.append(
                        f"{org}/deploy/hermit/hermit.json: AVIARY_SECRETS_URL authority {host!r} "
                        f"not found in {org}/deploy/egress/egress.json routes ({sorted(routes)})"
                    )

    if errors:
        print("3-org parity check FAILED:", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        sys.exit(1)
    print(f"3-org parity check OK ({', '.join(ORGS)})")


if __name__ == "__main__":
    main()
