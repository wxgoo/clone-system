#!/bin/sh
# 目标机同传客户端（POSIX sh，运行在 Alpine initramfs）
# 支持 full 全量与 delta 块级 CDC 增量；版本文件保存在 EFI 分区 / .clone/version.json，避免依赖 ntfs-3g
set -u
export PATH=/usr/sbin:/usr/bin:/sbin:/bin

LOG=/tmp/clone.log
: > "$LOG"
log() { echo "[$(date -u +%FT%TZ)] $*" | tee -a "$LOG"; }

SERVER="${clone_server:-}"
TOKEN="${clone_token:-}"
IFACE="${IFACE:-eth0}"
DISK="${clone_disk:-/dev/sda}"
CLONE_CDC="${CLONE_CDC:-/usr/local/bin/clone-cdc}"
PROGRESS=0
TASK_ID=0
MAC=""
CURRENT_VERSION=""
TARGET_VERSION=""
FILES_JSON=""
OS="linux"
BOOT_FILE="EFI/BOOT/BOOTX64.EFI"
CLIENT_GROUP=""
CLIENT_MODEL=""
OVERRIDE_GROUP=""
VLAN_OVERRIDE=""
TRANSPORT="multicast"
UNICAST_FALLBACK="true"
IMAGE_ID=""
DELTA_URL=""

# 从 /proc/cmdline 或 /etc/clone.conf 读取管理机地址与 token
if [ -f /etc/clone.conf ]; then
  . /etc/clone.conf
fi
for p in $(cat /proc/cmdline); do
  case "$p" in
    clone_server=*) SERVER="${p#clone_server=}" ;;
    clone_token=*)  TOKEN="${p#clone_token=}" ;;
    clone_disk=*)   DISK="${p#clone_disk=}" ;;
    clone_iface=*)  IFACE="${p#clone_iface=}" ;;
    clone_group=*)  OVERRIDE_GROUP="${p#clone_group=}" ;;
    clone_vlan=*)   VLAN_OVERRIDE="${p#clone_vlan=}" ;;
  esac
done
SERVER="${SERVER%/}"
if [ -z "$SERVER" ] || [ -z "$TOKEN" ]; then
  log "FATAL: clone_server / clone_token 未配置（/etc/clone.conf 或内核命令行）"
  exit 1
fi

report() {
  stage="$1"; progress="$2"; status="$3"; message="$4"; error_msg="$5"
  body=$(jq -nc \
    --arg mac "$MAC" --argjson task_id "$TASK_ID" \
    --arg stage "$stage" --argjson progress "$progress" \
    --arg status "$status" --arg message "$message" --arg error "$error_msg" \
    --arg current_image_version "${CURRENT_VERSION:-}" \
    '{mac:$mac,task_id:$task_id,stage:$stage,progress:$progress,status:$status,message:$message,error:$error,current_image_version:$current_image_version}')
  curl -fsS -m 15 -H 'Content-Type: application/json' -H "X-Token: $TOKEN" \
    -d "$body" "$SERVER/api/report" >>"$LOG" 2>&1 || log "WARN: report $stage 上报失败"
}

die() {
  ERR_MSG="$1; $(tail -n 20 "$LOG" | tr '\n' ' ' | cut -c1-1800)"
  log "FAILED: $1"
  report "failed" "$PROGRESS" "failed" "$1" "$ERR_MSG"
  sync
  exit 1
}

