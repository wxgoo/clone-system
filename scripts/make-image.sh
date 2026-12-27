#!/bin/sh
# 在母机（已按 Linux 或 Windows 目标规范安装并清理完毕）上制作全量同传镜像
# 同时生成裸分区 CDC 块索引与去重块仓库，供 delta 增量同传使用
# 用法：sh make-image.sh --name lab-a --version v1 --disk /dev/sda [--os linux|windows]
#         [--group lab-a] [--out /opt/clone/images/lab-a-v1] [--cdc-bin /opt/clone/bin/clone-cdc]
#         [--upload http://192.168.10.1:8000 TOKEN]
# 省略 --group 时自动读取母机 DMI 型号作为组名，与客户端自动分组一致。
set -eu

NAME=""
VERSION=""
OS="linux"
DISK="/dev/sda"
GROUP=""
OUT_DIR=""
UPLOAD_URL=""
UPLOAD_TOKEN=""
CDC_BIN="${CDC_BIN:-/opt/clone/bin/clone-cdc}"

while [ "$#" -gt 0 ]; do
  case "$1" in
    --name) NAME="$2"; shift 2 ;;
    --version) VERSION="$2"; shift 2 ;;
    --os) OS="$2"; shift 2 ;;
    --disk) DISK="$2"; shift 2 ;;
    --group) GROUP="$2"; shift 2 ;;
    --out) OUT_DIR="$2"; shift 2 ;;
    --cdc-bin) CDC_BIN="$2"; shift 2 ;;
    --upload) UPLOAD_URL="$2"; UPLOAD_TOKEN="${3:-}"; shift 3 ;;
    *) echo "未知参数: $1" >&2; exit 1 ;;
  esac
done

case "$OS" in
  linux|windows) ;;
  *) echo "不支持的 --os: $OS（仅 linux / windows）" >&2; exit 1 ;;
esac

[ -n "$NAME" ] && [ -n "$VERSION" ] || { echo "需要 --name 和 --version" >&2; exit 1; }
[ -b "$DISK" ] || { echo "磁盘不存在: $DISK" >&2; exit 1; }

if [ -z "$GROUP" ]; then
  DMI=""
  for f in sys_vendor product_name product_version board_name; do
    [ -r "/sys/class/dmi/id/$f" ] || continue
    v=$(tr -d '\0' < "/sys/class/dmi/id/$f" | tr -d '\r\n' | sed 's/^ *//;s/ *$//')
    [ -n "$v" ] && DMI="$DMI $v"
  done
  GROUP=$(printf '%s' "$DMI" | tr 'A-Z' 'a-z' | sed 's/[^a-z0-9_-]/-/g;s/^-*//;s/-*$//')
  [ -n "$GROUP" ] || GROUP="default"
fi
GROUP=$(printf '%s' "$GROUP" | tr 'A-Z' 'a-z' | sed 's/[^a-z0-9_-]/-/g;s/^-*//;s/-*$//')
[ -n "$GROUP" ] || GROUP="default"

if [ "$OS" = "windows" ]; then
  MIN_DISK=$((320 * 1048576 + 100 * 1073741824 + 1048576))
else
  MIN_DISK=$((1048576 + 300 * 1048576 + 100 * 1073741824 + 1048576))
fi
echo "型号组: $GROUP，目标盘最小需求: $MIN_DISK 字节"
OUT_DIR="${OUT_DIR:-/opt/clone/images/${NAME}-${VERSION}}"
STAGE_DIR="${OUT_DIR}.staging"
case "$OUT_DIR" in ''|/|/opt/clone/images) echo "输出目录不安全: $OUT_DIR" >&2; exit 1 ;; esac
rm -rf "$STAGE_DIR"
mkdir -p "$STAGE_DIR"

for cmd in sgdisk sfdisk partclone sha256sum jq blkid; do
  command -v "$cmd" >/dev/null || { echo "缺少命令: $cmd" >&2; exit 1; }
