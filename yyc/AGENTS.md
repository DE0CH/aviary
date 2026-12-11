# YYC AI — Starting Point

This directory holds the deployment, configuration, tests, and operational runbooks for **YYC AI** (`ai.yyc-internal.com`) and **YYC Drive** (`drive.yyc-internal.com`), running on top of `DE0CH/aviary` (`crates/`, `app/`, `egress/`, `drive/`, `harness/qwen-code/`, `images/sandbox/`).

For the rest of the YYC platform (the `yyc-talos` Kubernetes cluster, NewsWatch, Cloudflare OpenTofu, Postgres HA, `yyc-mcp`, `feishu-index`, `ai-watch`, `labels`, `nametags`, and `socks`), start from **`DE0CH/yyc-code` `AGENTS.md`**.

## Where to read first

| Document | Purpose |
|---|---|
| [yyc/README.md](README.md) | Architecture, deploy tree layout, ZDR guard, models/budget, staff allowlist, and rollback overview |
| [yyc/REPRODUCE.md](REPRODUCE.md) | Step-by-step guide to reproducing YYC AI + YYC Drive from scratch on a separate cluster |
| [yyc/OPERATIONS.md](OPERATIONS.md) | Day-2 operations, debugging, dual-harness behavior, generative media, sandbox fabric, Drive, Herald, mobile apps, and known pitfalls |
| [yyc/secrets.txt](secrets.txt) | Authoritative map of every Kubernetes Secret key in `yyc-ai` / `yyc-ai-fabric` |
| [docs/DEPLOY.md](../docs/DEPLOY.md) | Monorepo CI/CD model ("a push to `main` is the deploy") |
| [docs/HARNESSES.md](../docs/HARNESSES.md) | Claude Code & Qwen Code harness integration, turn continuation, and cross-harness summaries |
| [docs/CONTRACTS.md](../docs/CONTRACTS.md) | Service-to-service API contracts (`pigeon`, `magpie`, `hermit`, `egress`, `tools`, `sandboxd`, `supervisor`) |
| `DE0CH/yyc-code` `AGENTS.md` | Starting point for `yyc-talos`, NewsWatch, Postgres, Cloudflare OpenTofu, and supporting services |

## Core rules

- **Public repository:** Everything in `DE0CH/aviary` and `DE0CH/yyc-code` (including git history) is public. Never commit plaintext secrets, staff email addresses (`YYC_CATALOGUE_JSON`), personal account/billing identifiers, or internal company notes. All cluster Secrets live in `yyc/deploy/sealed/` as Bitnami SealedSecrets.
- **Test first, branches only:** Work on a branch and push; the merge gate merges into `main` once all required workflows pass (`branch.yml`, `yyc.yml`, plus any touched component workflow). Every change starts with a test that fails without it.
- **Deploy = merge to `main`:** `.github/workflows/deploy.yml` applies `yyc/deploy/` via `yyc-apply`, runs `yyc/infra/openrouter.py --reconcile`, updates the YYC Drive edge Worker, bakes the AWS host AMI via `fabric-aws` when needed, updates the sandbox gateway (`yyc/infra/gateway.sh setup`), and runs live e2e checks. Removing Kubernetes objects requires `Deploy-Prune:` commit trailers (`yyc-apply plan ... --trailers`).
- **Zero-downtime & single-point discipline:** Serving Deployments run with ≥ 2 replicas and `maxUnavailable: 0`. The sandbox gateway (`yyc-sbx-gw1`) only forwards packets and carries no image storage or cluster-node role.
- **Internal writes only:** Sandboxes never execute external side effects (no emailing/posting/paying outside YYC); the only outward exception is `herald` creating/posting to per-conversation private Telegram broadcast channels.
- **Language:** Staff-facing copy, prompts, and UI for YYC use Traditional Chinese with Hong Kong usage (繁體中文，香港用語); operator-only pages (`/ops/`, `/raw/`) are English.
