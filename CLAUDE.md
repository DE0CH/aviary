# Aviary — Agent & Contributor Rules

## Three-Org DRY Rule (`yyc`, `kamyee`, `jarvis`)
This repository deploys **three orgs** (`yyc`, `kamyee`, `jarvis`) from one codebase. Never add a feature, fix, env var, or manifest knob to only one org without keeping the other two in sync:

- **Shared deploy/check actions:**
  - `.github/actions/talos-deploy/action.yml` — shared Talos org deploy pipeline (`deploy.yml`).
  - `.github/actions/org-check/action.yml` — shared Talos org PR checks (`yyc.yml`, `kamyee.yml`).
- **Shared org scripts:**
  - `deploy/org/openrouter.py`, `deploy/org/gateway.sh`, `deploy/org/test_zdr.py` — per-org files under `yyc/` and `kamyee/` must stay thin wrappers delegating here.
- **Shared Kustomize base:**
  - `deploy/base/` — put shared Kubernetes manifests here and reference them from `<org>/deploy/shared/` overlays rather than copy-pasting YAML across orgs.
- **Automated parity guard:**
  - Run `python3 deploy/org/check_parity.py` before pushing (also enforced on every PR by `.github/workflows/branch.yml`). If a new key is genuinely org-specific, document it explicitly in `deploy/org/check_parity.py`.

## Stability
- **YYC AI (`yyc/`) is live production** — always keep `yyc` deploys zero-downtime and verify `python3 deploy/org/check_parity.py` + `yyc.yml` checks pass.