# 接收一个 udpcast 流并校验 128B 流标识头（FOGMC1），防止流错位写错分区
recv_stream() {
  name="$1"; portbase="$2"; check_sha="$3"; url="$4"
  raw="/tmp/clone/$name.raw"
  got="no"
  if [ "$TRANSPORT" = "unicast" ] || [ "$TRANSPORT" = "http" ]; then
    [ -n "$url" ] || { log "单播缺少下载地址: $name"; return 1; }
    log "unicast download: $name url=$url"
    curl -fsS -m 7200 -H "X-Token: $TOKEN" "$SERVER$url" -o "$raw" || return 1
    got="yes"
  elif [ "$TRANSPORT" = "multicast" ] || [ -z "$TRANSPORT" ]; then
    log "udp-receiver: $name portbase=$portbase"
    if timeout 3600 udp-receiver --file "$raw" --portbase "$portbase" \
      --interface "$IFACE" --nokbd --start-timeout "$START_TIMEOUT"; then
      got="yes"
    else
      log "WARN: 组播接收失败: $name"
      if [ "$UNICAST_FALLBACK" = "true" ] && [ -n "$url" ]; then
        log "回退 HTTP 单播: $name url=$url"
        rm -f "$raw"
        curl -fsS -m 7200 -H "X-Token: $TOKEN" "$SERVER$url" -o "$raw" || return 1
        got="yes"
      fi
    fi
  else
    log "未知传输方式: $TRANSPORT"
    return 1
  fi
  [ "$got" = "yes" ] || return 1
  dd if="$raw" bs=128 count=1 2>/dev/null > /tmp/clone/.stream.hdr || return 1
  magic=$(dd if=/tmp/clone/.stream.hdr bs=1 count=7 2>/dev/null)
  [ "$magic" = "FOGMC1 " ] || { log "流标识头错误: $magic"; return 1; }
  hdr_name=$(dd if=/tmp/clone/.stream.hdr bs=1 skip=7 count=120 2>/dev/null | tr -d '\0' | sed 's/ *$//')
  [ "$hdr_name" = "$name" ] || { log "流错配: 实际收到 $hdr_name，期望 $name"; return 1; }
  dd if="$raw" bs=128 skip=1 of="/tmp/clone/$name" 2>/dev/null || return 1
  rm -f "$raw" /tmp/clone/.stream.hdr
  if [ "$check_sha" = "yes" ]; then
    expect_sha=$(echo "$FILES_JSON" | jq -r --arg n "$name" '.[] | select(.name==$n) | .sha256 // empty')
    if [ -n "$expect_sha" ]; then
      actual_sha=$(sha256sum "/tmp/clone/$name" | awk '{print $1}')
      [ "$actual_sha" = "$expect_sha" ] || { log "$name sha256 校验失败: $actual_sha != $expect_sha"; return 1; }
    fi
  fi
  return 0
}

size_to_bytes() {
  s=$(printf '%s' "$1" | tr -d '\r' | tr 'A-Z' 'a-z')
  case "$s" in
    ""|rest|0) echo 0; return 0 ;;
  esac
  num=$(printf '%s' "$s" | sed 's/[^0-9.]//g')
  [ -n "$num" ] || { echo 0; return 0; }
  case "$s" in
    *tib|*tb|*t) mult=1099511627776 ;;
    *gib|*gb|*g) mult=1073741824 ;;
    *mib|*mb|*m) mult=1048576 ;;
    *kib|*kb|*k) mult=1024 ;;
    *) mult=1 ;;
  esac
  awk -v n="$num" -v m="$mult" 'BEGIN{printf "%d", (n*m)+0.5}'
}

# 收流前校验目标盘容量：固定分区必须放得下，rest 数据分区自动吸收容量差异
check_disk_capacity() {
  required=$(echo "$TASK_JSON" | jq -r '.min_disk_bytes // 0' 2>/dev/null || echo 0)
  if [ -z "$required" ] || [ "$required" = "0" ]; then
    max_end=1048576
    while IFS='|' read -r idx start size; do
      [ -n "$idx" ] || continue
      st=$(size_to_bytes "$start")
      base=$max_end
      if [ "$st" -gt 0 ]; then
        base=$st
        [ "$st" -gt "$max_end" ] && max_end=$st
      fi
      sz=$(size_to_bytes "$size")
      if [ "$sz" -gt 0 ]; then
        end=$((base + sz))
        [ "$end" -gt "$max_end" ] && max_end=$end
      fi
    done <<EOF
$(echo "$PART_TMPL" | jq -r '.[] | "\(.index)|\(.start // "")|\(.size)"')
EOF
    required=$((max_end + 1048576))
  fi
  log "容量预检: 磁盘=$CAPACITY 最小需求=$required"
  if [ "$CAPACITY" -lt "$required" ]; then
    need_g=$(awk -v v="$required" 'BEGIN{printf "%.1f", v/1073741824}')
    have_g=$(awk -v v="$CAPACITY" 'BEGIN{printf "%.1f", v/1073741824}')
    die "目标盘容量不足：至少需要 ${need_g} GiB，当前 ${have_g} GiB；请换更大硬盘或核对镜像模板"
  fi
}

#  EFI 分区兼作版本文件载体；Linux 与 Windows 的 ESP 引导文件不同
set_os_boot_file() {
  OS=$(echo "$TASK_JSON" | jq -r '.manifest.os // "linux"' 2>/dev/null | tr -d '\r' || true)
  [ -n "$OS" ] || OS="linux"
  case "$OS" in
    windows) BOOT_FILE="EFI/Microsoft/Boot/bootmgfw.efi" ;;
    *)       BOOT_FILE="EFI/BOOT/BOOTX64.EFI" ;;
  esac
}

