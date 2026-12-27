# 跨 VLAN 同传部署手册

目标机分布在不同 VLAN、但三层路由互通时，同样可以做一键同传；**型号组隔离、CDC 增量、磁盘容量预检、D 盘本地制镜像全部照常生效**。

> 文中交换机命令以管理机 `192.168.10.1/24`、目标机 VLAN 20（`192.168.20.0/24`）、VLAN 30（`192.168.30.0/24`）、核心交换机各 VLAN 网关 `x.x.x.254` 为例。请按实际型号、VRP/Comware/IOS 版本替换为真实接口号与网段。**所有配置均为交换机/服务器上的运维命令，不需要在项目里新增任何 bat/ps 脚本。**

---

## 1. 先弄清三个网络平面

"网络互通"通常只代表第 ② 条通。第 ①、③ 条必须单独配置，否则 PXE 起不来或组播卡在等待接收端。

| 平面 | 协议 / 端口 | 跨 VLAN 条件 | 本项目对应实现 |
|---|---|---|---|
| ① PXE 引导 | DHCP 广播 UDP 67/68 → TFTP UDP 69 → HTTP TCP 80 | DHCP 中继，或各 VLAN 原 DHCP 下发 option 66/67 | `network.proxy_dhcp`、`dhcp_relay_ranges`、dnsmasq 模板 |
| ② 注册 / 任务 / 上报 / 上传 | HTTP 单播 TCP 8000（Web 80） | 路由通 + 防火墙放行 | 原有能力，无需改动 |
| ③ 镜像下发 | udpcast 组播 UDP 9000–9200 / HTTP 单播 TCP 8000 | 组播需三层组播路由；或按 VLAN 分批；或改 HTTP 单播 | `vlan.batch_by_subnet`、`port_shift`、单播兜底 |

## 2. 部署前规划

### 2.1 信息收集表（先填这张表再动手）

| 项目 | 示例值 | 说明 |
|---|---|---|
| 管理机静态 IP / 网卡 | `192.168.10.1` / `eth0` | 建议独立管理 VLAN（VLAN 10） |
| 目标机 VLAN 与网段 | VLAN 20 `192.168.20.0/24`、VLAN 30 `192.168.30.0/24` | 列出全部需要同传的 VLAN |
| 各 VLAN 网关 | `.254`（如 `192.168.20.254`） | 核心交换机 VLANIF/SVI 地址 |
| VLAN 子网前缀长度 | `24` | 服务端从客户端 IP 推导 `subnet` 的参数 `vlan_prefix_len` |
| 原 DHCP 位置 | Windows Server / 交换机 / Linux | 决定走 proxy DHCP 还是 DHCP 中继 |
| 型号组规划 | `lab-a`、`lab-b` | DMI 自动分组，不同型号不同镜像 |
| 镜像下发方式 | 按 VLAN 分批组播（推荐） | 组播不可用时选 HTTP 单播 |

### 2.2 方案选型

| 方案 | 交换机要求 | 适用场景 | 下发速度 |
|---|---|---|---|
| **A. proxy DHCP + 按 VLAN 分批组播（推荐）** | 各 VLAN 原 DHCP 加 option 66/67（或加 `ip helper-address`）；无需三层组播 | 生产网络已有 DHCP，不想动核心组播配置 | 每 VLAN 一次组播，最快 |
| **B. DHCP 中继 + 三层组播** | 每个 VLAN 配 `ip helper-address`；核心开 IGMP Snooping + PIM | 允许统一由管理机分配 IP，且核心支持三层组播 | 一次组播覆盖全部 VLAN |
| **C. HTTP 单播（零组播依赖）** | 只需路由 + 放行 TCP 8000 | 网络禁组播，或跨 VLAN 只有零星几台 | N 台占 N 份带宽 |

> **proxy DHCP 与 DHCP 中继的正确组合**（最容易配错的地方）：
> - 各 VLAN **保留原 DHCP 分 IP**，只让管理机回 PXE 引导参数 → `proxy_dhcp: true`。此时可以在原 DHCP 加 option 66/67 指路，也可以在 VLANIF 上加 `ip helper-address <管理机IP>` 把 PXE 请求转给管理机。
> - 各 VLAN **不设本地 DHCP**，IP 全由管理机发 → `proxy_dhcp: false` + `dhcp_relay_ranges` 多网段池，VLANIF 上必须配 `ip helper-address <管理机IP>`（dnsmasq 按 `giaddr` 识别来源网段）。

---

## 3. 安装部署总流程

按顺序执行，每一步都有可验证的检查点。

### Step 0 · 管理机系统准备

要求：Debian 12 / Ubuntu 22.04+ / Rocky 9 / Alma 9（x86_64），能访问各目标 VLAN（三层路由已通）。