done

if [ "$OS" = "windows" ]; then
  # Windows UEFI/GPT 标准布局：EFI(EF00) + 3MiB 间隙 + MSR(0C01, 16MiB 对齐) + Windows(0700) + Data(0700)
  EFI_IMG="efi.vfat.img"
  SYS_IMG="win.ntfs.img"
  SYS_TOOL="partclone.ntfs"
  SYS_PART="3"
  BOOT_CHECK="EFI/Microsoft/Boot/bootmgfw.efi"
  EXTRA_CHECK="EFI/Microsoft/Boot/BCD"
  PART_JSON='[
    {index:1,type:"EF00",start:"1MiB",size:"300M",fs:"vfat",label:"EFI",restore:true,image:"efi.vfat.img"},
    {index:2,type:"0C01",start:"304MiB",size:"16M",fs:"none",label:"MSR",restore:false,format:false},
    {index:3,type:"0700",start:"320MiB",size:"100G",fs:"ntfs",label:"Windows",restore:true,image:"win.ntfs.img"},
    {index:4,type:"0700",start:"0",size:"rest",fs:"ntfs",label:"Data",restore:false,format:true}
  ]'
else
  EFI_IMG="efi.vfat.img"
  SYS_IMG="root.ext4.img"
  SYS_TOOL="partclone.ext4"
  SYS_PART="2"
  BOOT_CHECK="EFI/BOOT/BOOTX64.EFI"
  EXTRA_CHECK=""
  PART_JSON='[
    {index:1,type:"EF00",start:"1MiB",size:"300M",fs:"vfat",label:"EFI",restore:true,image:"efi.vfat.img"},
    {index:2,type:"8300",start:"0",size:"100G",fs:"ext4",label:"System",restore:true,image:"root.ext4.img"},
    {index:3,type:"8300",start:"0",size:"rest",fs:"ext4",label:"Data",restore:false,format:true}
  ]'
fi

echo "检查分区表: $DISK"
sgdisk -p "$DISK" | sed -n '1,20p'
for pidx in $(echo "$PART_JSON" | jq -r '.[] | select(.restore==true) | .index'); do
  [ -b "${DISK}${pidx}" ] || { echo "缺少分区 ${DISK}${pidx}" >&2; exit 1; }
done

echo "检查 EFI 引导文件: $BOOT_CHECK"
mkdir -p /tmp/mount-efi-check
mount -t vfat -o ro "${DISK}1" /tmp/mount-efi-check
if [ ! -f "/tmp/mount-efi-check/$BOOT_CHECK" ]; then
  umount /tmp/mount-efi-check
  echo "EFI 分区缺少 $BOOT_CHECK，目标机可能无法 UEFI 启动" >&2
  exit 1
fi
if [ -n "$EXTRA_CHECK" ] && [ ! -f "/tmp/mount-efi-check/$EXTRA_CHECK" ]; then
  umount /tmp/mount-efi-check
  echo "EFI 分区缺少 $EXTRA_CHECK，Windows BCD 引导配置不完整" >&2
  exit 1
fi
umount /tmp/mount-efi-check

# 借鉴 FOG：单独保存分区表元数据，便于恢复前核对与排障
sfdisk -d "$DISK" > "$STAGE_DIR/d1.partitions"

echo "制作 EFI 镜像..."
partclone.vfat -c -s "${DISK}1" -o "$STAGE_DIR/$EFI_IMG"
echo "制作 System 镜像（$SYS_TOOL）..."
"$SYS_TOOL" -c -s "${DISK}${SYS_PART}" -o "$STAGE_DIR/$SYS_IMG"