write_version() {
  mount -t vfat -o rw "${DISK}1" /mnt/efi || return 1
  if [ ! -f "/mnt/efi/$BOOT_FILE" ]; then
    umount /mnt/efi 2>/dev/null || true
    log "EFI 分区缺少 $BOOT_FILE，目标机可能无法 UEFI 启动"
    return 1
  fi
  mkdir -p /mnt/efi/.clone
  sys_img=$(echo "$PART_TMPL" | jq -r '.[] | select(.restore==true and .fs!="vfat") | .image // empty' | head -n 1)
  root_sha=""
  if [ -n "$sys_img" ] && [ -f "/tmp/clone/$sys_img" ]; then
    root_sha=$(sha256sum "/tmp/clone/$sys_img" | awk '{print $1}')
  fi
  jq -nc --arg version "$TARGET_VERSION" --arg os "$OS" --arg sha256 "$root_sha" \
    '{version:$version,os:$os,sha256:$sha256}' > /mnt/efi/.clone/version.json || { umount /mnt/efi 2>/dev/null || true; return 1; }
  umount /mnt/efi || return 1
}

# 按 manifest.partitions 动态重建 GPT（支持 Linux 与 Windows 的 MSR/NTFS 布局）
rebuild_partitions() {
  args="--zap-all -a 1MiB"
  # 用 | 分隔以保留空的 start 字段，避免 read 合并连续空格导致字段错位
  while IFS='|' read -r idx ptype start size label; do
    [ -n "$idx" ] || continue
    st="${start:-0}"
    label=$(printf '%s' "$label" | tr -d '\r')
    if [ "$size" = "rest" ] || [ "$size" = "0" ]; then
      end="0"
    else
      end="+$size"
    fi
    args="$args -n ${idx}:${st}:${end} -t ${idx}:${ptype} -c ${idx}:${label}"
  done <<EOF
$(echo "$PART_TMPL" | jq -r '.[] | "\(.index)|\(.type)|\(.start // "")|\(.size)|\(.label)"')
EOF
  log "sgdisk $args"
  # shellcheck disable=SC2086
  sgdisk $args "$DISK" || return 1
  partprobe "$DISK" 2>/dev/null || true
  i=0
  while [ "$i" -lt 20 ]; do
    ready=1
    for idx in $(echo "$PART_TMPL" | jq -r '.[].index'); do
      [ -b "${DISK}${idx}" ] || { ready=0; break; }
    done
    [ "$ready" = "1" ] && return 0
    sleep 0.5
    i=$((i + 1))
  done
  log "分区设备未全部就绪"
  return 1
}

format_partitions() {
  while IFS='|' read -r idx fs label do_format; do
    do_format=$(printf '%s' "$do_format" | tr -d '\r')
    [ "$do_format" = "true" ] || continue
    label=$(printf '%s' "$label" | tr -d '\r')
    dev="${DISK}${idx}"
    case "$fs" in
      vfat) mkfs.vfat -F32 -n "$label" "$dev" || return 1 ;;
      ext4) mkfs.ext4 -F -L "$label" "$dev" || return 1 ;;
      xfs)  mkfs.xfs -f -L "$label" "$dev" || return 1 ;;
      ntfs) (mkfs.ntfs -Q -F -L "$label" "$dev" 2>/dev/null || mkntfs -Q -F -L "$label" "$dev") || return 1 ;;
      none) ;;
      *)    log "跳过未知文件系统 $fs" ;;
    esac
  done <<EOF
$(echo "$PART_TMPL" | jq -r '.[] | "\(.index)|\(.fs)|\(.label)|\((.format // true)|tostring)"')
EOF
  return 0
}

log "clone-client start: server=$SERVER iface=$IFACE disk=$DISK"
MAC=$(tr 'A-Z' 'a-z' < "/sys/class/net/$IFACE/address" 2>/dev/null)
[ -n "$MAC" ] || die "无法读取 $IFACE 的 MAC 地址"

if [ ! -b "$DISK" ]; then
  DISK=$(lsblk -dn -o NAME,TYPE 2>/dev/null | awk '$2=="disk"{print "/dev/"$1; exit}')
