#!/bin/sh
# 母机本地镜像制作：由 Windows D 盘安装器写入的一次性引导拉起。
# 内核参数：clone_maker=1 clone_disk=/dev/sda [clone_iface=eth0]
# 流程：读取 D:\clone-maker\maker.conf -> 恢复 ESP 原引导 -> 清理克隆器残留
#       -> 调用 make-image.sh 制作全量 + CDC 索引 -> tar 流式上传管理机 -> 关机
set -eu

export PATH=/usr/sbin:/usr/bin:/sbin:/bin
LOG=/tmp/clone-maker.log
exec >"$LOG" 2>&1

DISK=/dev/sda
for p in $(cat /proc/cmdline); do
  case "$p" in
    clone_disk=*) DISK="${p#clone_disk=}" ;;
  esac
done

echo "=== CLONE MAKER $(date -u) ==="
echo "disk=$DISK iface=${IFACE:-eth0}"

# FUSE / NTFS 读写支持（D 盘通常为 NTFS）
for mod in fuse ntfs3; do
  modprobe "$mod" 2>/dev/null || true
done

# 在所有分区中查找 clone-maker/maker.conf（不依赖固定分区号）
MAKER_ROOT=""
MAKER_PART=""
mkdir -p /tmp/probe
for pidx in 1 2 3 4 5 6 7 8; do
  part="${DISK}${pidx}"
  [ -b "$part" ] || continue
  for fstype in ntfs-3g vfat ext4; do
    umount /tmp/probe 2>/dev/null || true
    if mount -t "$fstype" "$part" /tmp/probe 2>/dev/null; then
      if [ -f /tmp/probe/clone-maker/maker.conf ]; then
        MAKER_ROOT=/tmp/probe
        MAKER_PART="$part"
        echo "found maker.conf on $part ($fstype)"
        break 2
      fi
      umount /tmp/probe 2>/dev/null || true
    fi
  done
done

fail() {
  echo "ERROR: $*" >&2
  # 将失败原因留在 D 盘，重启回 Windows 后安装器可显示
  if [ -n "$MAKER_ROOT" ]; then
    printf '%s\n' "$*" > "$MAKER_ROOT/clone-maker-fail.log"
    umount "$MAKER_ROOT" 2>/dev/null || true
  fi
  sync
  echo "制作失败，10 秒后关机；日志见 $LOG"
  sleep 10
  poweroff -f || true
  exit 1
}

[ -n "$MAKER_ROOT" ] || fail "未找到 D 盘 clone-maker/maker.conf"

NAME="" VERSION="" OS="linux" GROUP="" SERVER="" TOKEN="" MAKER_DISK=""
while IFS='=' read -r key val; do
  key=$(printf '%s' "$key" | tr -d '\r ' | tr 'A-Z' 'a-z')
  val=$(printf '%s' "$val" | tr -d '\r')
  case "$key" in
    name)    NAME="$val" ;;
    version) VERSION="$val" ;;
    os)      OS="$val" ;;
    group)   GROUP="$val" ;;
    server)  SERVER="$val" ;;
    token)   TOKEN="$val" ;;
    disk)    MAKER_DISK="$val" ;;
  esac
done < "$MAKER_ROOT/clone-maker/maker.conf"
[ -n "$MAKER_DISK" ] && DISK="$MAKER_DISK"

[ -n "$NAME" ] && [ -n "$VERSION" ] && [ -n "$SERVER" ] || fail "maker.conf 缺少 name / version / server"
case "$OS" in linux|windows) ;; *) fail "不支持的 os=$OS" ;; esac

echo "config: name=$NAME version=$VERSION os=$OS group=$GROUP server=$SERVER"

# 恢复 ESP 原始 Windows 引导并删除临时 GRUB 文件，确保制作的 EFI 镜像干净
if mount -t vfat "${DISK}1" /mnt/efi 2>/dev/null; then
  BAK=/mnt/efi/EFI/Microsoft/Boot/bootmgfw.clonebak
  if [ -f "$BAK" ]; then
    cp "$BAK" /mnt/efi/EFI/Microsoft/Boot/bootmgfw.efi
    rm -f "$BAK"
    echo "restored original bootmgfw.efi"
  fi
  rm -rf /mnt/efi/EFI/clone
  umount /mnt/efi
else
  fail "无法挂载 EFI 分区 ${DISK}1"
fi

# 清理 D 盘上的克隆器目录（镜像已加载进内存，安全），准备临时输出目录
WORK="$MAKER_ROOT/clone-maker-work"
rm -rf "$WORK" "$MAKER_ROOT/clone-maker"
mkdir -p "$WORK"

echo "=== 开始制作镜像 ==="
/usr/local/bin/make-image.sh \
  --name "$NAME" --version "$VERSION" --os "$OS" \
  --group "$GROUP" --disk "$DISK" \
  --cdc-bin /usr/local/bin/clone-cdc \
  --out "$WORK/image" || fail "make-image.sh 失败"

echo "=== 上传镜像到 $SERVER ==="
tar -C "$WORK/image" -cf - . | curl -fsS -X PUT \
  --data-binary @- \
  -H "X-Token: $TOKEN" \
  "$SERVER/api/images/upload?name=$NAME&version=$VERSION&os=$OS&group=$GROUP" \
  || fail "上传镜像失败"

echo "=== 清理并关机 ==="
rm -rf "$WORK" "$MAKER_ROOT/clone-maker-fail.log"
umount "$MAKER_ROOT" 2>/dev/null || true
sync
echo "CLONE_MAKER_SUCCESS"
poweroff -f
