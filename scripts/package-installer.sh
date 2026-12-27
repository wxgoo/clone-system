#!/bin/sh
# 组装 Windows 母机 D 盘本地镜像制作安装包
# 产物：dist/clone-maker-installer.exe + dist/clone-maker-payload/ + dist/clone-maker-install.zip
# 用法：sh scripts/package-installer.sh
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
DIST="$ROOT_DIR/dist"
EXE_SRC="${CLONE_MAKER_EXE:-$ROOT_DIR/clone-maker-installer/target/release/clone-maker-installer.exe}"
PAYLOAD="$DIST/payload"
ZIP="$DIST/clone-maker-install.zip"

for f in vmlinuz initramfs grubx64.efi; do
  [ -f "$DIST/$f" ] || { echo "缺少 dist/$f" >&2; exit 1; }
done
[ -f "$EXE_SRC" ] || { echo "缺少 $EXE_SRC，请先编译 clone-maker-installer" >&2; exit 1; }

cp "$EXE_SRC" "$DIST/clone-maker-installer.exe"
chmod +x "$DIST/clone-maker-installer.exe"

mkdir -p "$PAYLOAD"
cp "$DIST/vmlinuz" "$DIST/initramfs" "$DIST/grubx64.efi" "$PAYLOAD/"
cp "$ROOT_DIR/configs/grub-standalone.cfg" "$PAYLOAD/grub-standalone.cfg"
cat > "$PAYLOAD/README.txt" <<'EOF'
Clone Maker 安装包 payload 目录
================================
本目录与 clone-maker-installer.exe 放在同一层：
  clone-maker-installer.exe
  payload/
    vmlinuz
    initramfs
    grubx64.efi
    grub-standalone.cfg

在 Windows 母机上以管理员身份运行 clone-maker-installer.exe，填写镜像名称、
版本、系统类型、管理机地址和 Token，点「安装本地引导」；然后执行 sysprep
封装并关机，下次开机将自动进入 Linux 镜像制作环境并上传镜像到管理机。
EOF

rm -f "$ZIP"
if command -v python3 >/dev/null 2>&1; then
  python3 - "$DIST" "$ZIP" <<'PY'
import os, sys, zipfile
dist, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(out, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=1) as z:
    for name in ["clone-maker-installer.exe", "payload/vmlinuz", "payload/initramfs",
                 "payload/grubx64.efi", "payload/grub-standalone.cfg", "payload/README.txt"]:
        z.write(os.path.join(dist, name), name)
print("ZIP", out, os.path.getsize(out))
PY
elif command -v zip >/dev/null 2>&1; then
  (cd "$DIST" && zip -q -1 "$ZIP" clone-maker-installer.exe payload/vmlinuz payload/initramfs \
    payload/grubx64.efi payload/grub-standalone.cfg payload/README.txt)
else
  echo "WARN: 无 python3 / zip，未生成 zip，但 exe 与 payload 目录已就绪" >&2
fi
echo "安装包目录已就绪: $DIST"