fi
[ -b "$DISK" ] || die "找不到目标磁盘 $DISK"
CAPACITY=$(blockdev --getsize64 "$DISK" 2>/dev/null || echo 0)
log "mac=$MAC disk=$DISK capacity=$CAPACITY"

# 重建分区前读取 EFI 分区上的版本文件
read_local_version() {
  CURRENT_VERSION=""
  if mount -t vfat -o ro "${DISK}1" /mnt/efi 2>/dev/null; then
    if [ -f /mnt/efi/.clone/version.json ]; then
      CURRENT_VERSION=$(jq -r '.version // empty' /mnt/efi/.clone/version.json 2>/dev/null || true)
    fi
    umount /mnt/efi 2>/dev/null || true
  fi
}
read_local_version
log "local version: ${CURRENT_VERSION:-<none>}"

for dmi in sys_vendor product_name product_version board_name; do
  [ -r "/sys/class/dmi/id/$dmi" ] || continue
  v=$(tr -d '\0' < "/sys/class/dmi/id/$dmi" 2>/dev/null | tr -d '\r\n' | sed 's/^ *//;s/ *$//')
  [ -n "$v" ] && CLIENT_MODEL="$CLIENT_MODEL $v"
done
CLIENT_MODEL=$(printf '%s' "$CLIENT_MODEL" | sed 's/^ *//;s/ *$//')
log "dmi model: ${CLIENT_MODEL:-<unknown>} group override: ${OVERRIDE_GROUP:-<auto>}"

REG_BODY=$(jq -nc --arg mac "$MAC" --arg ip "$(ip -4 -o addr show dev "$IFACE" | awk '{split($4,a,"/"); print a[1]; exit}')" \
  --arg disk "$DISK" --argjson capacity_bytes "$CAPACITY" --argjson uefi 1 \
  --arg current_image_version "$CURRENT_VERSION" \
  --arg group "$OVERRIDE_GROUP" --arg model "$CLIENT_MODEL" --arg vlan "$VLAN_OVERRIDE" \
  '{mac:$mac,ip:$ip,disk:$disk,capacity_bytes:$capacity_bytes,uefi:$uefi,current_image_version:$current_image_version,group:$group,model:$model,vlan:$vlan}')
curl -fsS -m 15 -H 'Content-Type: application/json' -H "X-Token: $TOKEN" \
  -d "$REG_BODY" -o /tmp/register.json "$SERVER/api/register" >>"$LOG" 2>&1 || die "POST /api/register 失败"
cat /tmp/register.json >>"$LOG" 2>/dev/null || true
CLIENT_GROUP=$(jq -r '.group // "default"' /tmp/register.json 2>/dev/null || echo default)
log "registered group: $CLIENT_GROUP"
report "registered" 5 "running" "客户端已注册，型号组 $CLIENT_GROUP，等待任务" ""

# 轮询任务；delta 失败回退后再次轮询会拿到 full 模式任务
poll_task() {
  i=0
  while [ "$i" -lt 900 ]; do
    RESP=$(curl -fsS -m 10 "$SERVER/api/task?mac=$MAC" 2>/dev/null) || RESP='{"pending":false}'
    PENDING=$(echo "$RESP" | jq -r '.pending // false' 2>/dev/null || echo false)
    if [ "$PENDING" = "true" ]; then
      TASK_JSON="$RESP"
      return 0
    fi
    i=$((i + 1))
    sleep 2
  done
  return 1
}

TASK_JSON=""
poll_task || die "等待任务超时（30 分钟）"

TASK_ID=$(echo "$TASK_JSON" | jq -r '.task_id')
MODE=$(echo "$TASK_JSON" | jq -r '.mode')
TARGET_VERSION=$(echo "$TASK_JSON" | jq -r '.target_version')
PART_TMPL=$(echo "$TASK_JSON" | jq -c '.manifest.partitions')
FILES_JSON=$(echo "$TASK_JSON" | jq -c '.manifest.files')
STREAMS_JSON=$(echo "$TASK_JSON" | jq -c '.streams')
START_TIMEOUT=$(echo "$TASK_JSON" | jq -r '.start_timeout // 600')
READY_TIMEOUT=$(echo "$TASK_JSON" | jq -r '.delta.ready_timeout // 900')
TRANSPORT=$(echo "$TASK_JSON" | jq -r '.transport // "multicast"')
UNICAST_FALLBACK=$(echo "$TASK_JSON" | jq -r '.unicast_fallback // true')
IMAGE_ID=$(echo "$TASK_JSON" | jq -r '.image_id // 0')
DELTA_URL=$(echo "$TASK_JSON" | jq -r '.delta.url // empty')
set_os_boot_file
TASK_GROUP=$(echo "$TASK_JSON" | jq -r '.group // "default"')
log "got task=$TASK_ID mode=$MODE os=$OS group=$TASK_GROUP target=$TARGET_VERSION transport=$TRANSPORT unicast_fallback=$UNICAST_FALLBACK start_timeout=$START_TIMEOUT"
[ "$MODE" = "full" ] || [ "$MODE" = "delta" ] || die "不支持的模式 $MODE"
if [ "$TASK_GROUP" != "default" ] && [ "$CLIENT_GROUP" != "default" ] && [ "$TASK_GROUP" != "$CLIENT_GROUP" ]; then
  die "型号组不匹配：本机 [$CLIENT_GROUP]，任务镜像 [$TASK_GROUP]，已拒绝下发以防混发"