```sh
# 查看网卡名与当前 IP，确认管理机静态 IP 已配置
ip -4 -o addr show
ip route

# 若管理机不在核心交换机所在网段，需手工补到各目标 VLAN 的静态路由
# 示例：管理机 192.168.10.1，核心交换机 VLAN10 网关 192.168.10.254
ip route add 192.168.20.0/24 via 192.168.10.254
ip route add 192.168.30.0/24 via 192.168.10.254

# 验证能 ping 通各 VLAN 网关（不是 ping 目标机）
ping -c 2 192.168.10.254
ping -c 2 192.168.20.254
ping -c 2 192.168.30.254
```

**检查点**：`ip route get 192.168.20.35` 能给出正确的下一跳，且能 ping 通各 VLAN 网关。

将项目目录（含 `dist/` 预编译产物）放到管理机，例如 `/opt/clone-system`。

### Step 1 · 配置交换机 VLAN / Trunk / 中继

按第 4 章对应厂商命令执行。**方案 A 只做 VLAN/Trunk + DHCP 指路；方案 B/C 还需要 DHCP 中继**。完成后用第 4.5 节的验证命令确认。

**检查点**：`display ip interface brief` / `show ip interface brief` 中每个 VLANIF/SVI 都是 `up/up`。

### Step 2 · 配置各 VLAN 的 DHCP（option 66/67）

按第 5 章配置。**方案 A 必须做**；方案 B 由管理机 dnsmasq 统一分配，跳过本节。

**检查点**：在任一目标 VLAN 的已在线电脑上重新续租 DHCP，确认拿到 option 66 = `192.168.10.1`、option 67 = `ipxe.efi`。

### Step 3 · 安装部署管理机（傻瓜式向导）

```sh
cd /opt/clone-system
sh scripts/setup.sh
```

交互项与推荐填写：

| 提示 | 填写 |
|---|---|
| 同传网段网卡 | `eth0`（默认自动探测） |
| 管理机静态 IP | `192.168.10.1` |
| DHCP 网关 | 单 VLAN 填管理机自身 `192.168.10.1`；proxy 模式下无实际作用，回车默认 |
| DHCP 地址池 | proxy 模式下仅占位，回车默认 |
| **是否跨 VLAN 同传** | `y` |
| **使用 PXE proxy DHCP** | 方案 A 选 `y`；方案 B 选 `n` |
| **VLAN 子网前缀长度** | `24` |
| 管理 Token | 回车自动生成随机 48 位十六进制串（请记下来，Web 登录和客户端共用） |
| 型号组匹配规则 | 直接回车 = 按 DMI 自动分组（推荐） |

非交互（自动化批量部署）等价命令：

```sh
SETUP_IP=192.168.10.1 SETUP_IFACE=eth0 SETUP_GATEWAY=192.168.10.254 \
SETUP_VLAN=y SETUP_PROXY_DHCP=y SETUP_VLAN_PREFIX=24 \
SETUP_TOKEN=change-me sh scripts/setup.sh --non-interactive
```

`setup.sh` 会备份原配置为 `config/config.yaml.bak`，随后自动调用 `deploy.sh` 与 `acceptance-test.sh`。

**手工精细控制时**，直接编辑 `config/config.yaml`（模板见第 6 章），然后：

```sh
sh scripts/deploy.sh
sh scripts/acceptance-test.sh
```

`deploy.sh` 自动完成：安装 dnsmasq/nginx/udpcast/partclone 等依赖 → 渲染 `/etc/dnsmasq.d/clone.conf`、`/opt/clone/tftp/boot.ipxe`、`/opt/clone/http/nginx.conf` → 下载/复制 `ipxe.efi` → 复制 `dist/` 预编译二进制与 `vmlinuz/initramfs` → 放行防火墙 → 安装并启动 `clone-server.service`。

**检查点**：`acceptance-test.sh` 输出 `=== 结果: FAIL=0 ===`；Web 打开 `http://192.168.10.1:8000/` 能登录。

### Step 4 · 核对渲染结果与防火墙

```sh
# 查看实际生效的 dnsmasq 配置
cat /etc/dnsmasq.d/clone.conf
dnsmasq -C /etc/dnsmasq.d/clone.conf --test

# 查看 iPXE 引导脚本（clone_server / clone_token / clone_iface 已替换）
cat /opt/clone/tftp/boot.ipxe

# 查看服务状态
systemctl status clone-server dnsmasq nginx --no-pager
tail -f /var/log/dnsmasq-clone.log
```

Ubuntu/Debian（ufw）手工放行参考（deploy.sh 已自动执行）：

