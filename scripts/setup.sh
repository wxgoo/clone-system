#!/bin/sh
# L1 傻瓜式部署向导：自动探测网卡与网段、生成 Token、渲染配置、一键部署并自检。
# 用法：sh scripts/setup.sh
# 无人值守：SETUP_IP=192.168.10.1 SETUP_IFACE=eth0 sh scripts/setup.sh --non-interactive
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
CFG="$ROOT_DIR/config/config.yaml"
NON_INTERACTIVE=0
[ "${1:-}" = "--non-interactive" ] && NON_INTERACTIVE=1

ask() {
  prompt="$1"; default="$2"; var="$3"
  if [ "$NON_INTERACTIVE" = "1" ]; then
    eval "$var=\"$default\""
    return 0
  fi
  printf '%s [%s]: ' "$prompt" "$default"
  read -r ans || ans=""
  [ -n "$ans" ] || ans="$default"
  eval "$var=\"$ans\""
}

command -v ip >/dev/null || { echo "缺少 ip 命令（iproute2）" >&2; exit 1; }

# 1. 自动探测网卡
IFACE="${SETUP_IFACE:-$(ip route 2>/dev/null | awk '/^default/{print $5; exit}')}"
if [ -z "$IFACE" ]; then
  IFACE=$(ip -o link show 2>/dev/null | awk -F': ' '$2 != "lo" {sub(/@.*/,"",$2); print $2; exit}')
fi
[ -n "$IFACE" ] || { echo "无法自动探测网卡，请设置 SETUP_IFACE" >&2; exit 1; }
ask "同传网段网卡" "$IFACE" IFACE

# 2. 自动探测 IP / 网段 / 网关
CURR_IP=$(ip -4 -o addr show dev "$IFACE" 2>/dev/null | awk '{split($4,a,"/"); print a[1]; exit}' || true)
CURR_GW=$(ip route 2>/dev/null | awk '/^default/ && $5==ENVIRON["IFACE"] {print $3; exit}' || true)
SUBNET=$(printf '%s' "${CURR_IP:-192.168.10.1}" | awk -F. '{print $1"."$2"."$3}')
PUBLIC_IP="${SETUP_IP:-${CURR_IP:-${SUBNET}.1}}"
GATEWAY="${SETUP_GATEWAY:-${CURR_GW:-${SUBNET}.1}}"
ask "管理机静态 IP（同传网段）" "$PUBLIC_IP" PUBLIC_IP
SUBNET=$(printf '%s' "$PUBLIC_IP" | awk -F. '{print $1"."$2"."$3}')
ask "DHCP 网关" "$GATEWAY" GATEWAY
DHCP_RANGE="${SETUP_DHCP_RANGE:-${SUBNET}.100,${SUBNET}.200,12h}"
ask "DHCP 地址池" "$DHCP_RANGE" DHCP_RANGE

# 2b. 跨 VLAN / 多子网模式
ask "是否跨 VLAN 同传（y/n）" "${SETUP_VLAN:-n}" VLAN_YES
case "$VLAN_YES" in
  y|Y|yes|YES)
    VLAN_ENABLED=true
    VLAN_BATCH=true
    VLAN_UNICAST=true
    ask "使用 PXE proxy DHCP（y=各 VLAN 保留原 DHCP，推荐）" "${SETUP_PROXY_DHCP:-y}" PROXY_YES
    case "$PROXY_YES" in
      y|Y|yes|YES) PROXY_DHCP=true ;;
      *)           PROXY_DHCP=false ;;
    esac
    ask "VLAN 子网前缀长度（按 IP 推导 VLAN）" "${SETUP_VLAN_PREFIX:-24}" VLAN_PREFIX_LEN
    ;;
  *)
    VLAN_ENABLED=false
    VLAN_BATCH=true
    VLAN_UNICAST=true
    PROXY_DHCP=false
    VLAN_PREFIX_LEN=24
    ;;
esac

# 3. 生成或指定 Token
if [ -n "${SETUP_TOKEN:-}" ]; then
  TOKEN="$SETUP_TOKEN"
else
  TOKEN=$(od -An -tx1 -N24 /dev/urandom | tr -d ' \n')
fi
ask "管理 Token（Web 登录与客户端公用）" "$TOKEN" TOKEN

# 4. 型号组规则：留空时直接用 DMI 型号自动分组（不同型号天然隔离）
GROUP_LINES=""
if [ -n "${SETUP_GROUPS:-}" ]; then
  GROUP_LINES="$SETUP_GROUPS"
