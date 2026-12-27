#!/bin/sh
# 部署后自检：进程、接口、TFTP/HTTP 文件、镜像校验、鉴权
set -u
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
CFG="$ROOT_DIR/config/config.yaml"
cfg_get() {
  awk -v k="$1" '$0 ~ "^"k":" {sub("^"k":[[:space:]]*",""); gsub(/^"|"$/,""); print; exit}' "$CFG"
}
PORT=$(cfg_get port)
TOKEN=$(cfg_get token)
HTTP_ROOT=$(cfg_get http_root)
TFTP_ROOT=$(cfg_get tftp_root)
IMAGES_DIR=$(cfg_get images_dir)
BASE="http://127.0.0.1:$PORT"
FAIL=0

check() {
  desc="$1"; shift
  if "$@" >/dev/null 2>&1; then
    echo "PASS  $desc"
  else
    echo "FAIL  $desc"
    FAIL=$((FAIL + 1))
  fi
}

check "clone-server 进程" pgrep -f 'clone-server$'
check "dnsmasq 进程" pgrep -x dnsmasq
check "nginx 进程" pgrep -x nginx
check "/health 返回 ok" sh -c "curl -fsS $BASE/health | grep -q '\"ok\":true'"
check "/api/machines 可访问" curl -fsS "$BASE/api/machines"
check "/api/images 可访问" curl -fsS "$BASE/api/images"
check "X-Token 鉴权（无 token 应 401）" sh -c "code=\$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'Content-Type: application/json' -d '{}' $BASE/api/tasks); [ \"\$code\" = 401 ]"
check "TFTP ipxe.efi 存在" test -s "$TFTP_ROOT/ipxe.efi"
check "TFTP boot.ipxe 存在" test -s "$TFTP_ROOT/boot.ipxe"
check "HTTP vmlinuz 存在" test -s "$HTTP_ROOT/vmlinuz"
check "HTTP initramfs 存在" test -s "$HTTP_ROOT/initramfs"
check "HTTP 可下载 vmlinuz" curl -fsS "http://127.0.0.1/boot/vmlinuz" -o /dev/null
check "clone-cdc 工具已安装" test -x /opt/clone/bin/clone-cdc

for d in "$IMAGES_DIR"/*; do
  [ -f "$d/manifest.json" ] || continue
  echo "--- 校验镜像 $d ---"
  check "manifest JSON 合法" sh -c "jq -e . '$d/manifest.json'"
  for f in $(jq -r '.files[].name' "$d/manifest.json"); do
    check "文件 $f 存在" test -s "$d/$f"
    sha=$(jq -r --arg n "$f" '.files[] | select(.name==$n) | .sha256 // empty' "$d/manifest.json")
    if [ -n "$sha" ]; then
      check "文件 $f sha256 匹配" sh -c "echo '$sha  $d/$f' | sha256sum -c -"
    fi
  done
  if jq -e '.cdc != null' "$d/manifest.json" >/dev/null 2>&1; then
    check "CDC 块仓库存在" test -d "$d/$(jq -r '.cdc.chunk_dir' "$d/manifest.json")"
    for rel in $(jq -r '.cdc.indexes[]' "$d/manifest.json"); do
      check "CDC 索引 $rel 存在" test -s "$d/$rel"
    done
  fi
done

echo "=== 结果: FAIL=$FAIL ==="
[ "$FAIL" -eq 0 ]