```sh
ufw allow 67/udp       # DHCP
ufw allow 69/udp       # TFTP
ufw allow 80/tcp       # iPXE 拉 vmlinuz / initramfs
ufw allow 8000/tcp     # API + HTTP 单播兜底
ufw allow 9000:9200/udp # udpcast 组播（按 max_batches * port_step 计算）
```

Rocky / Alma（firewalld）：

```sh
firewall-cmd --permanent --add-service=dhcp --add-service=tftp \
  --add-port=80/tcp --add-port=8000/tcp --add-port=9000-9200/udp
firewall-cmd --reload
```

**检查点**：`dnsmasq --test` 无报错，且从 Web 能正常加载 `http://192.168.10.1/boot/vmlinuz`。

### Step 5 · 单台目标机 PXE 冒烟验证

**先只开一台目标机**（UEFI 网络启动，关闭 Secure Boot），不要一次开几十台。

1. 目标机应依次看到：DHCP 获取 → 加载 `ipxe.efi` → 拉 `vmlinuz` / `initramfs` → 进入救援 Linux 并自动上报。
2. 在管理机查看注册结果与子网推导：

```sh
curl -s http://192.168.10.1:8000/api/machines | jq '.[] | {mac, ip, subnet, group_name, model}'
```

预期看到 `subnet` 为 `192.168.20.0/24`（按 `vlan_prefix_len: 24` 从 IP 推导），`group_name` 为 DMI 型号组。

3. 若卡在 DHCP 阶段，看 `tail -f /var/log/dnsmasq-clone.log`：
   - 出现 `DHCPDISCOVER(eth0) ...` 说明收到了请求；
   - proxy 模式应出现 `DHCPOFFER ... proxy` 与 `PXE` 字样。

**检查点**：`/api/machines` 中该机 `subnet` 与 `group_name` 均正确。

### Step 6 · 制作镜像并扫描

在母机（在线 Windows 用 `clone-maker-installer.exe` 封装后自动进入本地 Linux 制镜像；或救援 Linux 下手工执行）：

```sh
sh scripts/make-image.sh --name lab-a --version v1 --os windows \
  --disk /dev/sda --upload http://192.168.10.1:8000 <TOKEN>
```

Web 管理台点「扫描镜像」，确认能看到 `lab-a-v1` 及其型号组。

### Step 7 · 一键同传

1. 所有目标机 PXE 启动并上报（各 VLAN 机器都出现在「机器列表」，`subnet` 列区分清楚）。
2. Web「一键同传」：
   - 型号组：选 `lab-a`；
   - 下发模式：`auto`（有版本用 CDC 增量，否则全量）；
   - 传输方式：
     - 方案 A/B 选「自动（组播，失败回退单播）」；
     - 方案 C 选「HTTP 单播（跨 VLAN 零组播依赖）」；
   - 勾选「按 VLAN/子网分批」；
   - 点「开始同传」。
3. 服务端按子网创建多个独立任务，如：

| 批次 | 子网 | 目标机 | port_shift | 组播端口基线 |
|---|---|---|---|---|
| 1 | `192.168.20.0/24` | 20 台 | 0 | 9000 / 9001 / 9002 |
| 2 | `192.168.30.0/24` | 15 台 | 10 | 9010 / 9011 / 9012 |

每批 `min_receivers` 等于该 VLAN 目标机数，互不等待、互不干扰。某 VLAN 组播超时后客户端自动回退 HTTP 单播（仍带 128B `FOGMC1` 流头与 SHA-256 校验）。

**检查点**：任务详情中每个批次的 `status=running`、目标机陆续 `done`，重启后进入对应系统。

### Step 8 · 验收清单

- [ ] 各 VLAN 网关互通，管理机有到各 VLAN 的路由
- [ ] 目标机能 PXE 拿到 `ipxe.efi` 并注册，`subnet` 字段正确
- [ ] 同组同镜像；不同型号组机器没有被选入当前任务
- [ ] 防火墙已放行 UDP 67/69、9000–9200，TCP 80/8000
- [ ] `sh scripts/acceptance-test.sh` 输出 `FAIL=0`
- [ ] 至少完成一次「按 VLAN 分批」全量同传与一次 CDC 增量同传

---

## 4. 交换机配置命令详解

> 以下命令中的接口号仅为示例。华为 `GigabitEthernet0/0/24`、H3C `GigabitEthernet1/0/24`、思科 `GigabitEthernet1/0/24`、锐捷 `GigabitEthernet0/24`，请按实际设备替换。所有命令在**核心/三层交换机**上执行。

### 4.0 通用前提：VLAN 与 Trunk（四种厂商都要做）

