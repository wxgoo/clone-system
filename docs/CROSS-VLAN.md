# 跨 VLAN 同传部署手册

目标机分布在不同 VLAN，但三层路由互通时，同样可以做一键同传，而且**型号组隔离、CDC 增量、磁盘容量预检、D 盘本地制镜像全部照常生效**。

## 1. 先弄清三个网络平面

| 平面 | 协议 | 跨 VLAN 条件 | 本项目现状 |
|---|---|---|---|
| ① PXE 引导 | DHCP 广播（UDP 67/68） | 必须配 DHCP 中继，或各 VLAN 本地 DHCP 指路 | 新增 `network.proxy_dhcp` 与多网段地址池模板 |
| ② 注册 / 任务 / 上报 / 上传 | HTTP 单播（TCP 80/8000） | 路由通 + 防火墙放行即可 | 原有能力，无需改动 |
| ③ 镜像下发 | udpcast 组播 / HTTP 单播（UDP 9000-9200、TCP 8000） | 组播需三层组播路由；或者按 VLAN 分批、或改用 HTTP 单播 | 新增按子网分批、端口错开、HTTP 单播兜底 |

**关键结论**："网络互通"只保证 ②，① 和 ③ 需要按下面的方案配置。

## 2. 推荐方案：PXE proxy DHCP + 按 VLAN 分批组播

各 VLAN 保留原有 DHCP 服务器负责 IP/网关/DNS，同传服务器只在 PXE 阶段回引导文件。镜像下发时每个 VLAN 独立一个任务、独立端口组，组播只在 VLAN 内跑，**不需要动核心交换机的三层组播配置**，也不影响现有业务 DHCP。

### 2.1 交换机 / 原 DHCP 配置

只要在**每个 VLAN 的 DHCP 服务器**上加两条 PXE 选项（以常见 DHCP 服务为例）：

- Option 66（next-server）= 同传管理机 IP
- Option 67（bootfile-name）= `ipxe.efi`

若使用三层交换机 DHCP 中继，则在每个 VLAN 接口上配置 `ip helper-address <同传管理机IP>`，并把同传管理机设为 `proxy_dhcp: true`。

H3C / 华为 / 思科写法示例（按实际设备调整）：

```text
# 三层交换机开启 DHCP 中继（每个 VLAN 都要配）
interface Vlan-interface 20
 ip helper-address 192.168.10.1
#
interface Vlan-interface 30
 ip helper-address 192.168.10.1
```

同传服务器上的 dnsmasq 会自动生成：

```ini
port=0
interface=eth0
bind-interfaces
dhcp-range=192.168.10.1,proxy
dhcp-boot=ipxe.efi,,192.168.10.1
pxe-service=x86-64, "Clone UEFI x86_64", ipxe.efi,192.168.10.1
enable-tftp
tftp-root=/opt/clone/tftp
```

### 2.2 管理机配置

```yaml
network:
  interface: eth0
  dhcp_range: "192.168.10.100,192.168.10.200,12h"   # proxy 模式下仅作占位
  gateway: 192.168.10.1
  proxy_dhcp: true
  vlan_prefix_len: 24

vlan:
  enabled: true
  batch_by_subnet: true
  unicast_fallback: true
  default_transport: auto
  port_step: 10
  max_batches: 16
```

或使用傻瓜式向导：

```sh
sh scripts/setup.sh
# 交互中「是否跨 VLAN 同传」选 y，「PXE proxy DHCP」选 y
```

执行 `sh scripts/deploy.sh` 后，防火墙自动放行 `9000:(9000+max_batches*port_step+40)/udp`，默认覆盖 `9000:9200/udp`。

### 2.3 下发流程

