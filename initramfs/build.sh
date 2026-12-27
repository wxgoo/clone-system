#!/bin/sh
# 在 Alpine 3.20 容器内构建 PXE 用的 vmlinuz + initramfs
# 注意：必须用 3.20+，Alpine 3.19 及更早版本没有 udpcast 包
# 用法：docker run --rm -v "$PWD/initramfs":/work -w /work alpine:3.20 sh build.sh
set -eu

SRC_DIR="$(cd "$(dirname "$0")" && pwd)"
HTTP_DIR="${HTTP_DIR:-$SRC_DIR/../http}"
STAGE="${STAGE:-/tmp/clone-stage}"
SERVER="${SERVER:-http://192.168.10.1:8000}"
TOKEN="${TOKEN:-change-me}"
IFACE="${IFACE:-eth0}"

apk add --no-cache apk-tools
rm -rf "$STAGE"
mkdir -p "$STAGE" "$HTTP_DIR"

# 为目标 root 写入 apk 源与密钥（apk add --root 不会自动继承宿主配置）
mkdir -p "$STAGE/etc/apk"
if [ -d /etc/apk/keys ]; then
  cp -r /etc/apk/keys "$STAGE/etc/apk/keys"
fi
if [ -f /etc/apk/repositories ]; then
  cp /etc/apk/repositories "$STAGE/etc/apk/repositories"
else
  cat > "$STAGE/etc/apk/repositories" <<EOF
https://dl-cdn.alpinelinux.org/alpine/v3.20/main
https://dl-cdn.alpinelinux.org/alpine/v3.20/community
EOF
fi

apk add --root "$STAGE" --initdb --no-cache \
  busybox sgdisk partclone udpcast curl jq dosfstools e2fsprogs ntfs-3g-progs \
  util-linux iproute2 zstd linux-lts

# clone-cdc 为 Rust 静态二进制（musl），由构建机预先编译：
#   rustup target add x86_64-unknown-linux-musl
#   cargo build --release --target x86_64-unknown-linux-musl --bin clone-cdc
# 可通过 CLONE_CDC_BIN 指定路径，或放在 initramfs/clone-cdc
CDC_BIN="${CLONE_CDC_BIN:-$SRC_DIR/clone-cdc}"
if [ ! -f "$CDC_BIN" ]; then
  echo "ERROR: 未找到 clone-cdc 静态二进制 ($CDC_BIN)" >&2
  echo "请先执行: cargo build --release --target x86_64-unknown-linux-musl --bin clone-cdc" >&2
  echo "再复制 target/x86_64-unknown-linux-musl/release/clone-cdc 到 $SRC_DIR/clone-cdc" >&2
  exit 1
fi

# 精简体积：linux-firmware 会带入约 1.1 GiB 固件，PXE 无需全量固件
rm -rf "$STAGE/lib/firmware" "$STAGE/boot/initramfs-lts" "$STAGE/var/cache/apk"
mkdir -p "$STAGE/usr/local/bin" "$STAGE/etc/clone.conf.d" "$STAGE/mnt/efi" "$STAGE/run"

cp "$SRC_DIR/init" "$STAGE/init"
cp "$SRC_DIR/clone-client.sh" "$STAGE/usr/local/bin/clone-client.sh"
cp "$SRC_DIR/clone-maker.sh" "$STAGE/usr/local/bin/clone-maker.sh"
cp "$SRC_DIR/../scripts/make-image.sh" "$STAGE/usr/local/bin/make-image.sh"
cp "$CDC_BIN" "$STAGE/usr/local/bin/clone-cdc"
chmod +x "$STAGE/init" "$STAGE/usr/local/bin/clone-client.sh" \
  "$STAGE/usr/local/bin/clone-maker.sh" "$STAGE/usr/local/bin/make-image.sh" \
  "$STAGE/usr/local/bin/clone-cdc"
cat > "$STAGE/etc/clone.conf" <<EOF
SERVER="$SERVER"
TOKEN="$TOKEN"
IFACE="$IFACE"
EOF

chroot "$STAGE" depmod -a 2>/dev/null || true

KERNEL=$(find "$STAGE/boot" -name 'vmlinuz-lts' | head -n 1)
[ -n "$KERNEL" ] || { echo "ERROR: vmlinuz-lts not found"; exit 1; }
cp "$KERNEL" "$HTTP_DIR/vmlinuz"

(cd "$STAGE" && find . -print | cpio -o -H newc | gzip -9 > "$HTTP_DIR/initramfs")
echo "Built: $HTTP_DIR/vmlinuz ($(stat -c%s "$HTTP_DIR/vmlinuz") bytes)"
echo "Built: $HTTP_DIR/initramfs ($(stat -c%s "$HTTP_DIR/initramfs") bytes)"