规划：VLAN 10 管理机，VLAN 20 / 30 目标机；接管理机的端口接 VLAN 10，级联接入交换机的端口 trunk 放行 10/20/30。

**华为 VRP（S5720 / S6730 / S7700 等）**

```text
system-view
sysname CORE-SW
vlan batch 10 20 30
#
interface GigabitEthernet0/0/24
 description TO-CLONE-SERVER
 port link-type access
 port default vlan 10
 quit
#
interface GigabitEthernet0/0/1
 description TO-ACCESS-SW-1
 port link-type trunk
 port trunk allow-pass vlan 10 20 30
 quit
#
interface Vlanif10
 ip address 192.168.10.254 255.255.255.0
 quit
#
interface Vlanif20
 ip address 192.168.20.254 255.255.255.0
 quit
#
interface Vlanif30
 ip address 192.168.30.254 255.255.255.0
 quit
#
quit
save force
```

**H3C Comware V7（S5560X / S6520X / S7500E 等）**

```text
system-view
sysname CORE-SW
vlan 10 20 30
#
interface GigabitEthernet1/0/24
 description TO-CLONE-SERVER
 port link-mode bridge
 port link-type access
 port default vlan 10
 quit
#
interface GigabitEthernet1/0/1
 description TO-ACCESS-SW-1
 port link-mode bridge
 port link-type trunk
 port trunk permit vlan 10 20 30
 quit
#
interface Vlan-interface10
 ip address 192.168.10.254 255.255.255.0
 quit
#
interface Vlan-interface20
 ip address 192.168.20.254 255.255.255.0
 quit
#
interface Vlan-interface30
 ip address 192.168.30.254 255.255.255.0
 quit
#
quit
save force
```

**思科 IOS / IOS-XE（Catalyst 3560 / 3850 / 9300 等）**

```text
enable
configure terminal
hostname CORE-SW
vlan 10
 name CLONE-MGMT
vlan 20
 name VLAN20
vlan 30
 name VLAN30
!
interface GigabitEthernet1/0/24
 description TO-CLONE-SERVER
 switchport mode access
 switchport access vlan 10
 no shut
!
interface GigabitEthernet1/0/1
 description TO-ACCESS-SW-1
 switchport mode trunk
 switchport trunk allowed vlan 10,20,30
 no shut
!
interface Vlan10
 ip address 192.168.10.254 255.255.255.0
 no shut
!
interface Vlan20
 ip address 192.168.20.254 255.255.255.0
 no shut
!
interface Vlan30
 ip address 192.168.30.254 255.255.255.0
 no shut
!
end
write memory
```

**锐捷 RGOS（RG-S5760 / RG-S8600 等）**

```text
enable
configure terminal
hostname CORE-SW
vlan 10
vlan 20
vlan 30
exit
!
interface GigabitEthernet 0/24
 description TO-CLONE-SERVER
 switchport access vlan 10
!
interface GigabitEthernet 0/1
 description TO-ACCESS-SW-1
 switchport mode trunk
 switchport trunk allowed vlan 10,20,30
!
interface VLAN 10
 ip address 192.168.10.254 255.255.255.0
!
interface VLAN 20
 ip address 192.168.20.254 255.255.255.0
!
interface VLAN 30
 ip address 192.168.30.254 255.255.255.0
!
end
write
```

> 接入交换机只需把接目标机的端口划入对应 VLAN、上联口设 trunk 放行 10/20/30；并按需开启 IGMP Snooping（见 4.3）。

### 4.1 DHCP 中继命令（方案 A 变体 / 方案 B 必做）

在每个目标 VLAN 三层接口上，把 DHCP/PXE 广播中继到管理机 `192.168.10.1`。

**华为 VRP**

```text
system-view
dhcp enable
#
interface Vlanif20
 dhcp select relay
 dhcp relay server-ip 192.168.10.1
 quit
#
interface Vlanif30
 dhcp select relay
 dhcp relay server-ip 192.168.10.1
 quit
#
quit
save force
```

**H3C Comware V7**

```text
system-view
dhcp enable
#
interface Vlan-interface20
 dhcp select relay
 dhcp relay server-address 192.168.10.1
 quit
#
interface Vlan-interface30
 dhcp select relay
 dhcp relay server-address 192.168.10.1
 quit
#
quit
save force
```

**思科 IOS / IOS-XE**

```text
configure terminal
ip forward-protocol nd        ! 默认已转发 UDP 67/68，确认未被关闭
!
interface Vlan20
 ip helper-address 192.168.10.1
!
interface Vlan30
 ip helper-address 192.168.10.1
!
end
write memory
```

**锐捷 RGOS**

```text
configure terminal
service dhcp
!
interface VLAN 20
 ip helper-address 192.168.10.1
!
interface VLAN 30
 ip helper-address 192.168.10.1
!
end
write
```

