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

PUBLIC_IP=$(cfg_get public_ip)
PORT=$(cfg_get port)
TOKEN=$(cfg_get token)
IFACE=$(cfg_get interface)
DHCP_RANGE=$(cfg_get dhcp_range)
GATEWAY=$(cfg_get gateway)
IMAGES_DIR=$(cfg_get images_dir)
HTTP_ROOT=$(cfg_get http_root)
TFTP_ROOT=$(cfg_get tftp_root)
INSTALL_DIR=/opt/clone

echo "=== 部署参数 ==="
echo "public_ip=$PUBLIC_IP port=$PORT iface=$IFACE dhcp_range=$DHCP_RANGE"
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
render "$ROOT_DIR/configs/dnsmasq.conf" /etc/dnsmasq.d/clone.conf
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
  ufw allow 9000:9002/udp
elif command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
  firewall-cmd --permanent --add-service=dhcp
  firewall-cmd --permanent --add-service=tftp
  firewall-cmd --permanent --add-port=80/tcp
  firewall-cmd --permanent --add-port="$PORT/tcp"
  firewall-cmd --permanent --add-port=9000-9002/udp
  firewall-cmd --reload
fi

# 编译管理端
cd "$ROOT_DIR"
cargo build --release
cp target/release/clone-server "$INSTALL_DIR/bin/clone-server"
cp target/release/clone-cdc "$INSTALL_DIR/bin/clone-cdc"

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
