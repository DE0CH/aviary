#!/usr/bin/env bash
# Prepares an Ubuntu 24.04 VM as a sandbox host of hermit's fabric (crates/sandboxd/docs/HOST.md). Idempotent: run it
# again to upgrade sandboxd or runsc (the DE0CH/gvisor fork); running sandboxes are not touched (sandboxd restarts with
# KillMode=process, runsc sandboxes live in their own cgroups).
#
# Usage (as root, from a copy of aviary's fabric/: host/ and bin/sandboxd side by side; host/fetch-sandboxd.sh puts the
# released binary into bin/):
#   setup.sh hub   [image ref]   a hub that also runs sandboxes: installs the host.json it is given (SBX_HOST_JSON),
#                                starts sandboxd (a gateway is not a hub: gateway-setup.sh, or the pod images/sandboxd)
#   setup.sh burst [image ref]   an AWS image (AMI) bake: everything but host.json, which each instance gets from its
#                                user data at first boot (sbx-userdata.service)
# Environment:
#   GV           DE0CH/gvisor release tag (required: the deployment's pin, hermit.json fabric.runsc)
#   hub: SBX_HOST_JSON (required) the hub's host.json with the deployment's addresses (role hub; wgAddress, hostCidr,
#        controlCidr, sandboxCidr, egressVip, podCidr, privateGateway, reserveMemory: crates/sandboxd/docs/HOST.md
#        "host.json"); `tls` and `registryConfigDir` are filled in with the files below unless it names its own.
#        TLS files in /etc/sbx/tls/{ca.crt,host.crt,host.key} (installed beforehand); a registry login for private
#        images in /etc/sbx/docker/config.json (beforehand)
#   bake: REGISTRY_AUTH_FILE  a docker config.json used only while pre-pulling the image, then deleted
set -euo pipefail
ROLE=${1:?hub or burst}; IMAGE=${2:-}
if [ "$ROLE" = hub ]; then
  [ -s "${SBX_HOST_JSON:?hub: the host.json to install}" ] || { echo "missing $SBX_HOST_JSON" >&2; exit 1; }
fi
GV=${GV:?the DE0CH/gvisor release (hermit.json fabric.runsc)}
CRANE_VERSION=0.20.6
here=$(cd "$(dirname "$0")" && pwd)
export DEBIAN_FRONTEND=noninteractive

apt-get -qq update || apt-get -qq update
apt-get -qq install -y jq nftables wireguard-tools zstd curl iproute2 ca-certificates logrotate rsync >/dev/null
systemctl disable --now nftables.service >/dev/null 2>&1 || true   # sandboxd owns its tables; no flush at boot

# the Node sandboxd's leftovers (sandboxd is a static Rust binary now)
rm -rf /opt/node /opt/sandboxd /opt/sandboxd.old

# gVisor: the fork's release tarball (runsc + its sidecars in gvisor-bin/), checked against SHA256SUMS
if [ "$(cat /usr/local/bin/gvisor-bin/.release 2>/dev/null)" != "$GV" ]; then
  t=$(mktemp -d); u=https://github.com/DE0CH/gvisor/releases/download/$GV
  curl -fsSL -o "$t/gvisor.tar.zstd" "$u/gvisor.tar.zstd"; curl -fsSL -o "$t/SHA256SUMS" "$u/SHA256SUMS"
  (cd "$t" && grep ' gvisor.tar.zstd$' SHA256SUMS | sha256sum -c --quiet)
  mkdir -p "$t/x"; tar --zstd -xf "$t/gvisor.tar.zstd" -C "$t/x"
  install -m755 "$t/x/runsc" "$t/x/containerd-shim-runsc-v1" /usr/local/bin/
  rm -rf /usr/local/bin/gvisor-bin.new; mkdir -p /usr/local/bin/gvisor-bin.new
  install -m755 "$t/x/gvisor-bin/"* /usr/local/bin/gvisor-bin.new/
  echo "$GV" > /usr/local/bin/gvisor-bin.new/.release
  rm -rf /usr/local/bin/gvisor-bin; mv /usr/local/bin/gvisor-bin.new /usr/local/bin/gvisor-bin; rm -rf "$t"
fi