fi

mkdir -p /tmp/clone

# ---------------- delta 块级 CDC 增量流程（失败返回 2 触发回退全量） ----------------
run_delta() {
  [ -x "$CLONE_CDC" ] || { log "缺少 $CLONE_CDC，无法执行增量"; return 2; }
  RESTORE_IDX=$(echo "$PART_TMPL" | jq -r '.[] | select(.restore==true) | .index')
  [ -n "$RESTORE_IDX" ] || { log "分区模板无 restore 分区"; return 2; }
  for idx in $RESTORE_IDX; do
    [ -b "${DISK}${idx}" ] || { log "缺少分区设备 ${DISK}${idx}，需先全量同传"; return 2; }
  done

  report "indexing" 12 "running" "扫描本地分区 CDC 块索引" ""
  for idx in $RESTORE_IDX; do
    log "clone-cdc index ${DISK}${idx} -> /tmp/local-p${idx}.idx"
    "$CLONE_CDC" index "${DISK}${idx}" "/tmp/local-p${idx}.idx" "local-p${idx}" || return 2
    curl -fsS -m 120 -X POST -H "X-Token: $TOKEN" -H 'Content-Type: text/plain' \
      --data-binary "@/tmp/local-p${idx}.idx" \
      "$SERVER/api/delta/index?mac=$MAC&task_id=$TASK_ID&partition=$idx" >>"$LOG" 2>&1 || return 2
  done

  report "waiting_delta" 18 "running" "等待其余目标机上报块索引并生成差异包" ""
  i=0
  READY="false"
  DELTA_RESP=""
  while [ "$i" -lt "$READY_TIMEOUT" ]; do
    DELTA_RESP=$(curl -fsS -m 15 "$SERVER/api/delta/ready?mac=$MAC&task_id=$TASK_ID" 2>/dev/null) || DELTA_RESP='{"ready":false}'
    READY=$(echo "$DELTA_RESP" | jq -r '.ready // false' 2>/dev/null || echo false)
    if [ "$READY" = "true" ]; then break; fi
    if echo "$DELTA_RESP" | jq -e '.error' >/dev/null 2>&1; then
      log "delta 包生成失败: $DELTA_RESP"
      return 2
    fi
    i=$((i + 2))
    sleep 2
  done
  [ "$READY" = "true" ] || { log "等待 delta 包超时"; return 2; }
  DELTA_NAME=$(echo "$DELTA_RESP" | jq -r '.stream.name')
  DELTA_PORT=$(echo "$DELTA_RESP" | jq -r '.stream.portbase')
  log "delta ready: $DELTA_NAME portbase=$DELTA_PORT stats=$(echo "$DELTA_RESP" | jq -c '.stats // {}')"

  report "receiving" 40 "running" "接收差异块" ""
  recv_stream "$DELTA_NAME" "$DELTA_PORT" "no" "$DELTA_URL" || return 2

  report "applying" 70 "running" "校验并写入差异块" ""
  set --
  for idx in $RESTORE_IDX; do
    set -- "$@" "${idx}=${DISK}${idx}:/tmp/local-p${idx}.idx"
  done
  "$CLONE_CDC" apply "/tmp/clone/$DELTA_NAME" "$@" || return 2

  report "verifying" 90 "running" "校验 EFI 引导文件并写入版本" ""
  write_version || return 2
  sync
  CURRENT_VERSION="$TARGET_VERSION"
  report "done" 100 "done" "增量同传完成，即将重启" ""
  log "SUCCESS(delta): task=$TASK_ID target=$TARGET_VERSION, rebooting"
  sleep 1
  reboot -f
  return 0
}