1. 各 VLAN 目标机 PXE 启动，加载 iPXE → `vmlinuz/initramfs` → `clone-client.sh` 上报 DMI 型号、磁盘容量与 IP。
2. 服务端按 `network.vlan_prefix_len` 从 IP 推导子网，例如 `192.168.20.35 → 192.168.20.0/24`、`192.168.30.12 → 192.168.30.0/24`，登记到 `machines.subnet`。
3. Web 管理台「一键同传」选择型号组，保持「按 VLAN/子网分批」勾选，点击开始同传。
4. 服务端按子网创建多个独立任务，每个任务用不同的 `port_shift`（0、10、20…）错开 UDPcast 端口，`min_receivers` = 该 VLAN 目标机数，**各 VLAN 分别开传**。
5. 若某 VLAN 组播仍不通，客户端在 `--start-timeout` 到期后自动回退 `HTTP` 单播下载（镜像文件带 128B `FOGMC1` 标识头 + SHA-256 校验，内容与组播流完全一致）。

## 3. 备选方案 A：DHCP 中继 + 三层组播（一次组播覆盖全部 VLAN）

如果核心交换机支持并允许开启三层组播（PIM-SM/DM + 各 VLAN IGMP Snooping），可让同传服务器做全功能 DHCP 并按 giaddr 分配地址池：

```yaml
network:
  interface: eth0
  dhcp_range: "192.168.10.100,192.168.10.200,12h"
  gateway: 192.168.10.1
  proxy_dhcp: false
  dhcp_relay_ranges:
    - "192.168.20.100,192.168.20.200,12h|192.168.20.1"
    - "192.168.30.100,192.168.30.200,12h|192.168.30.1"
  vlan_prefix_len: 24

vlan:
  enabled: true
  batch_by_subnet: false     # 关掉分批，所有 VLAN 一起组播
  unicast_fallback: true
```

`|` 后是该子网的网关，deploy.sh 会按 dnsmasq tag 正确下发。同时需要：

- 各 VLAN 开启 IGMP Snooping，避免组播在二层泛洪；
- 核心层启用组播路由（PIM）并放行 UDP 9000–9200；
- 若跨多台三层设备，调大 udpcast `--ttl`（当前默认 4 跳，必要时在 `src/udpcast.rs` 调整）。

## 4. 备选方案 B：HTTP 单播（零组播依赖）

网络环境完全禁止组播，或跨 VLAN 只有零星几台机器时，在 Web「传输方式」选 **HTTP 单播**，或设 `vlan.default_transport: unicast`。此时服务端不启动 `udp-sender`，客户端直接通过带 `X-Token` 鉴权的 `/api/images/:id/file/:name` 与 `/api/tasks/:id/delta-file` 流式下载，仍带 128B 流头与 SHA-256 校验。

代价：N 台机器下载 N 份，总带宽约为组播的 N 倍；适合少量机器或百兆/千兆链路压力可控的场景。

## 5. 隔离与校验

- **型号组隔离**（DMI）与 **VLAN 分批**互不冲突：只有同型号组的目标机才会被选入任务，跨 VLAN 只是把这些机器再按子网拆开。
- 若需在 PXE 阶段手工指定 VLAN 标识，可在 `configs/boot.ipxe` 的内核参数追加 `clone_vlan=VLAN20`，该值优先于 IP 推导结果。
- 单播下载路由强制校验 `X-Token`，且只允许下载 `manifest.json` 中登记的文件名，防止路径穿越与未授权下载。

## 6. 排障清单

| 现象 | 排查点 |
|---|---|
| 目标机 PXE 卡在 DHCP 阶段 | 交换机 `ip helper-address` 是否指向管理机；各 VLAN DHCP 的 option 66/67 是否正确；`dnsmasq -C /etc/dnsmasq.d/clone.conf --test` 是否通过；`/var/log/dnsmasq-clone.log` |
| 注册后看不到 VLAN/子网 | 检查 `network.vlan_prefix_len` 与客户端 IP 是否匹配；`GET /api/machines` 的 `subnet` 字段 |
| 组播一直等待接收端 | 各 VLAN 是否放行 UDP 9000–9200；确认 `batch_by_subnet: true` 时各批次 `port_shift` 是否不同；必要时切 HTTP 单播 |
| 回退单播报 401 | 客户端 `/etc/clone.conf` 或内核参数 `clone_token` 与 `config.yaml` 的 token 不一致 |
| 镜像头校验失败 | 服务端与客户端版本不一致，重新构建 `dist/initramfs` 并分发到 HTTP 目录 |