if [ "$(crane version 2>/dev/null)" != "$CRANE_VERSION" ]; then
  curl -fsSL "https://github.com/google/go-containerregistry/releases/download/v$CRANE_VERSION/go-containerregistry_Linux_x86_64.tar.gz" | tar -xz -C /usr/local/bin crane
fi

# JuiceFS (crates/sandboxd/docs/HOST.md "Storage"): the sandboxes' /workspace, mounted at /var/lib/sbx/jfs by
# sbx-jfs.service from /etc/sbx/juicefs.env (META_URL without the password, META_PASSWORD; the bucket's keys are in the
# volume's metadata). No --writeback: after a live migration the destination host must see every write. Root on the
# host acts as uid 1000 there (--root-squash 1000:1000), so every file a sandbox or sandboxd makes belongs to the
# sandbox user (hermit spec 15.4).
JFS=${JFS:-1.4.1}
if ! juicefs version 2>/dev/null | grep -q "version $JFS"; then
  t=$(mktemp -d)
  curl -fsSL -o "$t/jfs.tgz" "https://github.com/juicedata/juicefs/releases/download/v$JFS/juicefs-$JFS-linux-amd64.tar.gz"
  curl -fsSL -o "$t/sums" "https://github.com/juicedata/juicefs/releases/download/v$JFS/checksums.txt"
  (cd "$t" && grep "juicefs-$JFS-linux-amd64.tar.gz" sums | sed 's/  .*$/  jfs.tgz/' | sha256sum -c - >/dev/null)
  tar -xzf "$t/jfs.tgz" -C "$t" juicefs && install -m755 "$t/juicefs" /usr/local/bin/juicefs; rm -rf "$t"
fi
cat > /etc/systemd/system/sbx-jfs.service <<'EOF'
[Unit]
Description=JuiceFS: the sandboxes' /workspace (/var/lib/sbx/jfs)
# after sandboxd: the metadata store (Postgres in the cluster) is reached over sandboxd's WireGuard (wg0)
After=network-online.target sbx-userdata.service sbx-nvme.service sandboxd.service
Wants=network-online.target
ConditionPathExists=/etc/sbx/juicefs.env
# keeps remounting however often juicefs exits
StartLimitIntervalSec=0
[Service]
Type=simple
EnvironmentFile=/etc/sbx/juicefs.env
ExecStartPre=/bin/mkdir -p /var/lib/sbx/jfs /var/cache/sbx-jfs
# sandboxd makes wg0 and its routes within a second or two of starting; a connect before them would go out the VPC's
# default route and hang until the TCP timeout (~2 min). The wait is for a route sandboxd itself adds (a burst host's
# control_cidr, the hub's sandbox_cidr), not the kernel's connected route, which appears at `link up` before the route
# to the control network. Up to 30 s, then mount anyway (a host without wg0 routes).
ExecStartPre=/bin/sh -c 'for i in $(seq 300); do ip route show dev wg0 2>/dev/null | grep -qv "proto kernel" && exit 0; sleep 0.1; done; exit 0'
ExecStart=/bin/sh -c 'exec /usr/local/bin/juicefs mount --no-usage-report --cache-dir /var/cache/sbx-jfs --cache-size 4096 --max-uploads=64 --open-cache 0 --root-squash 1000:1000 "$META_URL" /var/lib/sbx/jfs'
# started = mounted. No sandbox goes to a host before its mount is there: sandboxd reports it (GET /v1/host
# jfsMounted), the scaler keeps the host booting (and an active one out of placement) while it is false, and a
# sandbox create waits up to 30 s for it (crates/sandboxd/docs/HOST.md)
ExecStartPost=/bin/sh -c 'for i in $(seq 1200); do mountpoint -q /var/lib/sbx/jfs && exit 0; sleep 0.1; done; exit 1'
TimeoutStartSec=150
ExecStop=/bin/umount -l /var/lib/sbx/jfs
Restart=always
RestartSec=2
[Install]
WantedBy=multi-user.target
EOF

# sandboxd: one static binary (crates/sandboxd/docs/MEMORY.md); replaced atomically, the running one keeps its inode
[ -x "$here/../bin/sandboxd" ] || { echo "missing $here/../bin/sandboxd (host/fetch-sandboxd.sh)" >&2; exit 1; }
install -m755 "$here/../bin/sandboxd" /usr/local/bin/sandboxd.new && mv /usr/local/bin/sandboxd.new /usr/local/bin/sandboxd

