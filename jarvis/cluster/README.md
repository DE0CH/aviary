# Jarvis 4 Talos Cluster Design (YYC AI & Kam Yee Parity)

Brings Jarvis 4 onto the **exact same Kubernetes cluster stack** as YYC AI (`yyc/cluster`) and Kam Yee (`kamyee/cluster`):
- **OS & CNI:** Talos Linux + Cilium (eBPF, L3/L4 NetworkPolicies, `kube-apiserver` entity policies)
- **Secrets:** SealedSecrets (no FluxCD, no SOPS/age split)
- **Deploy path:** `jarvis-deploy` namespace runs a dedicated `cloudflared` TCP tunnel to `kubernetes.default.svc:443`; GitHub Actions authenticates via **GitHub OIDC** (`gha:<repo-env>`) and applies directly with `yyc-apply` — identical to `yyc` and `kamyee` in `.github/workflows/deploy.yml`.

## One Cluster, Clean Namespace + Repo + RBAC Isolation

All of Deyao's workloads live on **one Talos cluster** in separate namespaces with per-repo GitHub OIDC RBAC so no repo can touch another repo's namespace:

| Namespace | Owning Repo | GitHub OIDC Identity | Workloads |
|---|---|---|---|
| **`jarvis-chat`** | `DE0CH/aviary` (`jarvis/deploy/`) | `gha:aviary-jarvis` | `pigeon`, `magpie`, `hermit`, `egress`, `cloudflared` (`chat.deyaochen.com`) |
| **`jarvis4-kernel`** | `DE0CH/jarvis4` (`k8s/cluster/kernel/`) | `gha:jarvis4-kernel` | `notary`, `notarizer`, `mover`, `merger`, `spawner`, `identity`, `gullible`, `minter`, `secrets` (blue/green) |
| **`deyao-services`** | `DE0CH/deyao-ai` (`k8s/`) | `gha:deyao-services` | `dsh-web`, `search`, `icloud-index`, `cloudflared` (personal apps) |
| **`db`** | Cluster infra (`jarvis/cluster/`) | `gha:jarvis-cluster` | CloudNativePG Postgres cluster (`chat-db`, per-service DBs & credentials) |
| **`jarvis-deploy`** | Cluster infra (`jarvis/cluster/`) | `gha:jarvis-cluster` | Isolated `cloudflared` TCP deploy tunnel for `yyc-apply` |

### Cross-namespace traffic (enforced by Cilium NetworkPolicies)
- `jarvis-chat/egress` → `jarvis4-kernel/secrets:8080` (pluggable Vault `/aviary/*` API; `secrets` keeps `egress: none`).
- `jarvis-chat/{magpie,hermit,egress}` → `db/chat-db:5432` (Postgres).
- `deyao-services/*` → completely isolated from `jarvis4-kernel` and `jarvis-chat`.

## Cutover Steps (from legacy `jarvis2-cluster` k3s+Flux)
1. Provision Talos nodes on Hetzner (matching `yyc/cluster` & `kamyee/cluster` patches) with OIDC authenticator rules for `gha:aviary-jarvis`, `gha:jarvis4-kernel`, `gha:deyao-services`, `gha:jarvis-cluster`.
2. Apply [namespaces-and-rbac.yaml](namespaces-and-rbac.yaml), CloudNativePG, SealedSecrets, and `jarvis-deploy` tunnel.
3. Dump/restore `chat-db` Postgres from `jarvis2-cluster` → `db/chat-db` (zero data loss, all conversations preserved).
4. Seal `jarvis/deploy/sealed/*.yaml`, `jarvis4-kernel` secrets, and `deyao-services` secrets to the new cluster's SealedSecrets public key.
5. Flip Cloudflare Tunnel / DNS (`chat.deyaochen.com`, `jarvis4.deyaochen.com`, personal apps) and switch `deploy.yml`'s `jarvis` job to the exact same `yyc-apply` path as `yyc` and `kamyee`.
6. Decommission `jarvis2-cluster` (k3s) once `jarvis-e2e` is green on the Talos cluster.