**对应关系**：
- 方案 B（`proxy_dhcp: false` + `dhcp_relay_ranges`）：必须配上述中继，管理机按 `giaddr` 给不同 VLAN 发对应网段 IP。
- 方案 A 变体（各 VLAN 本地 DHCP 分 IP，但不想在 DHCP 里配 66/67）：也可配上述中继，管理机设 `proxy_dhcp: true`，只回 PXE 引导参数、不发 IP。

### 4.2 交换机自带 DHCP 下发 option 66 / 67（方案 A）

如果原 DHCP 就跑在核心交换机上，在地址池里加 next-server 与启动文件名。

**华为 VRP（全局地址池）**

```text
system-view
dhcp enable
#
ip pool VLAN20
 network 192.168.20.0 mask 255.255.255.0
 gateway-list 192.168.20.254
 dns-list 192.168.20.254
 option 66 ascii 192.168.10.1
 option 67 ascii ipxe.efi
 quit
#
ip pool VLAN30
 network 192.168.30.0 mask 255.255.255.0
 gateway-list 192.168.30.254
 dns-list 192.168.30.254
 option 66 ascii 192.168.10.1
 option 67 ascii ipxe.efi
 quit
#
interface Vlanif20
 dhcp select global
 quit
interface Vlanif30
 dhcp select global
 quit
#
quit
save force
```

**H3C Comware V7**

```text
system-view
dhcp enable
#
dhcp server ip-pool VLAN20
 network 192.168.20.0 mask 255.255.255.0
 gateway-list 192.168.20.254
 dns-list 192.168.20.254
 option 66 ascii 192.168.10.1
 option 67 ascii ipxe.efi
 quit
#
dhcp server ip-pool VLAN30
 network 192.168.30.0 mask 255.255.255.0
 gateway-list 192.168.30.254
 dns-list 192.168.30.254
 option 66 ascii 192.168.10.1
 option 67 ascii ipxe.efi
 quit
#
interface Vlan-interface20
 dhcp server apply ip-pool VLAN20
 quit
#
quit
save force
```

**思科 IOS / IOS-XE**

```text
configure terminal
ip dhcp pool VLAN20
 network 192.168.20.0 255.255.255.0
 default-router 192.168.20.254
 dns-server 192.168.20.254
 next-server 192.168.10.1
 bootfile-name ipxe.efi
!
ip dhcp pool VLAN30
 network 192.168.30.0 255.255.255.0
 default-router 192.168.30.254
 dns-server 192.168.30.254
 next-server 192.168.10.1
 bootfile-name ipxe.efi
!
end
write memory
```

> 若使用 DHCP 中继到外部 DHCP 服务器，由外部服务器按第 5 章配 66/67，交换机侧只做 4.1 的中继即可。

### 4.3 IGMP Snooping 与三层组播（仅方案 B / 需要三层组播时）

按 VLAN 分批（方案 A）时**组播只在 VLAN 内转发，不必配 PIM**；但仍建议开 IGMP Snooping 防止组播风暴。只有要求「一次组播覆盖全部 VLAN」时才配 PIM-SM。

**华为 VRP**

```text
system-view
# IGMP Snooping（核心与接入交换机都配）
igmp-snooping enable
vlan 20
 igmp-snooping enable
 quit
vlan 30
 igmp-snooping enable
 quit
#
# 三层组播路由 + PIM-SM（仅方案 B）
multicast routing-enable
interface Vlanif10
 pim sm
 quit
interface Vlanif20
 pim sm
 igmp enable
 quit
interface Vlanif30
 pim sm
 igmp enable
 quit
#
pim
 static-rp 192.168.10.254     ! 建议指向核心交换机 Vlanif10，稳定且不依赖管理机跑 PIM
 quit
#
quit
save force
```

**H3C Comware V7**

```text
system-view
# IGMP Snooping
igmp-snooping
vlan 20
 igmp-snooping enable
 quit
vlan 30
 igmp-snooping enable
 quit
#
# 三层组播路由 + PIM-SM（仅方案 B）
multicast routing-enable
interface Vlan-interface10
 pim sm
 quit
interface Vlan-interface20
 pim sm
 igmp enable
 quit
interface Vlan-interface30
 pim sm
 igmp enable
 quit
#
pim
 static-rp 192.168.10.254
 quit
#
quit
save force
```

**思科 IOS / IOS-XE**

```text
configure terminal
ip igmp snooping
ip igmp snooping vlan 20
ip igmp snooping vlan 30
!
! 三层组播路由 + PIM-SM（仅方案 B）
ip multicast-routing
interface Vlan10
 ip pim sparse-mode
!
interface Vlan20
 ip pim sparse-mode
!
interface Vlan30
 ip pim sparse-mode
!
ip pim rp-address 192.168.10.254
!
end
write memory
```