install -d -m 700 /etc/sbx /etc/sbx/tls /var/lib/sbx /var/lib/sbx/images /var/log/sbx
[ -s /etc/sbx/wg.key ] || (umask 077; wg genkey > /etc/sbx/wg.key)

# systemd-networkd must leave sandboxd's routes alone (it drops routes it didn't make when it restarts; sandboxd also
# re-makes them within 10 s)
mkdir -p /etc/systemd/networkd.conf.d
printf '[Network]\nManageForeignRoutes=no\nManageForeignRoutingPolicyRules=no\n' > /etc/systemd/networkd.conf.d/50-sbx.conf

cat > /etc/sysctl.d/90-sbx.conf <<'EOF'
net.ipv4.ip_forward = 1
net.ipv4.conf.all.rp_filter = 0
net.ipv4.conf.default.rp_filter = 0
# each page a dirty-tracked sandbox writes during a pre-copy round can split a host mapping of its memory
vm.max_map_count = 262144
# keep normal working sets in RAM; use local NVMe swap only as a burst cushion when a sandbox hits memory.high
vm.swappiness = 10
EOF
sysctl -q -p /etc/sysctl.d/90-sbx.conf

# migration images live in RAM; a sandbox received by migration keeps its memory.img from here as its memory, so no
# cap below RAM (the sandboxes' cgroups limit their memory)
cat > /etc/systemd/system/run-sbx-ckpt.mount <<'EOF'
[Unit]
Description=sandboxd migration images (tmpfs)
[Mount]
What=sbx-ckpt
Where=/run/sbx/ckpt
Type=tmpfs
Options=size=100%,mode=700
[Install]
WantedBy=multi-user.target
EOF

# Memory isolation (crates/sandboxd/docs/HOST.md "Capacity"): sandboxd's unit (sandboxd, the runsc CLI calls and image pulls it
# runs, and runsc's per-sandbox runsc-fd-parking sidecars, ~8 KiB each) has a reservation and a hard cap, and the
# sandboxes' parent cgroup /sbx is capped at RAM minus the host reserve, so neither side can starve the other. Each
# sandbox's own cgroup (/sbx/<name>: sentry, gofer and the sandbox's memory) has the sandbox's limit. The limits sit on
# the unit itself, not a slice of its own: the fd-parking sidecars stay in the unit's cgroup across restarts
# (KillMode=process), so the unit could never move to another slice while sandboxes run. memory.min only protects
# as far as every ancestor does, hence the same reservation on system.slice.
rm -f /etc/systemd/system/sbx-host.slice
mkdir -p /etc/systemd/system/system.slice.d
cat > /etc/systemd/system/system.slice.d/50-sbx.conf <<'EOF'
[Slice]
MemoryMin=160M
EOF

cat > /usr/local/sbin/sbx-cgroup <<'EOF'
#!/bin/bash
# /sbx: the sandboxes' parent cgroup, capped at MemTotal - reserveMemory (host.json). A backstop: the controller
# places no more sandbox limits than that.
set -euo pipefail
cg=/sys/fs/cgroup/sbx
mkdir -p "$cg"
for c in cpu memory pids; do grep -qw "$c" /sys/fs/cgroup/cgroup.subtree_control || echo "+$c" > /sys/fs/cgroup/cgroup.subtree_control; done
echo "+cpu +memory +pids" > "$cg/cgroup.subtree_control"
total=$(( $(awk '/^MemTotal:/{print $2}' /proc/meminfo) * 1024 ))
reserve=$(jq -r '.reserveMemory // 1610612736' /etc/sbx/host.json)
echo $(( total - reserve )) > "$cg/memory.max"
EOF
chmod 755 /usr/local/sbin/sbx-cgroup

