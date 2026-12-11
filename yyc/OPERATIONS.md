# YYC AI — Operations & Troubleshooting

Day-2 operational notes, architecture details, and hard-won pitfalls for YYC AI (`ai.yyc-internal.com`) and YYC Drive (`drive.yyc-internal.com`). For initial setup on a separate cluster, see [REPRODUCE.md](REPRODUCE.md).

---

## 1. Models, providers, and budgets (`deploy/egress/egress.json`)

- **OpenRouter ZDR & endpoint pinning:**
  - Every OpenRouter model must have ZDR endpoints (`tests/test_zdr.py` enforces this on every branch and daily) and take image inputs (a text-only model fails every turn once an image enters context). Every level in `models[].thinking` must be accepted by the model's pinned upstream endpoints.
  - **Why `models[].providers` is pinned:** Unpinned OpenRouter routing spreads requests across endpoints that can render the same conversation with different token counts or drop/flatten tool-result history. Before pinning a new model, replay a real multi-image conversation to each candidate endpoint (`provider.only: [slug]`) and verify identical `native_tokens_prompt`.
  - **OpenRouter guardrail (`infra/openrouter.py`):** Must list *every* model the key sends — chat `models`, `defaultModel`, `smallModel`, `titleModel`, `embedding.id`, and `transcription.id`. Missing one produces `404 Model blocked by guardrail` (often only visible inside the sandbox console for background tasks like embeddings). `deploy.yml` runs `openrouter.py --reconcile` automatically before applying; when replacing a model with zero disruption to live chats, keep old + new listed across one deploy, then remove the old model in a follow-up commit.
- **Vertex AI models (`upstream: "vertex"`):**
  - Configured via top-level `vertex: {project, location, serviceAccountEnv}` (`VERTEX_SERVICE_ACCOUNT_JSON` for a service account with `roles/aiplatform.user`).
  - `egress` caches OAuth2 Bearer tokens, routes to Vertex's OpenAI-compatible `endpoints/openapi/chat/completions`, maps `xhigh` → `max` in `reasoning_effort`, strips OpenRouter-only fields, and rewrites multimodal parts in-place while streaming (`video_url`/`file` → `image_url`, non-`mp3`/`wav` `input_audio.format` → full audio MIME types).
  - Pre-`model` request bodies larger than 256 KiB spool to fenced `cacheDir/tmp` (up to 256 MiB) as a fallback for late-`model` clients; the Qwen Code fork emits `model` first so requests stream without spooling.
  - Spend is calculated from token usage (`total_tokens - prompt_tokens` for output, because Vertex reports `reasoning_tokens` outside `completion_tokens`).
  - **Safety backstop:** Keep a GCP monthly Spend Cap Budget on the Vertex AI project scoped to `aiplatform.googleapis.com`, set comfortably above `egress.json`'s shared operational budget (raise the GCP backstop whenever raising `budget.limitUsd`).
- **Retired models (`retiredModels`):**
  - Placing a model ID in `retiredModels` refuses it in both `pigeon` and `egress` with the configured localized message, rather than silently falling back to another model. Existing chats highlight the model selector and disable sending until the user picks an active model.
- **Generative media routes (`image` and `seedance`):**
  - Both are metered sandbox routes in `egress.json` (`kind = 'model'` in `egress_log`, counted against the shared budget, `identity: false`, strict model allowlists):
    - `http://image/models/gemini-nano-banana-3:generateContent` (Vertex AI `auth: "vertex"`, constant-RAM 32 KiB tail buffer extracts `usageMetadata`).
    - `http://seedance/api/v3/` (BytePlus ModelArk Singapore, restricted to `/api/v3/contents/generations/tasks*` and `/api/v3/files*`; deterministic UUID `row_id` per task ID deduplicates poll billing across replicas).
  - User approval prompts before spending on image/video generation are enforced in the managed skills (`image-gen`, `seedance`), not in `egress`.
- **Shared budget (`budget: {limitUsd, since, ownerName}`):**
  - Sums all `kind = 'model'` rows in `egress_log` since `since` (OpenRouter + Vertex AI + generative media). No automatic reset; returns `402 budget_exceeded` when exhausted.
  - To reset: set `since` to current UTC (`date -u +%Y-%m-%dT%H:%M:%SZ`). To raise: increase `limitUsd`, and raise the OpenRouter key cap (`openrouter.py` `LIMIT_USD`) and GCP Vertex Spend Cap backstop to stay above it.

---

## 2. Harnesses, multimodal limits, and managed skills