**锐捷 RGOS**

```text
configure terminal
ip igmp snooping
ip igmp snooping vlan 20
ip igmp snooping vlan 30
!
ip multicast-routing
interface VLAN 10
 ip pim sparse-mode
interface VLAN 20
 ip pim sparse-mode
interface VLAN 30
 ip pim sparse-mode
ip pim rp-address 192.168.10.254
end
write
```

> 三层组播还需注意：① `udp-sender` 默认 `--ttl 4`，跨超过 4 台三层设备需在 `src/udpcast.rs` 调大；② 若把 RP 设在管理机侧，Linux 需额外运行 `pimd`，因此推荐 RP 设在核心交换机 SVI；③ 组播接收端口 UDP 9000–9200 不能跨 VLAN ACL 被丢弃。

### 4.4 VLAN 间 ACL 放行策略

**如果各 VLAN 本来就三层互通且没有 VLAN 间 ACL，本节可跳过。** 若已有「禁止 VLAN 互访」的安全策略，必须在 deny 之前插入以下放行规则，否则 PXE 与镜像下发会被拦。

端口清单：UDP 67/68（DHCP）、UDP 69（TFTP）、TCP 80（iPXE 拉内核）、TCP 8000（API + HTTP 单播兜底）、UDP 9000–9200（udpcast）。

**华为 VRP**

```text
system-view
acl number 3000 name CLONE-ALLOW
 rule 5 permit udp source 192.168.10.1 0 destination-port range 9000 9200
 rule 10 permit udp source 192.168.10.1 0 destination-port eq 69
 rule 15 permit tcp source 192.168.10.1 0 destination-port eq 80
 rule 20 permit udp source 192.168.20.0 0.0.0.255 destination 192.168.10.1 0 destination-port eq 67
 rule 25 permit udp source 192.168.30.0 0.0.0.255 destination 192.168.10.1 0 destination-port eq 67
 rule 30 permit tcp source 192.168.20.0 0.0.0.255 destination 192.168.10.1 0 destination-port eq 8000
 rule 35 permit tcp source 192.168.30.0 0.0.0.255 destination 192.168.10.1 0 destination-port eq 8000
 quit
# 在需要控制的 VLANIF 出方向应用（示例）
interface Vlanif20
 traffic-filter outbound acl 3000
 quit
#
quit
save force
```

**思科 IOS / IOS-XE**

```text
configure terminal
ip access-list extended CLONE-ALLOW
 permit udp host 192.168.10.1 any range 9000 9200
 permit udp host 192.168.10.1 any eq tftp
 permit tcp host 192.168.10.1 any eq www
 permit udp 192.168.20.0 0.0.0.255 host 192.168.10.1 eq bootps
 permit udp 192.168.30.0 0.0.0.255 host 192.168.10.1 eq bootps
 permit tcp 192.168.20.0 0.0.0.255 host 192.168.10.1 eq 8000
 permit tcp 192.168.30.0 0.0.0.255 host 192.168.10.1 eq 8000
! 若原 ACL 末尾有 deny ip，确保以上 permit 位于其之前
end
write memory
```

> 注意不要盲目加 `deny ip any any`，以免影响机房原有业务；只加上述 permit 规则即可。

### 4.5 交换机侧验证命令

| 厂商 | 查看接口 IP | 查看 DHCP 中继 | 查看组播 / IGMP |
|---|---|---|---|
| 华为 VRP | `display ip interface brief` | `display dhcp relay all` | `display igmp-snooping` / `display pim routing-table` |
| H3C Comware | `display ip interface brief` | `display dhcp relay all` | `display igmp-snooping` / `display pim routing-table` |
| 思科 IOS | `show ip interface brief` | `show ip interface Vlan20 \| include helper` | `show ip igmp snooping` / `show ip pim rp` |
| 锐捷 RGOS | `show ip interface brief` | `show running-config interface VLAN 20` | `show ip igmp snooping` |

---

## 5. 各 VLAN 原 DHCP 配置（方案 A）

目标：让 PXE 客户端知道 TFTP 引导服务器 = `192.168.10.1`，引导文件 = `ipxe.efi`。

### 5.1 Windows Server DHCP（图形界面优先）

1. 打开「DHCP」管理控制台 → 展开服务器 → 对应 IPv4 → **作用域** → **作用域选项**。
2. 右键「配置选项」：
   - 勾选 **066 启动服务器主机名** → 字符串值填 `192.168.10.1`
   - 勾选 **067 启动文件名** → 字符串值填 `ipxe.efi`