# ---------------- full 全量流程 ----------------
run_full() {
  check_disk_capacity
  report "receiving" 10 "running" "开始接收镜像" ""
  NEED_KB=$(echo "$FILES_JSON" | jq -r '[.[].size // 0] | add // 0' | awk '{printf "%d", $1/1024*1.15}')
  AVAIL_KB=$(awk '/MemAvailable/{print $2}' /proc/meminfo | head -n 1)
  [ -n "$AVAIL_KB" ] || AVAIL_KB=0
  LIMIT_KB=$((AVAIL_KB * 80 / 100))
  if [ "$NEED_KB" -gt "$LIMIT_KB" ]; then
    die "内存 tmpfs 空间不足：需要约 ${NEED_KB}KB，可用 ${AVAIL_KB}KB（镜像总大小需小于可用内存的 80%）"
  fi

  while read -r name portbase url; do
    [ -n "$name" ] || continue
    recv_stream "$name" "$portbase" "yes" "$url" || die "接收 $name 失败"
  done <<EOF
$(echo "$STREAMS_JSON" | jq -r '.[] | "\(.name) \(.portbase) \(.url // "")"')
EOF

  report "partitions" 60 "running" "接收完成，开始重建 GPT 分区" ""
  rebuild_partitions || die "sgdisk 重建 GPT 失败"
  format_partitions || die "格式化分区失败"

  report "restoring" 75 "running" "分区就绪，开始 partclone 恢复" ""
  while read -r idx img fs; do
    [ -n "$img" ] || continue
    src="/tmp/clone/$img"
    [ -f "$src" ] || die "缺少镜像文件 $src"
    dev="${DISK}${idx}"
    case "$fs" in
      vfat) tool=partclone.vfat ;;
      ext4) tool=partclone.ext4 ;;
      xfs)  tool=partclone.xfs ;;
      ntfs) tool=partclone.ntfs ;;
      *)    die "不支持的文件系统 $fs" ;;
    esac
    log "restore $src -> $dev via $tool"
    "$tool" -r -s "$src" -o "$dev" || die "$tool 恢复 $dev 失败"
  done <<EOF
$(echo "$PART_TMPL" | jq -r '.[] | select(.restore==true) | "\(.index) \(.image // "") \(.fs)"')
EOF

  report "verifying" 90 "running" "校验 EFI 引导文件并写入版本" ""
  write_version || die "写入版本文件失败"
  sync
  CURRENT_VERSION="$TARGET_VERSION"
  report "done" 100 "done" "同传完成，即将重启" ""
  log "SUCCESS(full): task=$TASK_ID target=$TARGET_VERSION, rebooting"
  sleep 1
  reboot -f
}

if [ "$MODE" = "delta" ]; then
  ( run_delta )
  rc=$?
  if [ "$rc" -eq 0 ]; then
    exit 0
  fi
  if [ "$rc" -ne 2 ]; then
    die "增量流程异常退出 ($rc)"
  fi
  log "delta 失败，上报回退全量并重新排队"
  report "fallback_to_full" "$PROGRESS" "fallback" "增量失败，回退全量同传" ""
  # 删除已生成索引，避免旧索引污染后续 delta 会话
  rm -f /tmp/local-p*.idx
  poll_task || die "等待全量任务超时"
  TASK_ID=$(echo "$TASK_JSON" | jq -r '.task_id')
  MODE=$(echo "$TASK_JSON" | jq -r '.mode')
  TARGET_VERSION=$(echo "$TASK_JSON" | jq -r '.target_version')
  PART_TMPL=$(echo "$TASK_JSON" | jq -c '.manifest.partitions')
  FILES_JSON=$(echo "$TASK_JSON" | jq -c '.manifest.files')
  STREAMS_JSON=$(echo "$TASK_JSON" | jq -c '.streams')
  START_TIMEOUT=$(echo "$TASK_JSON" | jq -r '.start_timeout // 600')
  TRANSPORT=$(echo "$TASK_JSON" | jq -r '.transport // "multicast"')
  UNICAST_FALLBACK=$(echo "$TASK_JSON" | jq -r '.unicast_fallback // true')
  set_os_boot_file
  [ "$MODE" = "full" ] || die "回退后仍收到非全量任务: $MODE"
  log "fallback task=$TASK_ID mode=$MODE"
fi

run_full
