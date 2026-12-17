#!/usr/bin/env bash
# Builds a minimal non-Ubuntu burst host root volume (GPT + UEFI stub Linux 6.12 LTS kernel + Alpine musl rootfs +
# static Rust PID 1 `sandboxd --init` + gVisor/runsc + JuiceFS + pre-unpacked sandbox images) onto a target EBS block
# device. Zero Ubuntu, zero systemd, zero cloud-init, zero GRUB, zero initramfs, zero loadable kernel modules.
#
# Usage (as root on an AMI builder instance, from a copy of aviary's fabric/: host/ and bin/sandboxd side by side):
#   GV=<gvisor-tag> [IMAGE_URL=<s3-url>] [KERNEL_CACHE_URL=<s3-url>] [REGISTRY_AUTH_FILE=/tmp/ghcr.json] \
#     build-minimal-root.sh <target-block-device> <primary-image-ref> [extra_digest=url ...]
set -euo pipefail

TARGET_DEV=${1:?target block device (e.g. /dev/nvme1n1)}
IMAGE=${2:?primary sandbox image ref}
shift 2

GV=${GV:?the DE0CH/gvisor release (hermit.json fabric.runsc)}
KERNEL_VERSION=${KERNEL_VERSION:-6.12.22}
ALPINE_BRANCH=${ALPINE_BRANCH:-v3.21}
ALPINE_VERSION=${ALPINE_VERSION:-3.21.3}
CRANE_VERSION=${CRANE_VERSION:-0.20.6}
JFS=${JFS:-1.4.1}
ROOT_PARTUUID="5b800001-0002-4000-8000-000000000002"

here=$(cd "$(dirname "$0")" && pwd)
[ -x "$here/../bin/sandboxd" ] || { echo "missing $here/../bin/sandboxd" >&2; exit 1; }
[ -b "$TARGET_DEV" ] || { echo "target block device $TARGET_DEV does not exist" >&2; exit 1; }

export DEBIAN_FRONTEND=noninteractive
apt-get -qq update || apt-get -qq update
apt-get -qq install -y gdisk dosfstools e2fsprogs curl zstd tar jq ca-certificates >/dev/null

# 1. Obtain stripped Linux 6.12 LTS UEFI-stub kernel (pre-uploaded by bake.rs or S3 cache if available, else compile once).
KERNEL_OUT="/tmp/vmlinuz-sbx"
if [ -s "$KERNEL_OUT" ]; then
  echo "build-minimal-root: using pre-uploaded cached kernel $KERNEL_OUT ($(stat -c%s "$KERNEL_OUT") bytes)"
elif [ -n "${KERNEL_CACHE_URL:-}" ] && curl -fsSL --max-time 60 -o "$KERNEL_OUT" "$KERNEL_CACHE_URL"; then
  echo "build-minimal-root: downloaded cached kernel from $KERNEL_CACHE_URL ($(stat -c%s "$KERNEL_OUT") bytes)"
else
  echo "build-minimal-root: building stripped Linux ${KERNEL_VERSION} kernel (no modules, no initramfs, UEFI stub)"
  apt-get -qq update || apt-get -qq update
  apt-get -qq install -y build-essential bc bison flex libssl-dev libelf-dev lz4 python3 xz-utils >/dev/null \
    || { apt-get -qq update && apt-get -qq install -y --fix-missing build-essential bc bison flex libssl-dev libelf-dev lz4 python3 xz-utils >/dev/null; }
  KBUILD=$(mktemp -d /tmp/kbuild.XXXXXX)
  major="${KERNEL_VERSION%%.*}"
  curl -fsSL "https://cdn.kernel.org/pub/linux/kernel/v${major}.x/linux-${KERNEL_VERSION}.tar.xz" | tar -xJ -C "$KBUILD"
  cd "$KBUILD/linux-${KERNEL_VERSION}"
  make allnoconfig >/dev/null
  ./scripts/kconfig/merge_config.sh -m .config "$here/kernel.config" >/dev/null
  make olddefconfig >/dev/null
  # Double-check critical options did not get dropped during olddefconfig.
  for sym in CONFIG_EFI_STUB=y CONFIG_ENA_ETHERNET=y CONFIG_BLK_DEV_NVME=y CONFIG_EXT4_FS=y CONFIG_WIREGUARD=y CONFIG_FUSE_FS=y CONFIG_NF_TABLES=y; do
    grep -Fxq "$sym" .config || { echo "FATAL: kernel config missing $sym after olddefconfig" >&2; exit 1; }
  done
  make -j"$(nproc)" bzImage
  cp arch/x86/boot/bzImage "$KERNEL_OUT"
  cd /
  rm -rf "$KBUILD"
  echo "build-minimal-root: built $KERNEL_OUT ($(stat -c%s "$KERNEL_OUT") bytes)"
