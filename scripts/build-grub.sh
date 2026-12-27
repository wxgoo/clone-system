#!/bin/sh
# 生成 Windows 母机用的单文件 GRUB EFI（内嵌 NTFS 只读驱动与自动启动菜单）
# 依赖：Ubuntu grub-efi-amd64-bin + grub-common（提供 grub-mkstandalone 与 x86_64-efi 模块）
# 用法：sh scripts/build-grub.sh [输出路径]
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$ROOT_DIR/dist/grubx64.efi}"
CFG="$ROOT_DIR/configs/grub-standalone.cfg"

command -v grub-mkstandalone >/dev/null || {
  echo "ERROR: 缺少 grub-mkstandalone，请先安装 grub-efi-amd64-bin grub-common" >&2
  exit 1
}
[ -f "$CFG" ] || { echo "ERROR: 缺少 $CFG" >&2; exit 1; }

mkdir -p "$(dirname "$OUT")"
TMPDIR_GRUB="$(mktemp -d)"
trap 'rm -rf "$TMPDIR_GRUB"' EXIT INT TERM
mkdir -p "$TMPDIR_GRUB/boot/grub"
cp "$CFG" "$TMPDIR_GRUB/boot/grub/grub.cfg"

# 不同 GRUB 版本模块名有差异（2.14 用 chain.mod，旧版用 chainloader.mod），按实际存在项自动筛选
MOD_DIR="$(grub-mkstandalone --version >/dev/null 2>&1; ls -d /usr/lib/grub/x86_64-efi)"
MODULES=""
for m in part_gpt part_msdos fat ntfs ext2 search normal configfile \
         linux linuxefi initrd initrdefi chain chainloader reboot halt \
         test true efi_gop efi_uga; do
  if [ -f "$MOD_DIR/$m.mod" ]; then
    MODULES="${MODULES:+$MODULES }$m"
  fi
done
grub-mkstandalone -O x86_64-efi -o "$OUT" \
  --modules="$MODULES" \
  "boot/grub/grub.cfg=$TMPDIR_GRUB/boot/grub/grub.cfg"

ls -lh "$OUT"
echo "GRUB EFI 构建完成：可读取 NTFS 上的 /clone-maker/vmlinuz 与 initramfs"