- **Qwen Code & Claude Code (`docs/HARNESSES.md`):**
  - Models with `"harness": "qwen"` run in the Qwen Code fork (`harness/qwen-code/`); others run in Claude Code. Switching across harnesses in an active chat carries a summary and places full history under `/workspace/uploads/`.
  - **No telemetry:** The Qwen Code fork removes upstream `QwenLogger` uploads to `*.rum.aliyuncs.com` (verified by unit tests and `smoke.sh`; confirm with `SELECT sandbox_id, count(*) FROM egress_log WHERE host LIKE '%rum.aliyuncs.com' ...`).
  - **Image compaction (`compactAtImages: 30`):** Every turn re-sends conversation images; some ZDR endpoints reject > ~31 images or add 0.1–0.2 s latency per image even when cached. At 30 images the supervisor triggers `/compact` at turn end.
  - **Provider video/audio limits:** DeepInfra caps requests at 1 video and 2 audio parts (`media-budget.ts` in the fork keeps only the newest parts inside budget).
  - **Upstream refusal rollback (`core/upstream-refusal.ts`):** Because stateless model calls resend the entire conversation, a single malformed media/tool result (e.g. a truncated `.mp4` producing a 400 or an error frame inside a 200 stream) would permanently poison every future turn. On 400/404/413/415/422 refusals (never 429/5xx/timeout), the fork rolls back the offending entry in stages and replaces it with a failed-tool notice.
  - **Continuing a cut-off turn:** If a Qwen Code turn fails after tool results are written or its sandbox is lost mid-turn, `yyc/infra/conv-continue.py <conversation-id>` invokes `POST /v1/admin/conversations/{id}/continue` (rolls back failed retry messages and resumes from the unanswered tool results; returns `409 nothing_to_continue` if the last turn succeeded or ran in Claude Code).
  - **Managed text size limit (`MANAGED_MAX_BYTES`):** `hermit` refuses startup if the combined JSON of `system-prompt.md`, `sandbox-rules.md`, `title-system.md`, and all `skills/*/SKILL.md` exceeds `MANAGED_MAX_BYTES` (descriptor 256 KiB minus 24 KiB = 237,568 bytes; checked by `check_deploy.py` item K). Keep the three skill lists in `kustomization.yaml`, `hermit.yaml`, and `hermit/skills/` identical.
  - **Report quality:** `hermit/skills/report/SKILL.md` instructs the agent to generate HTML/CSS PDFs with WeasyPrint, render every page with `pdftoppm`, inspect the images, and fix layout flaws before delivering.
  - **Always-loaded rules over skills for migrations:** Existing conversations follow patterns from their own prior transcript over updated skills. If an env var, tool URL, or VIP changes under existing chats, explicitly name the removed form as gone in `sandbox-rules.md`.

---

## 3. Sandbox internet, video downloads, and transcription

- **Deny-list egress (`egress/egress-allowlist/`):** Refreshed weekly by `egress-allowlist.yml` (curated upload/tunnel/pastebin/webmail/form domains + UT1 risky categories + PSL user-content platforms), combined with malware-blocking DNS and an 8 MiB per-connection upload cap. Exceptions go in `egress.json` `defaultAllowedHosts` / `denyHosts` (or upstream `sources/dev.txt` for wrongly classified UT1 entries).
- **YouTube and regional video (`exit.via`):** Shared WARP exits trigger YouTube bot walls (`LOGIN_REQUIRED` on `yt-dlp`, 429/412 on captions, while comments still succeed). `egress.json` `exit.via` routes `.youtube.com`, `youtu.be`, `.googlevideo.com`, `.ytimg.com`, `.ggpht.com`, `.youtube-nocookie.com`, and Hong Kong broadcaster domains through a dedicated ISP proxy (`EXIT_VIA_YYC_AI_ISP`; logged as `decision = 'allow:via'`).
- **Speech-to-text (`transcription`):** `POST http://model/v1/audio/transcriptions` backed by `qwen/qwen3-asr-1.7b` on ZDR endpoints. Managed skills `youtube` and `transcribe` instruct the agent to prefer original captions first, then split audio into < 30 s pause-aligned chunks.
- **Env var two-place rule:** Every `${VAR}` referenced in `egress.json` routes or `exit.via[].proxyEnv` must exist in **both** `yyc/secrets.txt` (Secret `yyc-ai/egress`) **and** explicit `env:` entries in `yyc/deploy/egress/egress.yaml` (no `envFrom`). `check_deploy.py` item 8 enforces this.

---