fi

# 2. Partition target EBS device (provisioned at full fabric.aws.diskGiB) with GPT:
#    - Partition 1: 64 MiB FAT32 EFI System Partition (holds \EFI\BOOT\BOOTX64.EFI)
#    - Partition 2: remainder ext4 rootfs with fixed deterministic PARTUUID (no initramfs required)
sgdisk --zap-all "$TARGET_DEV" >/dev/null
sgdisk -n 1:2048:+64M -t 1:EF00 -c 1:SBXESP \
       -n 2:0:0       -t 2:8300 -c 2:sbxroot \
       --partition-guid="2:${ROOT_PARTUUID}" \
       "$TARGET_DEV" >/dev/null
partprobe "$TARGET_DEV" || true
for _ in $(seq 30); do
  if [ -b "${TARGET_DEV}p2" ] || [ -b "${TARGET_DEV}2" ]; then break; fi
  sleep 0.2
done

if [ -b "${TARGET_DEV}p1" ]; then
  ESP_PART="${TARGET_DEV}p1"
  ROOT_PART="${TARGET_DEV}p2"
else
  ESP_PART="${TARGET_DEV}1"
  ROOT_PART="${TARGET_DEV}2"
fi

mkfs.vfat -F 32 -n SBXESP "$ESP_PART" >/dev/null
mkfs.ext4 -F -L sbxroot -m 0 -q "$ROOT_PART"

ROOT=$(mktemp -d /mnt/sbxroot.XXXXXX)
cleanup() {
  set +e
  umount -l "$ROOT/proc" "$ROOT/sys" "$ROOT/dev" "$ROOT/boot/efi" 2>/dev/null || true
  umount "$ROOT" 2>/dev/null || true
  rmdir "$ROOT" 2>/dev/null || true
}
trap cleanup EXIT

mount "$ROOT_PART" "$ROOT"
mkdir -p "$ROOT/boot/efi"
mount "$ESP_PART" "$ROOT/boot/efi"

# Install UEFI stub kernel directly at the UEFI fallback boot path (zero GRUB/bootloader).
mkdir -p "$ROOT/boot/efi/EFI/BOOT"
install -m 644 "$KERNEL_OUT" "$ROOT/boot/efi/EFI/BOOT/BOOTX64.EFI"

# 3. Install minimal Alpine musl rootfs + only the exact runtime tools needed by sandboxd/runsc/juicefs.
ALPINE_TAR="alpine-minirootfs-${ALPINE_VERSION}-x86_64.tar.gz"
ALPINE_URL="https://dl-cdn.alpinelinux.org/alpine/${ALPINE_BRANCH}/releases/x86_64/${ALPINE_TAR}"
ATMP=$(mktemp -d)
curl -fsSL -o "$ATMP/$ALPINE_TAR" "$ALPINE_URL"
curl -fsSL -o "$ATMP/${ALPINE_TAR}.sha256" "${ALPINE_URL}.sha256"
(cd "$ATMP" && sha256sum -c "${ALPINE_TAR}.sha256" >/dev/null)
tar -xzf "$ATMP/$ALPINE_TAR" -C "$ROOT"
rm -rf "$ATMP"

