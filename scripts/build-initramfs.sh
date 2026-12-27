#!/bin/sh
# 一键构建 PXE 启动文件：
#   1. 自动编译 x86_64-unknown-linux-musl 静态 clone-cdc（供 initramfs 使用）
#   2. 调用 Alpine 3.20 容器内的 initramfs/build.sh 生成 vmlinuz 与 initramfs
# 用法：SERVER=http://192.168.10.1:8000 TOKEN=change-me sh scripts/build-initramfs.sh
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CDC_BIN="${CLONE_CDC_BIN:-$ROOT/initramfs/clone-cdc}"

if [ ! -f "$CDC_BIN" ]; then
  echo "编译静态 clone-cdc (x86_64-unknown-linux-musl)..."
  rustup target add x86_64-unknown-linux-musl
  (cd "$ROOT" && cargo build --release --target x86_64-unknown-linux-musl --bin clone-cdc)
  cp "$ROOT/target/x86_64-unknown-linux-musl/release/clone-cdc" "$CDC_BIN"
fi

echo "在 Alpine 3.20 容器内构建 initramfs..."
exec docker run --rm \
  -v "$ROOT/initramfs":/work \
  -v "$ROOT/http":/work/../http \
  -w /work \
  -e SERVER="${SERVER:-http://192.168.10.1:8000}" \
  -e TOKEN="${TOKEN:-change-me}" \
  -e IFACE="${IFACE:-eth0}" \
  -e CLONE_CDC_BIN=/work/clone-cdc \
  -e HTTP_DIR=/work/../http \
  alpine:3.20 sh build.sh