# 生成裸分区 CDC 索引与去重块仓库（借鉴 FOG ImageChunker）
# 索引按内容定义切块，不受 partclone 稀疏块表偏移影响；跳过 MSR 等不恢复分区
CDC_JSON="null"
if [ -x "$CDC_BIN" ]; then
  echo "生成 CDC 块索引与块仓库..."
  mkdir -p "$STAGE_DIR/cdc" "$STAGE_DIR/chunks"
  IDX_ENTRIES=""
  for pidx in $(echo "$PART_JSON" | jq -r '.[] | select(.restore==true) | .index'); do
    [ -b "${DISK}${pidx}" ] || continue
    "$CDC_BIN" index "${DISK}${pidx}" "$STAGE_DIR/cdc/p${pidx}.idx" "p${pidx}"
    "$CDC_BIN" pack "${DISK}${pidx}" "$STAGE_DIR/cdc/p${pidx}.idx" "$STAGE_DIR/chunks"
    [ -n "$IDX_ENTRIES" ] && IDX_ENTRIES="$IDX_ENTRIES,"
    IDX_ENTRIES="$IDX_ENTRIES\"$pidx\":\"cdc/p${pidx}.idx\""
  done
  CDC_JSON=$(jq -nc \
    --argjson entries "{$IDX_ENTRIES}" \
    '{
      format: 2,
      params: {seed:"fog-cdc-v1-",mask_bits:12,min_size:1048576,max_size:4194304,align:512},
      index_dir: "cdc", chunk_dir: "chunks", indexes: $entries
    }')
else
  echo "WARN: 未找到可执行的 $CDC_BIN，镜像将仅支持 full 全量同传" >&2
fi

EFI_SHA=$(sha256sum "$STAGE_DIR/$EFI_IMG" | awk '{print $1}')
SYS_SHA=$(sha256sum "$STAGE_DIR/$SYS_IMG" | awk '{print $1}')
EFI_SIZE=$(stat -c%s "$STAGE_DIR/$EFI_IMG")
SYS_SIZE=$(stat -c%s "$STAGE_DIR/$SYS_IMG")
OVERALL_SHA=$(printf '%s\n%s\n' "$EFI_SHA" "$SYS_SHA" | sha256sum | awk '{print $1}')

jq -n \
  --arg name "$NAME" --arg version "$VERSION" --arg group "$GROUP" \
  --arg os "$OS" --arg disk "$DISK" --argjson min_disk "$MIN_DISK" \
  --argjson parts "$PART_JSON" \
  --arg efi_img "$EFI_IMG" --arg efi_sha "$EFI_SHA" --argjson efi_size "$EFI_SIZE" \
  --arg sys_img "$SYS_IMG" --arg sys_sha "$SYS_SHA" --argjson sys_size "$SYS_SIZE" \
  --arg overall "$OVERALL_SHA" --argjson cdc "$CDC_JSON" \
  '{
    name: $name, version: $version, group: $group,
    os: $os, disk: $disk, alignment: "1MiB", sha256: $overall,
    min_disk_bytes: $min_disk,
    cdc: $cdc,
    partitions: $parts,
    files: [
      {name:$efi_img, sha256:$efi_sha, size:$efi_size},
      {name:$sys_img, sha256:$sys_sha, size:$sys_size}
    ]
  }' > "$STAGE_DIR/manifest.json"

# 两级存储提交：制作成功后才原子切换到正式镜像目录，失败不污染镜像库
rm -rf "$OUT_DIR"
mv "$STAGE_DIR" "$OUT_DIR"

echo "镜像目录: $OUT_DIR"
cat "$OUT_DIR/manifest.json"

if [ -n "$UPLOAD_URL" ]; then
  echo "登记镜像到 $UPLOAD_URL"
  curl -fsS -H 'Content-Type: application/json' -H "X-Token: $UPLOAD_TOKEN" \
    -d "$(jq -nc --arg name "$NAME" --arg version "$VERSION" --arg os "$OS" --arg path "$OUT_DIR" --arg group "$GROUP" \
          '{name:$name,version:$version,os:$os,path:$path,group:$group}')" \
    "$UPLOAD_URL/api/images"
  echo
fi
