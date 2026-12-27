#!/bin/sh
# 管理机一键部署脚本（Debian 12 / Ubuntu 22.04+ / Rocky 9 / Alma 9）
# 用法：在 clone-system 目录执行 sh scripts/deploy.sh
set -eu

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
CFG="$ROOT_DIR/config/config.yaml"
[ -f "$CFG" ] || { echo "找不到 $CFG" >&2; exit 1; }

cfg_get() {
  awk -v k="$1" '$0 ~ "^"k":" {sub("^"k":[[:space:]]*",""); gsub(/^"|"$/,""); print; exit}' "$CFG"
}
# 读取指定顶层段内的键（避免 vlan.enabled 与 delta.enabled 重名）
cfg_section_get() {
  awk -v sec="$1" -v k="$2" '
    $0 ~ "^"sec":" {insec=1; next}
    insec && $0 ~ /^[a-zA-Z_]/ {insec=0}
    insec && $0 ~ "^[[:space:]]*"k":" {
      sub("^.*"k":[[:space:]]*",""); sub(/[[:space:]]*#.*$/,""); gsub(/^"|"$/,""); print; exit
    }' "$CFG"
}

PUBLIC_IP=$(cfg_get public_ip)
PORT=$(cfg_get port)
TOKEN=$(cfg_get token)
IFACE=$(cfg_get interface)
DHCP_RANGE=$(cfg_get dhcp_range)
GATEWAY=$(cfg_get gateway)
PROXY_DHCP=$(cfg_section_get network proxy_dhcp)
VLAN_PREFIX_LEN=$(cfg_section_get network vlan_prefix_len)
VLAN_ENABLED=$(cfg_section_get vlan enabled)
VLAN_MAX_BATCHES=$(cfg_section_get vlan max_batches)
VLAN_PORT_STEP=$(cfg_section_get vlan port_step)
IMAGES_DIR=$(cfg_get images_dir)
HTTP_ROOT=$(cfg_get http_root)
TFTP_ROOT=$(cfg_get tftp_root)
INSTALL_DIR=/opt/clone

[ -n "$PROXY_DHCP" ] || PROXY_DHCP=false
[ -n "$VLAN_PREFIX_LEN" ] || VLAN_PREFIX_LEN=24
[ -n "$VLAN_ENABLED" ] || VLAN_ENABLED=false
[ -n "$VLAN_MAX_BATCHES" ] || VLAN_MAX_BATCHES=16
[ -n "$VLAN_PORT_STEP" ] || VLAN_PORT_STEP=10
UDP_PORT_MAX=$((9000 + VLAN_MAX_BATCHES * VLAN_PORT_STEP + 40))

echo "=== 部署参数 ==="
echo "public_ip=$PUBLIC_IP port=$PORT iface=$IFACE dhcp_range=$DHCP_RANGE"
echo "proxy_dhcp=$PROXY_DHCP vlan_enabled=$VLAN_ENABLED vlan_prefix_len=$VLAN_PREFIX_LEN udp_port_max=$UDP_PORT_MAX"
echo "images=$IMAGES_DIR http=$HTTP_ROOT tftp=$TFTP_ROOT"

if command -v apt-get >/dev/null 2>&1; then
  apt-get update
  DEBIAN_FRONTEND=noninteractive apt-get install -y dnsmasq nginx udpcast gdisk partclone \
    dosfstools e2fsprogs curl iproute2 jq zstd
elif command -v dnf >/dev/null 2>&1 || command -v yum >/dev/null 2>&1; then
  PKG=$(command -v dnf || command -v yum)
  $PKG install -y epel-release || true
  $PKG install -y dnsmasq nginx udpcast gdisk partclone dosfstools e2fsprogs curl iproute2 jq zstd
else
  echo "不支持的发行版：未找到 apt-get / dnf / yum" >&2
  exit 1
fi

mkdir -p "$INSTALL_DIR/bin" "$INSTALL_DIR/config" "$INSTALL_DIR/images" \
         "$INSTALL_DIR/http" "$INSTALL_DIR/tftp" "$INSTALL_DIR/logs"
cp "$CFG" "$INSTALL_DIR/config/config.yaml"
cp "$ROOT_DIR/static/index.html" "$INSTALL_DIR/config/index.html"

# 渲染服务配置
render() {
  sed -e "s|__PUBLIC_IP__|$PUBLIC_IP|g" \
      -e "s|__PORT__|$PORT|g" \
      -e "s|__TOKEN__|$TOKEN|g" \
      -e "s|__IFACE__|$IFACE|g" \
      -e "s|__DHCP_RANGE__|$DHCP_RANGE|g" \
      -e "s|__GATEWAY__|$GATEWAY|g" \
      -e "s|__IMAGES_DIR__|$IMAGES_DIR|g" \
      -e "s|__HTTP_ROOT__|$HTTP_ROOT|g" \
      -e "s|__TFTP_ROOT__|$TFTP_ROOT|g" \
      "$1" > "$2"
}
# 根据 proxy_dhcp / dhcp_relay_ranges 生成 dnsmasq 的 DHCP 行
RELAY_LINES=$(awk '
  /^network:/ {insec=1; next}
  insec && /^[a-zA-Z_]/ {insec=0; inlist=0}
  insec && /dhcp_relay_ranges:/ {inlist=1; next}
  inlist && /^[[:space:]]*-[[:space:]]*"/ {
    sub(/^[[:space:]]*-[[:space:]]*"/, ""); sub(/".*$/, ""); print
  }' "$CFG")
if [ "$PROXY_DHCP" = "true" ]; then
  DHCP_LINES="dhcp-range=__PUBLIC_IP__,proxy"
  echo "模式: PXE proxy DHCP（IP/网关由各 VLAN 原 DHCP 分配）"
else
  DHCP_LINES="dhcp-range=__DHCP_RANGE__
dhcp-option=3,__GATEWAY__
dhcp-option=6,__GATEWAY__"
  vidx=0
  for r in $RELAY_LINES; do
    vidx=$((vidx + 1))
    pool=${r%%|*}
    rgw=${r#*|}
    if [ "$rgw" != "$r" ] && [ -n "$rgw" ]; then
      # 格式: "192.168.20.100,192.168.20.200,12h|192.168.20.1"
      DHCP_LINES="$DHCP_LINES
dhcp-range=set:vlan$vidx,$pool
dhcp-option=tag:vlan$vidx,3,$rgw
dhcp-option=tag:vlan$vidx,6,$rgw"
    else
      DHCP_LINES="$DHCP_LINES
dhcp-range=$pool"
    fi
  done
  echo "模式: 全功能 DHCP + PXE（跨 VLAN 需 DHCP 中继）"
fi
PXE_LINES='dhcp-boot=ipxe.efi,,__PUBLIC_IP__
pxe-service=x86-64, "Clone UEFI x86_64", ipxe.efi,__PUBLIC_IP__'
printf '%s\n' "$DHCP_LINES" > /tmp/clone-dhcp-lines
printf '%s\n' "$PXE_LINES" > /tmp/clone-pxe-lines
sed -e "/^__DHCP_LINES__$/r /tmp/clone-dhcp-lines" \
    -e "/^__PXE_LINES__$/r /tmp/clone-pxe-lines" \
    "$ROOT_DIR/configs/dnsmasq.conf" \
  | sed '/^__DHCP_LINES__$/d; /^__PXE_LINES__$/d' > /tmp/clone-dnsmasq.tmpl
render /tmp/clone-dnsmasq.tmpl /etc/dnsmasq.d/clone.conf
rm -f /tmp/clone-dnsmasq.tmpl /tmp/clone-dhcp-lines /tmp/clone-pxe-lines
render "$ROOT_DIR/configs/boot.ipxe" "$TFTP_ROOT/boot.ipxe"
render "$ROOT_DIR/configs/nginx.conf" "$HTTP_ROOT/nginx.conf"

# 获取 ipxe.efi
IPXE_EFI=""
for p in "$ROOT_DIR/ipxe.efi" /usr/share/ipxe/ipxe.efi /usr/lib/ipxe/ipxe.efi /boot/ipxe.efi; do
  [ -f "$p" ] && { IPXE_EFI="$p"; break; }
done
if [ -z "$IPXE_EFI" ]; then
  echo "下载 ipxe.efi ..."
  curl -fsSL -o "$TFTP_ROOT/ipxe.efi" https://boot.ipxe.org/ipxe.efi || {
    echo "无法获取 ipxe.efi，请手动下载 https://boot.ipxe.org/ipxe.efi 放到 $TFTP_ROOT/ipxe.efi" >&2
    exit 1
  }
else
  cp "$IPXE_EFI" "$TFTP_ROOT/ipxe.efi"
fi

# nginx 配置
if [ -d /etc/nginx/sites-enabled ]; then
  ln -sf "$HTTP_ROOT/nginx.conf" /etc/nginx/sites-enabled/clone.conf
  [ -f /etc/nginx/sites-enabled/default ] && rm -f /etc/nginx/sites-enabled/default
else
  ln -sf "$HTTP_ROOT/nginx.conf" /etc/nginx/conf.d/clone.conf
fi

# 防火墙
if command -v ufw >/dev/null 2>&1 && ufw status | grep -q '^Status: active'; then
  ufw allow 67/udp
  ufw allow 69/udp
  ufw allow 80/tcp
  ufw allow "$PORT/tcp"
  ufw allow "9000:$UDP_PORT_MAX/udp"
elif command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd --permanent --add-service=dhcp
  firewall-cmd --permanent --add-service=tftp
  firewall-cmd --permanent --add-port=80/tcp
  firewall-cmd --permanent --add-port="$PORT/tcp"
  firewall-cmd --permanent --add-port="9000-$UDP_PORT_MAX/udp"
  firewall-cmd --reload
fi

# 管理端二进制：优先使用 dist/ 预编译产物，管理机无需安装 Rust
if [ -x "$ROOT_DIR/dist/clone-server.linux" ] && [ -x "$ROOT_DIR/dist/clone-cdc" ]; then
  echo "使用 dist/ 预编译产物（免编译）"
  cp "$ROOT_DIR/dist/clone-server.linux" "$INSTALL_DIR/bin/clone-server"
  cp "$ROOT_DIR/dist/clone-cdc" "$INSTALL_DIR/bin/clone-cdc"
elif [ -x "$ROOT_DIR/target/release/clone-server" ] && [ -x "$ROOT_DIR/target/release/clone-cdc" ]; then
  cp "$ROOT_DIR/target/release/clone-server" "$INSTALL_DIR/bin/clone-server"
  cp "$ROOT_DIR/target/release/clone-cdc" "$INSTALL_DIR/bin/clone-cdc"
else
  echo "未找到预编译产物，使用 cargo 编译管理端..."
  cd "$ROOT_DIR"
  cargo build --release
  cp target/release/clone-server "$INSTALL_DIR/bin/clone-server"
  cp target/release/clone-cdc "$INSTALL_DIR/bin/clone-cdc"
fi
chmod +x "$INSTALL_DIR/bin/clone-server" "$INSTALL_DIR/bin/clone-cdc"

# 预编译 PXE 引导文件
if [ -f "$ROOT_DIR/dist/vmlinuz" ]; then
  cp "$ROOT_DIR/dist/vmlinuz" "$HTTP_ROOT/vmlinuz"
fi
if [ -f "$ROOT_DIR/dist/initramfs" ]; then
  cp "$ROOT_DIR/dist/initramfs" "$HTTP_ROOT/initramfs"
elif [ -f "$ROOT_DIR/dist/initramfs.part00" ]; then
  cat "$ROOT_DIR"/dist/initramfs.part* > "$HTTP_ROOT/initramfs"
  (cd "$ROOT_DIR/dist" && sha256sum -c initramfs.sha256)
fi

cat > /etc/systemd/system/clone-server.service <<EOF
[Unit]
Description=LAN Clone Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=$INSTALL_DIR
Environment=CLONE_CONFIG=$INSTALL_DIR/config/config.yaml
Environment=CLONE_DB=sqlite://$INSTALL_DIR/clone.db
ExecStart=$INSTALL_DIR/bin/clone-server
Restart=on-failure
RestartSec=2

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable --now clone-server dnsmasq nginx
systemctl restart dnsmasq nginx

echo "=== 部署完成 ==="
echo "请确认已构建 initramfs 并放入 $HTTP_ROOT/vmlinuz 与 $HTTP_ROOT/initramfs"
echo "Web 管理台: http://$PUBLIC_IP:$PORT/"
echo "自检命令: sh $ROOT_DIR/scripts/acceptance-test.sh"