cp /etc/resolv.conf "$ROOT/etc/resolv.conf"
mount --bind /dev "$ROOT/dev"
mount -t proc proc "$ROOT/proc"
mount -t sysfs sysfs "$ROOT/sys"

chroot "$ROOT" /sbin/apk add --no-cache \
  busybox iproute2 nftables wireguard-tools-wg curl ca-certificates \
  zstd tar coreutils rsync e2fsprogs e2fsprogs-extra util-linux sfdisk partx procps-ng fuse3 >/dev/null
chroot "$ROOT" /usr/sbin/update-ca-certificates >/dev/null 2>&1 || true

# Minimal static host files
cat > "$ROOT/etc/hosts" <<'EOF'
127.0.0.1 localhost
::1 localhost
EOF
cat > "$ROOT/etc/nsswitch.conf" <<'EOF'
hosts: files dns
EOF
: > "$ROOT/etc/resolv.conf"

# 4. Install sandboxd (and wire `/sbin/init` directly to it!), udhcpc.script, gVisor/runsc, crane, juicefs.
mkdir -p "$ROOT/usr/local/bin" "$ROOT/usr/local/sbin" "$ROOT/sbin"
install -m 755 "$here/../bin/sandboxd" "$ROOT/usr/local/bin/sandboxd"
ln -sf /usr/local/bin/sandboxd "$ROOT/sbin/init"
install -m 755 "$here/udhcpc.script" "$ROOT/usr/local/sbin/udhcpc.script"

# gVisor fork release (verified against SHA256SUMS)
GTMP=$(mktemp -d)
GURL="https://github.com/DE0CH/gvisor/releases/download/${GV}"
curl -fsSL -o "$GTMP/gvisor.tar.zstd" "${GURL}/gvisor.tar.zstd"
curl -fsSL -o "$GTMP/SHA256SUMS" "${GURL}/SHA256SUMS"
(cd "$GTMP" && grep ' gvisor.tar.zstd$' SHA256SUMS | sha256sum -c --quiet)
mkdir -p "$GTMP/x"
tar --zstd -xf "$GTMP/gvisor.tar.zstd" -C "$GTMP/x"
install -m 755 "$GTMP/x/runsc" "$GTMP/x/containerd-shim-runsc-v1" "$ROOT/usr/local/bin/"
mkdir -p "$ROOT/usr/local/bin/gvisor-bin"
install -m 755 "$GTMP/x/gvisor-bin/"* "$ROOT/usr/local/bin/gvisor-bin/"
echo "$GV" > "$ROOT/usr/local/bin/gvisor-bin/.release"
rm -rf "$GTMP"

# crane (for fallback image pulls if needed)
curl -fsSL "https://github.com/google/go-containerregistry/releases/download/v${CRANE_VERSION}/go-containerregistry_Linux_x86_64.tar.gz" \
  | tar -xz -C "$ROOT/usr/local/bin" crane

# JuiceFS (verified against checksums.txt)
JTMP=$(mktemp -d)
curl -fsSL -o "$JTMP/jfs.tgz" "https://github.com/juicedata/juicefs/releases/download/v${JFS}/juicefs-${JFS}-linux-amd64.tar.gz"
curl -fsSL -o "$JTMP/sums" "https://github.com/juicedata/juicefs/releases/download/v${JFS}/checksums.txt"
(cd "$JTMP" && grep "juicefs-${JFS}-linux-amd64.tar.gz" sums | sed 's/  .*$/  jfs.tgz/' | sha256sum -c - >/dev/null)
tar -xzf "$JTMP/jfs.tgz" -C "$JTMP" juicefs
install -m 755 "$JTMP/juicefs" "$ROOT/usr/local/bin/juicefs"
rm -rf "$JTMP"

