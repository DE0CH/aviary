---
name: claude-env
description: Access Deyao's personal `DE0CH/claude-env` repository (personal `.claude/skills/*`, `lessons/`, `AGENTS.md`, and `scripts/transcript-search.py`) and vault secrets (`vault-secret` / `$AVIARY_SECRETS_URL`). Use whenever Deyao mentions `claude-env`, personal skills, lessons, or `transcript-search`.
---

# Personal Environment (`DE0CH/claude-env`) & Vault Secrets

Jarvis 4 runs on the neutral Aviary sandbox image, so `DE0CH/claude-env` is not pre-baked into the root filesystem. When a task needs Deyao's personal skills, lessons, or `scripts/transcript-search.py`:

## 1. Secrets via `vault-secret` / Kernel Vault

The sandbox has `$AVIARY_SECRETS_URL` pointing to `http://sbx:{token}@{vip}:3128/kernel` (role-gated to `dev` on Jarvis 4 egress). Use `vault-secret` (if installed) or query `$AVIARY_SECRETS_URL` to retrieve GitHub / service tokens when needed.

## 2. Cloning `DE0CH/claude-env` into `/tmp/claude-env`

Clone into `/tmp/claude-env` (fast local scratch, does not bloat `/workspace`):

```bash
git clone --depth 1 https://github.com/DE0CH/claude-env.git /tmp/claude-env
```

Once cloned:
- Personal standing instructions: `/tmp/claude-env/AGENTS.md`
- Lessons learned: `/tmp/claude-env/lessons/` and `/tmp/claude-env/lessons.md`
- Personal skills: `/tmp/claude-env/.claude/skills/<skill>/SKILL.md`
- Transcript search script: `/tmp/claude-env/scripts/transcript-search.py`

## 3. Searching Past Conversations in Jarvis 4

For conversations inside the current Jarvis 4 project, prefer magpie's built-in search API (see `project-memory` skill):
```bash
curl -sS -X POST http://magpie/v1/sandbox/project/search \
  -H 'content-type: application/json' \
  -d '{"q":"<query>","limit":10}'
```