3. 对每个目标 VLAN 的作用域重复上述操作；若所有作用域统一指向同一台管理机，可改在「服务器选项」中配置一次。
4. 在客户端 `ipconfig /renew` 验证（或在作用域「地址租约」中查看）。

如确需命令行，在 DHCP 服务器上以管理员身份执行单行命令（可选，不必写成脚本文件）：

```powershell
Add-DhcpServerv4OptionValue -ScopeId 192.168.20.0 -OptionId 66 -Value "192.168.10.1"
Add-DhcpServerv4OptionValue -ScopeId 192.168.20.0 -OptionId 67 -Value "ipxe.efi"
```

### 5.2 Linux isc-dhcp-server

编辑 `/etc/dhcp/dhcpd.conf`，每个 VLAN 一个 subnet 块：

```text
subnet 192.168.20.0 netmask 255.255.255.0 {
  range 192.168.20.100 192.168.20.200;
  option routers 192.168.20.254;
  option domain-name-servers 192.168.20.254;
  next-server 192.168.10.1;   # Option 66
  filename "ipxe.efi";        # Option 67
}
subnet 192.168.30.0 netmask 255.255.255.0 {
  range 192.168.30.100 192.168.30.200;
  option routers 192.168.30.254;
  option domain-name-servers 192.168.30.254;
  next-server 192.168.10.1;
  filename "ipxe.efi";
}
```

```sh
dhcpd -t -cf /etc/dhcp/dhcpd.conf   # 语法检查
systemctl restart isc-dhcp-server
```

### 5.3 Linux dnsmasq（作为各 VLAN 原 DHCP）

编辑 `/etc/dnsmasq.d/lan.conf`：

```ini
dhcp-range=192.168.20.100,192.168.20.200,12h
dhcp-option=3,192.168.20.254
dhcp-boot=ipxe.efi,,192.168.10.1
```

```sh
dnsmasq -C /etc/dnsmasq.d/lan.conf --test
systemctl restart dnsmasq
```

> **重要**：同传管理机自己也在跑 dnsmasq（`/etc/dnsmasq.d/clone.conf`）。若原 DHCP 也是 dnsmasq，建议放在**另一台服务器**上，避免两个 dhclient 配置混在同一文件；管理机在 proxy 模式下用 `port=0` 关闭自身 DNS，只响应 PXE。

### 5.4 交换机内置 DHCP

见 4.2 节各厂商命令。

---

## 6. 管理机配置模板与渲染结果

### 6.1 方案 A（推荐）：proxy DHCP + 按 VLAN 分批

`config/config.yaml` 关键段：

```yaml
server:
  host: 0.0.0.0
  port: 8000
  public_ip: 192.168.10.1
  token: "<你的 Token>"

network:
  interface: eth0
  dhcp_range: "192.168.10.100,192.168.10.200,12h"   # proxy 模式下仅占位
  gateway: 192.168.10.1
  proxy_dhcp: true
  dhcp_relay_ranges: []
  vlan_prefix_len: 24

vlan:
  enabled: true
  batch_by_subnet: true        # 每个 VLAN 一个独立任务，端口错开
  unicast_fallback: true       # 组播超时自动回退 HTTP 单播
  default_transport: auto      # auto / multicast / unicast
  port_step: 10                # 相邻批次 portbase 间隔
  max_batches: 16              # 防火墙 UDP 上限 = 9000 + 16*10 + 40 = 9200
```

`deploy.sh` 渲染出的 `/etc/dnsmasq.d/clone.conf`：

```ini
port=0
interface=eth0
bind-interfaces
dhcp-range=192.168.10.1,proxy
dhcp-boot=ipxe.efi,,192.168.10.1
pxe-service=x86-64, "Clone UEFI x86_64", ipxe.efi,192.168.10.1
enable-tftp
tftp-root=/opt/clone/tftp
log-dhcp
log-facility=/var/log/dnsmasq-clone.log
```

### 6.2 方案 B：DHCP 中继 + 全功能 DHCP

```yaml
network:
  interface: eth0
  dhcp_range: "192.168.10.100,192.168.10.200,12h"
  gateway: 192.168.10.1
  proxy_dhcp: false
  dhcp_relay_ranges:
    - "192.168.20.100,192.168.20.200,12h|192.168.20.254"
    - "192.168.30.100,192.168.30.200,12h|192.168.30.254"
  vlan_prefix_len: 24

vlan:
  enabled: true
  batch_by_subnet: false       # 三层组播已打通，所有 VLAN 一起组播
  unicast_fallback: true
  default_transport: auto
```