## 4. Sandbox fabric, gateway, and JuiceFS

- **Host & sandbox sizing:** `m7i.xlarge` hosts (15.33 GiB RAM, 1 GiB reserve, 220 GiB gp3 disk) hold 2 sandboxes each (1 vCPU, 7 GiB RAM, 100 GiB scratch `tmpGiB`). `check_deploy.py` item H keeps `maxActive`, `maxHosts`, `tmpGiB`, and `diskGiB` consistent.
  - When changing `tmpGiB` or `diskGiB`, roll in order: aviary pin (new AMI) → `diskGiB` → `tmpGiB`, then `hermit-admin.sh retire` existing hosts so newly launched hosts pick up the new launch template version.
- **Per-person sandbox caps (`maxActiveByPerson` & `notifyPersonLimit`):** Prevents automated e2e test accounts from exhausting the shared pool (e.g. cap test bot at 3 live sandboxes with `"notifyPersonLimit": {"<bot>": false}` so intentional test-cap refusals stay out of `recent.failedStarts`). Automated tests must also delete their conversations in a `finally` block so sandboxes release immediately with reason `deleted`.
- **Gateway routing & LoadBalancer pitfalls:**
  - **KubeSpan override rule (`hermit-overlay-route`):** Every cluster node running `hermit` needs `ip rule pref 997 to 10.202.0.0/15 lookup main`. Without it, Talos KubeSpan (rule 32500) can keep routing `10.202.0.1` into the mesh even after an old gateway node is gone, causing `hermit` to see `reachable: false` while AWS hosts stay connected.
  - **Hetzner firewall by server ID:** Apply firewall `yyc-sandbox-gateway` by server ID (not label selector) before powering on a new gateway VM; label-based firewalls may fail to attach when a server receives its public interface later.
  - **Single-Service two-port LoadBalancer (`egress-lb`):** On Hetzner Cloud, private LoadBalancers count toward the account primary-IP limit and `hcloud-ccm` supports one Service per LB. `egress-lb` (`10.0.0.50`) shares one Service across `egress` (`:3128`) and `pg-forward` (`:5432`) via a shared pod label and distinct named `targetPort`s (checked by `check_deploy.py` item L).
  - **Gateway maintenance:** `gateway.sh setup` or restarting `sandboxd.service` does not drop active sandbox packets (kernel data plane persists). Any work that reboots or replaces `yyc-sbx-gw1` must run through `hermit-admin.sh gateway-maintenance --node-work "<cmd>"` (keep the `kubectl port-forward` to `svc/hermit` alive; if the runbook exits leaving sandboxes disabled, re-enable with `hermit-admin.sh enable`).
- **Gateway health check:** Each `hermit` replica probes the gateway directly on each tick before any DB work, so a stalled Postgres never masquerades as a dead gateway on `/ops/`. Verify the gateway directly with `yyc/infra/gateway.sh status` or `yyc/infra/gateway.sh ssh journalctl -u sandboxd`.

---

## 5. YYC Drive & Herald

- **YYC Drive (`drive/`):**
  - Edge Worker (`yyc-drive`) serves static assets and handles sign-in/settings/capabilities directly at the edge, forwarding only `/dav/` and `/data/` through the tunnel (`drive.yyc-internal.com`). Previews (1-frame JPEG via ffmpeg, max 2 concurrent per pod) are edge-cached by ETag.
  - Files live in JuiceFS folder `drive/` (PV `drive-jfs`, uid/gid `1000`, `TrashDays = 30`) and are bind-mounted into every sandbox at `/drive` (`hermit.json` `sandbox.drive`; `check_deploy.py` item F keeps Drive and sandbox paths in sync).
  - **Cloudflared keep-alive 502 pitfall:** Any HTTP server behind `cloudflared` must drain/read request bodies (bounded) before sending a response; answering early causes `hyper` to close the idle socket while `cloudflared` reuses it for a subsequent POST, surfacing as intermittent `502` / "access denied" (~1 in 140 loads).
- **Herald (`crates/herald`):**
  - Creates private Telegram broadcast channels via an ephemeral Telegram user-account session (connected only during creation so two replicas never share an active MTProto session) and posts via the Bot API, both through the cluster `socks` pool.
  - Channel handles are HMAC-signed (`HERALD_HANDLE_KEY`) to the creating conversation; `herald` holds no database state.
  - Uploads stream directly (`≤ 50 MB` document, `≤ 10 MB` photo) inside 64 MiB pods (`egress` timeout 330 s, `herald` drain 310 s / grace 330 s).
  - If `herald` exits with code `78` (logged out), re-authenticate with `herald login <phone>` through `HERALD_SOCKS`, update `YYC_HERALD_TELEGRAM_SESSION`, re-seal `yyc-ai/herald`, and bump `yyc/secrets-rev`.

