# Reproducing YYC AI (+ YYC Drive) on a Separate Cluster

All source code, Dockerfiles, Kubernetes manifests, and helper scripts for YYC AI and YYC Drive are public in `DE0CH/aviary` and `DE0CH/yyc-code`. A clean, independent deployment can be stood up on a separate cluster by supplying your own cloud accounts, secrets, domain, and registry.

For the underlying Kubernetes cluster (`yyc-talos`), shared Postgres (`pg` + `magpie-pg`), NAT/WARP egress box, and Cloudflare OpenTofu bootstrap, see **`DE0CH/yyc-code` `news-stream/deploy/REPRODUCE.md`** first.

---

## 1. Required external accounts & resources

### Minimum viable YYC AI + YYC Drive stack

| Component | What you need |
|---|---|
| **Kubernetes cluster** | Talos (or any K8s cluster) with CloudNativePG, Bitnami Sealed Secrets, JuiceFS CSI, and a private network reaching the sandbox gateway and egress LoadBalancer. |
| **PostgreSQL** | Two CNPG clusters (or databases): `magpie-pg` (database `magpie` with `pgvector`) and `pg` (databases `hermit`, `egress`, `tools`, `jfs_yyc_ai`). |
| **Object storage (S3-compatible)** | Two private buckets (Hetzner Object Storage `fsn1`, AWS S3, or equivalent): one for JuiceFS (`yyc-ai-files`, prefix `yyc-ai/`, holds `ws/<conversation>` and `drive/`) and one for Magpie content-addressed blobs (`yyc-ai-magpie`). |
| **AWS account (sandboxes)** | Region `eu-central-1` (or your chosen region): EC2 quota for `m7i.xlarge` hosts (e.g. 32 vCPUs for 5 hosts), a VPC + subnet + S3 Gateway VPC Endpoint, an S3 bucket for sandbox images (`fabric.aws.imageBucket`), launch template `hermit-host`, and two IAM users/roles: `hermit-scaler` (EC2 launch/describe/terminate) and `hermit-ami-ci` (EC2 builder + AMI + S3 image publish). |
| **Sandbox gateway VM** | One plain Linux server outside the Kubernetes cluster (e.g. Hetzner `cx23`, Ubuntu) attached to the cluster's private network with a public IPv6 (or IPv4) address and firewall allowing UDP `51821` (WireGuard) and ICMP. Runs `sandboxd` in gateway mode via systemd. |
| **Cloudflare account** | One domain/zone, Cloudflare Tunnel (`yyc-ai-pigeon`), Cloudflare Access (Zero Trust Free; e-mail OTP + optional Google/Microsoft Entra OIDC), and Workers Paid (for the `yyc-drive` edge Worker and optional `yyc-ai-apps` R2 APK Worker). |
| **Model provider** | OpenRouter account + API key (with Zero Data Retention guardrail) and/or Google Cloud Vertex AI project + service account (`roles/aiplatform.user`). |
| **Container registry** | Public or private OCI registry (e.g. GHCR) hosting images built from this repo: `pigeon`, `magpie`, `hermit`, `herald`, `sandboxd`, `pigeon-app`, `egress`, `yyc-drive`, and `hermit-sandbox`. |

### Optional integrations (disable or omit routes in `egress.json` / `tools.json` if unused)

- **Vertex AI (Gemini 4 + Nano Banana 3 image generation):** GCP project with Vertex AI API enabled, a service account with `roles/aiplatform.user` (`VERTEX_SERVICE_ACCOUNT_JSON`), and a monthly billing spend-cap budget as a backstop.
- **BytePlus ModelArk (Seedance video generation):** ModelArk Singapore API key (`BYTEPLUS_ARK_API_KEY`).
- **Tools API (`tools.json`):** Exa API key (`EXA_API_KEY`), TikHub API key (`TIKHUB_API`), AnyAPI key (`ANYAPI_API_KEY`), and `yyc-mcp` (`YYC_MCP_TOKEN`) if running NewsWatch.
- **YouTube / regional video downloads (`exit.via`):** A dedicated ISP/residential HTTP proxy (`EXIT_VIA_YYC_AI_ISP`) so video fetches bypass datacenter/WARP bot blocks.
- **Feishu files (`feishu-files` route):** `feishu-index` service from `DE0CH/yyc-code`.
- **Labels (`labels` route):** `labels` Cloudflare Worker from `DE0CH/yyc-code` + Access service token (`LABELS_AI_CLIENT_ID/_SECRET`).
- **Telegram broadcast channels (`herald`):** A dedicated Telegram user account (for channel creation via `herald login`) plus a BotFather bot token (for posting).
- **Mobile apps:** Apple Developer / App Store Connect API key (`ASC_*`) for TestFlight iOS builds; an Android upload keystore (`YYC_ANDROID_UPLOAD_KEYSTORE`) + Cloudflare R2 bucket (`yyc-ai-apps`) for signed APK distribution.

---

## 2. Decoupling from YYC and Jarvis 4 defaults

Before applying manifests to a separate cluster, fork or branch `DE0CH/aviary` and update these instance-specific values:

1. **Container images:** Build every image from this repository (`images/sandbox/Dockerfile`, `crates/`, `app/`, `egress/`, `drive/`) and push to your own registry. Note that `ghcr.io/de0ch/hermit-sandbox` is private; point `yyc/deploy/kustomization.yaml` and `yyc/deploy/hermit/hermit.json` (`sandbox.image`) at your own registry.
2. **Deploy workflow (`deploy.yml`):** In this repository, `.github/workflows/deploy.yml` deploys Jarvis Chat first (pushing to `DE0CH/jarvis4`) and then deploys YYC AI via `yyc-apply` through Cloudflare Access tunnel `k8s-deploy.yyc-internal.com`. On a standalone cluster:
   - Either trim `deploy.yml` to drop the `jarvis` job and point `yyc` at your own cluster's API / deploy tunnel,
   - Or render and apply directly with `aviary-deploy yyc` + `yyc-apply` (or `kustomize build yyc/deploy | kubectl apply -f -`).
3. **Configuration files to customize:**
   - `yyc/deploy/hermit/hermit.json`: update `product`, `signIn.access` (`teamDomain` and Access app `audience`), `signIn.appScheme`, `sandbox.maxActiveByPerson` / `notifyPersonLimit`, `fabric.gateway.endpoint` (your gateway VM's public IP:51821), `fabric.egressTarget` (your private LoadBalancer IP, e.g. `10.0.0.50`), `fabric.aws` (`region`, `launchTemplate`, `imageBucket`, `subnet`, `maxHosts`), and `ops.podNodePrefix`.
   - `yyc/deploy/hermit/gateway-host.json`: update private/overlay CIDRs and egress target IP to match your cluster.
   - `yyc/deploy/egress/egress.json`: update `vertex.project`, `routes` (remove or repoint `labels`, `feishu-files`, `code`, `image`, `seedance`), `budget`, `exit.socks`, and `exit.via`.
   - `yyc/deploy/tools/tools.json`: update `upstreams` (remove `yyc-mcp` if not running NewsWatch).
   - `yyc/deploy/branding/`: replace logos, icons, and `manifest.json` with your own branding (keep `theme_color: "#ffffff"` for Android WebAPK light-mode status bars).
   - `yyc/deploy/drive/edge.json` and `yyc/deploy/drive/drive.yaml`: keep `DRIVE_NAME` matching `--name`.
   - `yyc/deploy/hermit/juicefs.yaml`, `yyc/deploy/drive/drive.yaml`, and `yyc/deploy/magpie.yaml`: update S3 endpoints/bucket names if not using Hetzner `fsn1`.
   - `yyc/deploy/network.yaml` and `yyc/deploy/bridges.yaml`: remove migration bridge placeholders if all services run in one cluster, and match CIDRs (`10.0.0.0/16`, `10.210.0.0/16`, `10.202.0.0/15`).
   - `yyc/deploy/egress/egress.yaml` (`Service/egress-lb`): if not on Hetzner Cloud, replace `load-balancer.hetzner.cloud/*` annotations with your cloud's internal LoadBalancer annotations (serving ports `3128` for egress and `5432` for `pg-forward`).

---

## 3. Secrets, PKI, and the access catalogue

SealedSecrets in `yyc/deploy/sealed/` cannot be decrypted on another cluster. Generate fresh values and seal them to your new cluster's Sealed Secrets certificate:

1. **Create the access catalogue** (never commit plaintext):
   ```json
   {
     "users": ["@example.com", "bot@example.com"],
     "admins": ["admin@example.com"]
   }
   ```
   Export it as `YYC_CATALOGUE_JSON` (and set it in GitHub Actions environments `checks` and `yyc-ai`, plus Cloudflare OpenTofu's `catalogue` variable).
2. **Generate internal keys, DB URLs, and fabric PKI:**
   `yyc/infra/make-keys.py` generates all random pair tokens (`YYC_TOKEN_*`), signing keys (`YYC_PIGEON_*`, `YYC_HERMIT_TOKEN_KEYS`), derived Postgres URLs (`--derived`), host JuiceFS meta URL (`--hosts-meta`), and the WireGuard key + mTLS CA/certs for the fabric (`--fabric <path-to-aviary>`).
   - Note on Postgres TLS query params (`--derived`): Rust clients (`magpie`, `hermit`) use `sslmode=require`; Node.js clients (`egress`, `tools` using `node-postgres`) use `sslmode=no-verify` against CloudNativePG's self-signed CA.
3. **Supply external credentials** matching `yyc/secrets.txt` in your environment (OpenRouter, S3, AWS scaler IAM, Cloudflare tunnel token, optional Vertex/BytePlus/Exa/TikHub/AnyAPI/ISP proxy/Herald/Labels).
4. **Seal every Secret to your cluster's public cert:**
   ```bash
   # Fetch your cluster's Sealed Secrets public certificate
   kubectl get --raw /api/v1/namespaces/kube-system/services/sealed-secrets-controller:http/proxy/v1/cert.pem \
     > /path/to/sealed-secrets-cert.pem

   # Seal all Secrets listed in yyc/secrets.txt
   python3 <yyc-code>/infra/seal.py --root . --map yyc/secrets.txt --cert /path/to/sealed-secrets-cert.pem --all
   ```
   (Or, if you prefer not to use Bitnami Sealed Secrets, create standard Kubernetes Secrets matching the exact names and keys in `yyc/secrets.txt`.)

---

## 4. Infrastructure bootstrap sequence

Follow this order on a blank cluster:

1. **Cluster & databases up first:** Ensure `yyc-talos` (or your K8s cluster), namespaces `yyc-ai`, `yyc-ai-fabric`, `db`, `yyc-deploy`, CloudNativePG clusters `magpie-pg` and `pg` (with `pgvector` enabled on `magpie`), JuiceFS CSI driver, and the `egress/socks` DaemonSet are running (`DE0CH/yyc-code` `news-stream/deploy/REPRODUCE.md`).
2. **Format the JuiceFS volume:** Initialize the `yyc-ai` JuiceFS volume against `jfs_yyc_ai` in `pg` and your S3 bucket (`yyc-ai-files`), with `--trash-days 30` (keeps deleted Drive/workspace files for 30 days). After mounting, run `yyc/oneshot/jfs-owner.yaml` once so `/jfs/ws` and `/jfs/drive` are owned by `1000:1000`.
3. **Provision the sandbox gateway VM (`yyc-sbx-gw1` equivalent):**
   - Create a plain Linux server attached to the cluster's private network (e.g. `10.0.0.8`), with a Hetzner (or cloud) firewall applied **by server ID** allowing only UDP `51821` and ICMP publicly (SSH and `:7443` private-network only).
   - Add a private-network route `10.202.0.0/15 -> <gateway-private-ip>`.
   - Run `yyc/infra/gateway.sh setup --keys` (providing `YYC_HERMIT_GATEWAY_WG_KEY`, `YYC_HERMIT_FABRIC_GATEWAY_CERT/_KEY`, `YYC_HERMIT_FABRIC_CA` in env) to install `sandboxd` in gateway mode, WireGuard, and fixed nftables/routing rules.
4. **Provision AWS sandbox fabric:**
   - Create the S3 image bucket (`fabric.aws.imageBucket`) and an S3 Gateway VPC Endpoint in your target VPC/subnet so EC2 hosts pull sandbox images with zero NAT/egress charges.
   - Ensure the EC2 launch template (`hermit-host`) and security group allow outbound UDP `51821` to the gateway's public address.
   - Run `fabric-aws sync` (`crates/fabric-aws`) with `HERMIT_AMI_AWS_*` credentials to upload the sandbox image to S3 and bake the initial AMI (~15 min).
5. **Reconcile OpenRouter guardrail (if using OpenRouter):**
   Run `python3 yyc/infra/openrouter.py /tmp/or --reconcile` (or initial creation without `--reconcile`) with `YYC_OPENROUTER_MANAGEMENT_KEY` **before** deploying, so OpenRouter's key guardrail permits every chat, small, title, embedding, and transcription model in `egress.json`.
6. **Deploy Kubernetes workloads:**
   Apply `yyc/deploy/` (via `yyc-apply` or `kustomize build` + `kubectl apply`), ensuring `hermit-overlay-route` DaemonSet runs on every cluster node in the private network (adds `ip rule pref 997 to 10.202.0.0/15 lookup main` ahead of KubeSpan).
7. **Deploy Cloudflare resources & edge Workers:**
   - Apply OpenTofu (`DE0CH/yyc-code` `news-stream/deploy/cloudflare/tofu/`) for DNS records, tunnel `yyc-ai-pigeon`, Access apps ("YYC AI (staff)" covering `/api`, `/paseo-ws`, `/ops` only; "YYC Drive" covering the whole drive host; optional "YYC AI apps" for Android APK).
   - Deploy the `yyc-drive` Worker from the built `yyc-drive` image's `/srv/edge` bundle.
   - If distributing Android APKs, create the R2 bucket `yyc-ai-apps` with a 1-day lifecycle expiration rule on prefix `pending/` and deploy `DE0CH/yyc-code` `apps/`.

---

## 5. Post-deploy verification

1. **All Deployments healthy:**
   ```bash
   kubectl -n yyc-ai rollout status deploy/pigeon deploy/magpie deploy/hermit deploy/egress deploy/tools deploy/herald deploy/drive deploy/cloudflared
   ```
2. **Gateway reachable:** `yyc/infra/gateway.sh status` reports `sandboxd` active and WireGuard up; `/ops/` (or `GET /ops/snapshot` on `svc/hermit`) shows `health.state == "ok"` and gateway reachable.
3. **ZDR guard:** `python3 yyc/tests/test_zdr.py` passes against `yyc/deploy/egress/egress.json`.
4. **Live chat & Drive e2e:** Sign in via Access to `https://<your-ai-host>`, confirm `/api/jarvis/me` returns 200, send one chat turn (verifying sandbox boot, JuiceFS mount, and model reply), verify `/` slash-command completion, and confirm `https://<your-drive-host>` loads from the edge Worker and lists `/drive`. Delete test conversations afterwards so test sandboxes release immediately.