cat > /etc/systemd/system/sandboxd.service <<'EOF'
[Unit]
Description=sandboxd (hermit's sandbox host agent, crates/sandboxd/docs/HOST.md)
After=network-online.target run-sbx-ckpt.mount sbx-userdata.service sbx-nvme.service
Wants=network-online.target
Requires=run-sbx-ckpt.mount
ConditionPathExists=/etc/sbx/host.json

[Service]
Environment=PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
MemoryMin=160M
MemoryHigh=1024M
MemoryMax=1536M
# sandboxd splits its cgroup: daemon/ (itself: memory.min = memory.max = its budget, crates/sandboxd/docs/MEMORY.md) and
# helpers/ (the commands it runs, capped by limits.helperMemoryMaxMiB); systemd starts it in daemon/
Delegate=yes
DelegateSubgroup=daemon
LimitMEMLOCK=infinity
ExecStartPre=/usr/local/sbin/sbx-cgroup
ExecStart=/usr/local/bin/sandboxd
# sandboxes are runsc processes in their own cgroups (/sbx/<name>); a restart of sandboxd must never touch them
KillMode=process
Restart=always
RestartSec=2
LimitNOFILE=1048576

[Install]
WantedBy=multi-user.target
EOF

cat > /etc/logrotate.d/sbx <<'EOF'
/var/log/sbx/*.log /var/log/sbx/*.out {
  daily
  rotate 7
  maxsize 20M
  compress
  missingok
  notifempty
  copytruncate
}
EOF

if [ "$ROLE" = burst ]; then
  # AWS: each instance's host.json, TLS files and WireGuard key come from its user data (IMDSv2) at first boot
  cat > /usr/local/sbin/sbx-userdata <<'EOF'
#!/bin/bash
# Writes /etc/sbx/host.json, /etc/sbx/wg.key and /etc/sbx/tls/* from this instance's user data (JSON from the scaler).
set -euo pipefail
[ -s /etc/sbx/host.json ] && exit 0
tok=$(curl -fsS --max-time 2 --retry 30 --retry-all-errors --retry-delay 1 -X PUT -H 'X-aws-ec2-metadata-token-ttl-seconds: 300' http://169.254.169.254/latest/api/token)
ud=$(mktemp); chmod 600 "$ud"
curl -fsS --max-time 5 --retry 10 --retry-all-errors --retry-delay 1 -H "X-aws-ec2-metadata-token: $tok" http://169.254.169.254/latest/user-data > "$ud"
# a burst host fetches images by digest from imageSource (the gateway: http://<its wgAddress>:<imagePort>); sandboxd
# refuses a host.json without it at start, so it is checked here first, before the unit starts (docs/HOST.md)
if ! jq -e '.host.imageSource | type == "string" and startswith("http")' "$ud" >/dev/null; then
  echo "sbx-userdata: the user data's host has no imageSource (http://<gateway wgAddress>:<imagePort>)" >&2
  rm -f "$ud"; exit 1
fi
umask 077
jq -r .wgPrivateKey "$ud" > /etc/sbx/wg.key
jq -r .tls.ca "$ud" > /etc/sbx/tls/ca.crt
jq -r .tls.cert "$ud" > /etc/sbx/tls/host.crt
jq -r .tls.key "$ud" > /etc/sbx/tls/host.key
if jq -e .juicefs "$ud" >/dev/null; then
  { echo "META_URL=$(jq -r .juicefs.metaUrl "$ud")"; echo "META_PASSWORD=$(jq -r .juicefs.metaPassword "$ud")"; } > /etc/sbx/juicefs.env
fi
jq '.host + {tls: {ca: "/etc/sbx/tls/ca.crt", cert: "/etc/sbx/tls/host.crt", key: "/etc/sbx/tls/host.key"}, wgKeyFile: "/etc/sbx/wg.key"}' "$ud" > /etc/sbx/host.json
rm -f "$ud"
EOF
  chmod 755 /usr/local/sbin/sbx-userdata
  cat > /etc/systemd/system/sbx-userdata.service <<'EOF'
[Unit]
Description=sandboxd host configuration from EC2 user data
# IMDSv2 (169.254.169.254) is link-local IPv4; do not wait for network-online.target / IPv6 SLAAC
After=network.target
Before=sandboxd.service
ConditionPathExists=!/etc/sbx/host.json
[Service]
Type=oneshot
ExecStart=/usr/local/sbin/sbx-userdata
RemainAfterExit=yes
[Install]
WantedBy=multi-user.target
EOF
  cat > /usr/local/sbin/sbx-nvme <<'EOF'
#!/bin/bash
# Mounts an EC2 local NVMe instance store (e.g. m7id.xlarge's 237 GB NVMe) for sandbox scratch, JuiceFS cache, and a
# bounded swapfile cushion. Idempotent no-op when the host has no spare local NVMe disk.
set -euo pipefail
if ! mountpoint -q /mnt/sbx-nvme; then
  root_src=$(findmnt -no SOURCE / || true)
  root_disk=$(lsblk -no PKNAME "$root_src" 2>/dev/null || true)
  dev=""
  for d in /dev/nvme*n1; do
    [ -b "$d" ] || continue
    base=$(basename "$d")
    [ "$base" = "$root_disk" ] && continue
    # Skip any disk that already has partitions or mounts (EBS root or secondary data volumes)
    if lsblk -no MOUNTPOINT "$d" | grep -q . || [ "$(lsblk -no TYPE "$d" | wc -l)" -gt 1 ]; then
      continue
    fi
    # Prefer Amazon EC2 NVMe Instance Storage when model string is available
    model=$(cat "/sys/block/$base/device/model" 2>/dev/null || true)
    if [[ "$model" == *"Instance Storage"* ]] || [ -z "$dev" ]; then
      dev="$d"
      [[ "$model" == *"Instance Storage"* ]] && break
    fi
  done
  [ -n "$dev" ] || exit 0
  if ! blkid "$dev" >/dev/null 2>&1; then
    mkfs.ext4 -F -m 0 -E nodiscard -q "$dev"
  fi
  mkdir -p /mnt/sbx-nvme
  mount -o noatime,nodiratime,discard "$dev" /mnt/sbx-nvme
  install -d -m 700 /mnt/sbx-nvme/scratch /var/lib/sbx/scratch
  install -d -m 755 /mnt/sbx-nvme/jfs-cache /var/cache/sbx-jfs
  mountpoint -q /var/lib/sbx/scratch || mount --bind /mnt/sbx-nvme/scratch /var/lib/sbx/scratch
  mountpoint -q /var/cache/sbx-jfs || mount --bind /mnt/sbx-nvme/jfs-cache /var/cache/sbx-jfs
  echo "sbx-nvme: mounted $dev at /mnt/sbx-nvme -> /var/lib/sbx/scratch and /var/cache/sbx-jfs"
fi
# Bounded NVMe swap burst cushion so sandboxes hitting memory.high spill briefly to NVMe instead of triggering an
# instant host memcg OOM kill of the entire gVisor sentry before userspace memguard kills the runaway process group.
if ! swapon --show=NAME --noheadings 2>/dev/null | grep -Fxq /mnt/sbx-nvme/swapfile; then
  if [ ! -f /mnt/sbx-nvme/swapfile ]; then
    fallocate -l 8G /mnt/sbx-nvme/swapfile
    chmod 600 /mnt/sbx-nvme/swapfile
    mkswap -q /mnt/sbx-nvme/swapfile
  fi
  swapon /mnt/sbx-nvme/swapfile
  echo "sbx-nvme: activated 8 GiB NVMe swapfile at /mnt/sbx-nvme/swapfile"
fi
EOF
  chmod 755 /usr/local/sbin/sbx-nvme
  cat > /etc/systemd/system/sbx-nvme.service <<'EOF'
[Unit]
Description=Mount EC2 local NVMe instance store for sandboxd scratch and JuiceFS cache
DefaultDependencies=no
After=local-fs.target
Before=sandboxd.service sbx-jfs.service
[Service]
Type=oneshot
ExecStart=/usr/local/sbin/sbx-nvme
RemainAfterExit=yes
[Install]
WantedBy=multi-user.target
EOF
  rm -f /etc/sbx/wg.key   # per instance, from user data
fi

systemctl daemon-reload
systemctl enable -q run-sbx-ckpt.mount sandboxd.service sbx-jfs.service
[ "$ROLE" = burst ] && systemctl enable -q sbx-userdata.service sbx-nvme.service
systemctl start run-sbx-ckpt.mount

# pre-pull the sandbox image (unpacked once per digest; every sandbox shares it)
if [ -n "$IMAGE" ]; then
  if [ "$ROLE" = hub ]; then export DOCKER_CONFIG=/etc/sbx/docker; fi
  if [ -n "${REGISTRY_AUTH_FILE:-}" ]; then d=$(mktemp -d); cp "$REGISTRY_AUTH_FILE" "$d/config.json"; export DOCKER_CONFIG=$d; fi
  if [[ "$IMAGE" == *@sha256:* ]]; then
    digest=${IMAGE##*@sha256:}
  else
    digest=$(crane digest "$IMAGE"); digest=${digest#sha256:}
  fi
  dir=/var/lib/sbx/images/$digest
  if [ ! -f "$dir/.done" ]; then
    rm -rf "$dir"; mkdir -p "$dir"
    if [ -n "${IMAGE_URL:-}" ] && curl -fsS --max-time 1800 "$IMAGE_URL" | tar -I "zstd -d -T0" -x -C "$dir" && [ -f "$dir/.done" ]; then
      :
    else
      for attempt in 1 2 3; do
        rm -rf "$dir"; mkdir -p "$dir/rootfs"
        if crane export "${IMAGE%%[:@]*}@sha256:$digest" - | tar -x -C "$dir/rootfs" \
           && crane config "${IMAGE%%[:@]*}@sha256:$digest" > "$dir/config.json"; then
          touch "$dir/.done"; break
        fi
        [ "$attempt" = 3 ] && exit 1
        sleep $((10 * attempt))
      done
    fi
  fi
  [ -n "${REGISTRY_AUTH_FILE:-}" ] && rm -rf "$DOCKER_CONFIG"
  echo "image $digest ready"
fi

if [ "$ROLE" = hub ]; then
  for f in ca.crt host.crt host.key; do [ -s /etc/sbx/tls/$f ] || { echo "missing /etc/sbx/tls/$f" >&2; exit 1; }; done
  jq -e '.role == "hub" and (.gateway | not)' "$SBX_HOST_JSON" >/dev/null \
    || { echo "$SBX_HOST_JSON: role must be hub, without gateway (a gateway is a pod, images/sandboxd, or a plain server, gateway-setup.sh)" >&2; exit 1; }
  jq '{registryConfigDir: "/etc/sbx/docker",
       tls: {ca: "/etc/sbx/tls/ca.crt", cert: "/etc/sbx/tls/host.crt", key: "/etc/sbx/tls/host.key"}} + .' \
    "$SBX_HOST_JSON" > /etc/sbx/host.json.new
  chmod 600 /etc/sbx/host.json.new; mv /etc/sbx/host.json.new /etc/sbx/host.json
  systemctl restart sandboxd
  for _ in $(seq 30); do systemctl is-active -q sandboxd && ss -Hltn 'sport = :7443' | grep -q . && break; sleep 1; done
  systemctl is-active sandboxd >/dev/null || { journalctl -u sandboxd -n 30 --no-pager >&2; exit 1; }
  echo "hub ready: $(runsc --version | head -1) ($GV), wg $(wg show wg0 public-key)"
else
  # Fast cold-boot tuning for baked burst AMIs: zero GRUB delay and mask slow non-essential boot units.
  if [ -f /etc/default/grub ]; then
    sed -i -E 's/^GRUB_TIMEOUT=.*/GRUB_TIMEOUT=0/' /etc/default/grub
    grep -q '^GRUB_TIMEOUT=' /etc/default/grub || echo 'GRUB_TIMEOUT=0' >> /etc/default/grub
    sed -i -E 's/^GRUB_RECORDFAIL_TIMEOUT=.*/GRUB_RECORDFAIL_TIMEOUT=0/' /etc/default/grub
    grep -q '^GRUB_RECORDFAIL_TIMEOUT=' /etc/default/grub || echo 'GRUB_RECORDFAIL_TIMEOUT=0' >> /etc/default/grub
    update-grub >/dev/null 2>&1 || true
  fi
  systemctl mask -q \
    snapd.service snapd.socket snapd.seeded.service \
    multipathd.service multipathd.socket \
    unattended-upgrades.service apt-daily.timer apt-daily-upgrade.timer \
    systemd-networkd-wait-online.service \
    cloud-config.service cloud-final.service >/dev/null 2>&1 || true
  # an image bake: leave no instance identity behind
  rm -f /etc/sbx/host.json /etc/sbx/tls/* /etc/sbx/wg.key /etc/sbx/juicefs.env
  cloud-init clean --logs >/dev/null 2>&1 || true
  echo "burst image ready: $(runsc --version | head -1) ($GV)"
fi