---

## 6. Debugging, tracing, and database pitfalls

- **Structured logs:** `pigeon`, `magpie`, `hermit`, `egress`, and `tools` emit JSON lines keyed by `conversation`, `person_key`, `request`, `turn`, `sandbox` (never emails or message content).
- **End-to-end conversation trace:**
  ```bash
  KUBECONFIG=<kubeconfig> python3 yyc/infra/trace.py <conversation-id> [--since 6h] [--content] [--json]
  ```
  Requires `YYC_TOKEN_ADMIN_MAGPIE`, `YYC_TOKEN_ADMIN_HERMIT`, and `YYC_TOKEN_ADMIN_EGRESS` in env.
- **Inspecting events & transcripts:**
  - `magpie` admin routes require both `Authorization: Bearer $YYC_TOKEN_ADMIN_MAGPIE` and `Aviary-Admin: <admin-email>` (an address listed in `admins` of `YYC_CATALOGUE_JSON`).
  - `yyc/infra/conv-events.py --list` / `conv-events.py <conversation-id>` reads paginated events through a `kubectl -n yyc-ai port-forward svc/magpie 18081:80`.
  - Raw transcript UI: `https://<ai-host>/raw/<conversation-id>` (admin-only, audited; supports both Claude Code and Qwen Code transcripts).
  - Released sandbox console (last 64 KiB): `hermit-admin.sh log <sandbox-id>`.
- **Schedules (`GET /v1/admin/schedules`):** Lists non-deleted schedules with `state`, `next`, `until`, and last 10 runs (`schedule_runs` in `magpie-pg`). A repeating rule reaching `until` transitions to `done` and leaves the UI panel after 24 h. Only a conversation's own sandbox can mutate its schedules.
- **Postgres NUL-byte sanitization:** Postgres rejects NUL bytes in `text` (`22021`) and `\u0000` in `jsonb` (`22P05`). `magpie` replaces NUL bytes with `U+FFFD` across events, rows, live frames, and `blobs.preview` before insert.
- **Resealing secrets:** Re-seal with `seal.py`, bump the consuming Deployment's `yyc/secrets-rev` annotation in `yyc/deploy/kustomization.yaml`, commit, and push. Note that pods can start before the Sealed Secrets controller finishes decrypting an updated SealedSecret; verify the live Secret after rollout. Remember `seal.py --stdin KEY` expects the **Kubernetes Secret key name**, not the source env-var name.
- **Caller errors vs service errors on `/ops/`:** HTTP `400/404/405/409/413/415/422` from `tools` or sandbox routes are counted as `recent.callerErrors` (excluded from health verdicts); `5xx` counts as failed. Failed calls record `reason` and `asked` (≤ 300 chars) so `/ops/` links directly to `/raw/<id>`.

---

## 7. Mobile apps & PWA install

- **iOS (`app-ios.yml`):** Built from `app/packages/app`, signed in the cloud from an unsigned archive (`ASC_KEY_ID`, `ASC_ISSUER_ID`, `ASC_PRIVATE_KEY` in GitHub environment `release`), uploaded to TestFlight. Sign-in uses `GET /api/jarvis/app-signin?state=...` → `302 <appScheme>://signed-in?state=...#token=<CF_Authorization>` stored in Keychain.
- **Android APK (`app-android.yml`):** Signed arm64 APK staged to R2 `pending/<run>.apk` (1-day lifecycle expiration) and promoted to `/apps/android.apk` (served by Worker `yyc-ai-apps` behind Access) only after the foldable emulator test passes. Note: the Android upload keystore must be preserved to sign in-place updates for the same application ID.
- **Android Chrome WebAPK (`app-web-install.yml`):** Keep `yyc/deploy/branding/manifest.json` `theme_color` set to `#ffffff` (Chrome ignores page `theme-color` brighter than ~`#eeeeee` and falls back to manifest `theme_color`, so a dark manifest value produces a dark status bar over the light theme; checked by `check_deploy.py` item B).
- **Local UI testing & touch targets:** Every mobile control must be ≥ 44 px (`app/scripts/touch-targets/check.mjs` walks all screens against a local `pigeon` stand-in on a 390 px viewport). Run `npm ci && npm run build:app-deps` before running targeted `vitest` files locally.