# Smoke-test every single binary inside the minimal musl chroot before snapshotting!
chroot "$ROOT" /usr/local/bin/sandboxd --version
chroot "$ROOT" /usr/local/bin/runsc --version
chroot "$ROOT" /usr/local/bin/juicefs version
chroot "$ROOT" /usr/local/bin/crane version
chroot "$ROOT" /usr/bin/env PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin sh -c \
  'command -v ip nft wg curl zstd tar cp rsync mkfs.ext4 resize2fs sfdisk partx mount swapon udhcpc sysctl >/dev/null'

# Create standard sandboxd directory tree
install -d -m 700 "$ROOT/etc/sbx" "$ROOT/etc/sbx/tls" "$ROOT/var/lib/sbx" "$ROOT/var/lib/sbx/images" "$ROOT/var/lib/sbx/scratch" "$ROOT/var/log/sbx"
install -d -m 755 "$ROOT/var/lib/sbx/jfs" "$ROOT/var/cache/sbx-jfs" "$ROOT/mnt/sbx-nvme" "$ROOT/run" "$ROOT/tmp"

# 5. Pre-unpack primary sandbox image (and optional extra digests) into $ROOT/var/lib/sbx/images/<digest>.
if [ -n "${REGISTRY_AUTH_FILE:-}" ] && [ -s "$REGISTRY_AUTH_FILE" ]; then
  DCONF=$(mktemp -d)
  cp "$REGISTRY_AUTH_FILE" "$DCONF/config.json"
  export DOCKER_CONFIG="$DCONF"
fi

if echo "$IMAGE" | grep -q '@sha256:'; then
  DIGEST="${IMAGE##*@sha256:}"
else
  DIGEST=$("$ROOT/usr/local/bin/crane" digest "$IMAGE" | sed 's/^sha256://')
fi
[ "${#DIGEST}" -eq 64 ] || { echo "invalid primary image digest: $DIGEST" >&2; exit 1; }

unpack_image() {
  local d="$1"
  local url="${2:-}"
  local ref="${3:-}"
  local dest="$ROOT/var/lib/sbx/images/$d"
  [ -f "$dest/.done" ] && return 0
  mkdir -p "$dest"
  if [ -n "$url" ] && curl -fsSI --max-time 15 "$url" >/dev/null 2>&1; then
    echo "build-minimal-root: unpacking $d from S3 gateway ($url)"
    curl -fsSL "$url" | tar -I "zstd -d -T0" -x -C "$dest"
    touch "$dest/.done"
  elif [ -n "$ref" ]; then
    echo "build-minimal-root: exporting $d via crane ($ref)"
    mkdir -p "$dest/rootfs"
    "$ROOT/usr/local/bin/crane" export "$ref" - | tar -x -C "$dest/rootfs"
    "$ROOT/usr/local/bin/crane" config "$ref" > "$dest/config.json"
    touch "$dest/.done"
  else
    echo "build-minimal-root: skipping $d (no reachable URL or ref)" >&2
    rmdir "$dest" 2>/dev/null || true
  fi
}

unpack_image "$DIGEST" "${IMAGE_URL:-}" "$IMAGE"

for extra in "$@"; do
  ed="${extra%%=*}"
  eu="${extra#*=}"
  if [ "${#ed}" -eq 64 ] && [ -n "$eu" ]; then
    unpack_image "$ed" "$eu" ""
  fi
done

if [ -n "${DCONF:-}" ]; then rm -rf "$DCONF"; fi

# Clean up mounts and verify ext4 cleanly before snapshotting.
umount "$ROOT/proc" "$ROOT/sys" "$ROOT/dev" "$ROOT/boot/efi"
sync
umount "$ROOT"
rmdir "$ROOT"
trap - EXIT

e2fsck -fy "$ROOT_PART" >/dev/null || true
sync
echo "build-minimal-root: complete (root=$ROOT_PART, digest=$DIGEST)"