elif [ "$NON_INTERACTIVE" = "0" ]; then
  echo
  echo "型号组匹配规则（不同型号各用各的镜像）："
  echo "  直接回车 = 零配置，按 DMI product_name 自动分组（推荐）"
  echo "  也可按 组名:DMI关键字 输入多行，例如 lab-a:ThinkCentre|M720t，空行结束"
  while true; do
    printf '> '
    read -r line || break
    [ -z "$line" ] && break
    GROUP_LINES="$GROUP_LINES
$line"
  done
fi

GROUP_YAML=""
while IFS= read -r line; do
  [ -n "$line" ] || continue
  gname=$(printf '%s' "$line" | awk -F: '{print $1}' | tr 'A-Z' 'a-z')
  gpat=$(printf '%s' "$line" | cut -d: -f2-)
  [ -n "$gname" ] && [ -n "$gpat" ] || continue
  GROUP_YAML="${GROUP_YAML}  - {name: \"$gname\", match_pattern: \"$gpat\"}
"
done <<EOF
$GROUP_LINES
EOF
[ -n "$GROUP_YAML" ] || GROUP_YAML="# 留空 = 直接按 DMI product_name 自动分组，不同型号各走各的镜像
"

echo
echo "=== 部署参数 ==="
echo "网卡:       $IFACE"
echo "管理 IP:    $PUBLIC_IP"
echo "网关:       $GATEWAY"
echo "DHCP 池:    $DHCP_RANGE"
echo "跨 VLAN:    $VLAN_ENABLED (proxy_dhcp=$PROXY_DHCP, 子网前缀 /$VLAN_PREFIX_LEN)"
echo "Token:      $TOKEN"
echo "型号组:     $([ -n "$GROUP_YAML" ] && echo '自定义规则' || echo 'DMI 自动分组')"
echo

[ -f "$CFG" ] && cp "$CFG" "$CFG.bak"
cat > "$CFG" <<EOF
server:
  host: 0.0.0.0
  port: 8000
  public_ip: $PUBLIC_IP
  token: "$TOKEN"

network:
  interface: $IFACE
  dhcp_range: "$DHCP_RANGE"
  gateway: $GATEWAY
  proxy_dhcp: $PROXY_DHCP
  dhcp_relay_ranges: []
  vlan_prefix_len: $VLAN_PREFIX_LEN

paths:
  images_dir: /opt/clone/images
  http_root: /opt/clone/http
  tftp_root: /opt/clone/tftp

udpcast:
  base_portbase: 9000
  efi_portbase: 9001
  min_receivers_default: 1
  timeout_seconds: 600

delta:
  enabled: true
  delta_portbase: 9002
  ready_timeout_seconds: 900
  chunk_dir: chunks
  index_dir: cdc
  max_index_bytes: 268435456

vlan:
  enabled: $VLAN_ENABLED
  batch_by_subnet: $VLAN_BATCH
  unicast_fallback: $VLAN_UNICAST
  default_transport: auto
  port_step: 10
  max_batches: 16

groups:
${GROUP_YAML}
partition_template:
  os: linux
  disk: /dev/sda
  alignment: "1MiB"
  partitions:
    - {index: 1, type: "EF00", start: "1MiB", size: "300M", fs: "vfat", label: "EFI", restore: true, image: "efi.vfat.img"}
    - {index: 2, type: "8300", start: "0", size: "100G", fs: "ext4", label: "System", restore: true, image: "root.ext4.img"}
    - {index: 3, type: "8300", start: "0", size: "rest", fs: "ext4", label: "Data", restore: false, format: true}
EOF

echo ">>> 开始安装服务与部署预编译产物..."
sh "$ROOT_DIR/scripts/deploy.sh"

echo
echo ">>> 运行部署自检..."
if sh "$ROOT_DIR/scripts/acceptance-test.sh"; then
  echo "自检通过"
else
  echo "WARN: 自检有未通过项，请查看上方 FAIL 行" >&2
fi

cat <<EOF

============================================================
 部署完成
============================================================
 Web 管理台 : http://$PUBLIC_IP:8000/
 Token      : $TOKEN
 配置文件   : $CFG （原配置已备份为 config.yaml.bak）

 接下来只需 3 步：
 1. 母机在线封装后关机，用救援 Linux 执行：
    sh scripts/make-image.sh --name <型号组> --version v1 --os windows \\
      --disk /dev/sda --upload http://$PUBLIC_IP:8000 $TOKEN
 2. 打开 Web 管理台，输入 Token，点「扫描镜像」
 3. 在「一键同传」里选型号组，点「开始同传」
    同组机器按 DMI 自动识别，不同型号各走各的镜像，绝不会混发。
============================================================
EOF