`|` 后是该 VLAN 的网关，deploy.sh 生成 `dhcp-range=set:vlan1,...` + `dhcp-option=tag:vlan1,3,...` 按 giaddr 正确下发。

### 6.3 方案 C：强制 HTTP 单播

在上列任一配置基础上，把 Web「传输方式」选为「HTTP 单播」，或设 `vlan.default_transport: unicast`。服务端不启动 `udp-sender`，无需放行 UDP 9000–9200。

### 6.4 手工指定 VLAN 标识（按 IP 推导不准时）

默认服务端按客户端 IP 与前 `vlan_prefix_len` 位推导 `subnet`。若需要覆盖（例如多个 VLAN 共用同一网段、或想用自定义批次名），可在 `configs/boot.ipxe` 的内核参数行末尾追加 `clone_vlan=<标识>`：

```ipxe
kernel http://${server}/boot/vmlinuz clone_server=http://${server}:8000 clone_token=<TOKEN> clone_iface=eth0 clone_vlan=192.168.20.0/24 quiet
```

`clone_vlan=` 的值会直接作为该机 `machines.subnet` 入库，优先级高于 IP 推导；同名 subnet 的机器会被分到同一批次。改完 `configs/boot.ipxe` 后需重跑 `sh scripts/deploy.sh` 使其重新渲染到 `/opt/clone/tftp/boot.ipxe`。

---

## 7. 隔离与校验

- **型号组隔离 × VLAN 分批叠加**：只有同型号组的目标机才会被选入任务；分批只是把这些机器按 `subnet` 再拆开，绝不会跨型号组混发。
- **单播鉴权**：`/api/images/:id/file/:name` 与 `/api/tasks/:id/delta-file` 强制校验 `X-Token`，且只允许下载 `manifest.json` 登记的文件名，防止路径穿越与未授权下载。
- **流一致性**：单播流与组播流都带 128B `FOGMC1` 标识头，客户端用同一套 SHA-256 校验逻辑，回退不降低完整性保障。

---

## 8. 排障清单（按阶段）

| 阶段 | 现象 | 排查命令 / 处理 |
|---|---|---|
| 网络 | 管理机 ping 不通某 VLAN 网关 | `ip route get 192.168.20.254`；补静态路由 `ip route add 192.168.20.0/24 via 192.168.10.254` |
| PXE | 目标机卡在 DHCP | 交换机 `display dhcp relay all` / `show ip helper-address`；原 DHCP option 66/67；`dnsmasq -C /etc/dnsmasq.d/clone.conf --test`；`tail -f /var/log/dnsmasq-clone.log` |
| PXE | 拿到 IP 但不加载 `ipxe.efi` | 核对 option 67 大小写 `ipxe.efi`；`test -s /opt/clone/tftp/ipxe.efi`；防火墙放行 UDP 69 与 TCP 80 |
| 注册 | `/api/machines` 看不到 `subnet` | 核对 `network.vlan_prefix_len`；必要时用 `clone_vlan=` 覆盖；`curl -s http://192.168.10.1:8000/api/machines \| jq '.[].subnet'` |
| 下发 | 组播一直等待接收端 | 各 VLAN 放行 UDP 9000–9200；确认 `batch_by_subnet: true` 时各批次 `port_shift` 不同；三层组播需 PIM + RP + TTL 足够；不行就切 HTTP 单播 |
| 下发 | 回退单播报 401 | 客户端 `clone_token` 与 `config.yaml` 的 `server.token` 不一致，重新 `deploy.sh` 渲染 `boot.ipxe` |
| 下发 | 镜像头校验失败 | 服务端与客户端版本不一致，重新构建 `dist/initramfs` 并分发到 `/opt/clone/http/initramfs` |
| 服务 | `acceptance-test.sh` 有 FAIL | `journalctl -u clone-server -n 100 --no-pager`；检查 `/opt/clone/http/` 下 `vmlinuz`、`initramfs` 是否齐全 |

---

## 9. 附：端口与协议速查

| 端口 | 协议 | 用途 | 方向 |
|---|---|---|---|
| 67 / 68 | UDP | DHCP / DHCP Relay / proxy DHCP | 目标机 ↔ 管理机或原 DHCP |
| 69 | UDP | TFTP 下载 `ipxe.efi` / `boot.ipxe` | 目标机 ← 管理机 |
| 80 | TCP | iPXE 下载 `vmlinuz` / `initramfs`；Web 管理台 | 目标机 ← 管理机 |
| 8000 | TCP | REST API 上报/领任务；HTTP 单播镜像流；D 盘制镜像上传 | 目标机 ↔ 管理机 |
| 9000–9200 | UDP | udpcast 组播（按 `port_shift` 分批错开） | 管理机 → 目标机 |
