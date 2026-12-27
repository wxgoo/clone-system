# 无 WinPE 完整系统克隆操作手册（Linux / Windows 全量 + CDC 增量）

本手册给出**完全不使用 WinPE** 的端到端流程：从管理机部署、母机封装、制作镜像、批量全量下发，到后续 CDC 增量更新与验收排障。所有命令均可直接手工执行；本项目不含任何 `.bat` / `.cmd` / `.ps1` 脚本。

---

## 傻瓜式一键路径（L1 + L2，推荐机房使用）

适用场景：**同型号、同配置的一大批电脑，系统与应用软件完全一致，仅内存与硬盘容量可能不同；两批不同型号则用不同镜像，各走各的、互不混发。**

### 型号组模型

| 概念 | 规则 |
| --- | --- |
| 型号组 | `lab-a`、`lab-b` 等，一个组对应一套镜像和一批目标机 |
| 目标机入组 | 客户端读取 `/sys/class/dmi/id/{sys_vendor,product_name,product_version,board_name}`，服务端按组规则匹配；**未配置规则时直接用 DMI 型号作为组名**，零配置自动分组 |
| 镜像归属 | `make-image.sh` 把母机 DMI 型号（或 `--group`）写入 `manifest.json` 的 `group` 字段，扫描/登记时同步到镜像表 |
| 强隔离 | 创建任务、一键下发、客户端领取任务三处都校验组一致性，跨组一律拒绝，杜绝 A 型号收到 B 型号镜像 |

> 手动覆盖：在 iPXE 内核命令行加 `clone_group=<组名>` 可强制指定该机入组；Web 管理台「型号组规则」可随时维护 `组名:DMI关键字`（多个关键字用 `|` 分隔）。

### 三步入门

```sh
# ① 管理机一键部署（自动探测网卡/IP/网关、生成 Token、渲染配置、装服务、自检）
sh scripts/setup.sh

# ② 母机制镜像，二选一：
#   A. 推荐（无需救援 Linux）：把 dist/clone-maker-install.zip 解压到母机 D 盘，
#      管理员运行 clone-maker-installer.exe，填镜像信息与管理机地址，
#      点「安装并封装关机」；开机后自动本地制作并上传镜像，详见 docs/CLONE-MAKER.md
#   B. 手工：母机封装关机后进救援 Linux，执行 make-image.sh（省略 --group 自动取 DMI 型号）
sh scripts/make-image.sh --name lab-a --version v1 --os windows --disk /dev/sda \
  --cdc-bin /opt/clone/bin/clone-cdc \
  --upload http://192.168.10.1:8000 <setup.sh输出的Token>
```

③ 浏览器打开 Web 管理台，输入 Token → 点「扫描镜像」→ 在「一键同传」里选型号组 → 点「开始同传」。

一键同传会自动完成：选该组最新镜像 → 全选该组目标机 → 磁盘容量预检（不足的自动跳过并列出）→ 自动决定 `full`（首次）/ `delta`（已有版本）→ 创建任务并启动组播（delta 模式等客户端上报索引后自动开传）→ 实时看板与失败重试。

### 内存与硬盘差异如何处理

- **硬盘容量不同**：固定分区（EFI 300M、MSR 16M、System/Windows 100G）按镜像模板重建；最后的 `Data` 分区 `size: rest`，自动吸收盘尾全部剩余空间。收流前客户端与服务端都会按 `manifest.min_disk_bytes` 预检，容量不足的机器提前排除，不会下到一半才报错。
- **内存容量不同**：分区模板不含 swap 分区，Windows 的 `pagefile.sys` 由 sysprep 重新生成，因此内存大小不影响同传结果。
- **不同型号/不同系统**：各建一个型号组、各做一套镜像；Web 一键同传按组独立下发，可同时管理多批机器。

---

## 0. 路线总览：不用 WinPE 时每一步在哪台机器上运行

| 步骤 | 运行位置 | 说明 |
| --- | --- | --- |
| ① 部署管理机 | 一台常开 Linux 服务器 | 提供 DHCP / TFTP / HTTP / Web / 组播发送 |
| ② 母机封装 | **母机自身在线的 Windows 或 Linux 系统内** | Windows 在桌面管理员命令行执行 sysprep 并关机；Linux 清理身份信息后关机 |
| ③ 制作镜像 | **推荐：母机 D 盘本地制作安装包**（`dist/clone-maker-install.zip`，sysprep 关机后开机自动进本地 Linux 制镜像并上传，详见 `docs/CLONE-MAKER.md`）；备选：救援 Linux（PXE Debug Shell / Live USB / 挂盘） | 两种方式都不需要 WinPE |
| ④ 批量下发 | 管理机 Web + 目标机 PXE | 目标机 PXE 启动 → 注册 → 收流 → 重建分区 → 恢复 → 重启 |
| ⑤ 增量更新 | 管理机 Web + 目标机 PXE | 重复 ②③ 制作 v2 镜像，选 `delta` 模式只下发差异块 |

```
母机(在线 Windows/Linux 封装关机)
   │  挂载母机磁盘（PXE Debug Shell / Live USB / 另一台 Linux）
   ▼
救援 Linux ── make-image.sh ──► 镜像库(manifest + partclone 镜像 + CDC 索引/块仓库)
   │                                      │
   │                                      ▼
   │                          管理机(dnsmasq + nginx + clone-server + udp-sender)
   │                                      │ 组播
   └──────────────────── 目标机 × N (PXE → initramfs → 收流 → 恢复 → 重启)
```

> Windows 母机的关键顺序：**先在线 Windows 里 sysprep 关机，再用 Linux 救援环境做扇区级镜像**。切勿在 BitLocker 加密未解密或系统未 sysprep 时直接做镜像。

---

## 1. 环境规划与前置条件

### 1.1 硬件与 BIOS

- 管理机：x86_64 Linux（Debian 12 / Ubuntu 22.04+ / Rocky 9 / Alma 9），建议千兆或万兆网口，磁盘空间 ≥ 镜像总大小 × 2（含 CDC 块仓库）。
- 目标机与母机：**UEFI + GPT**，BIOS 中关闭 Secure Boot、关闭快速启动（Fast Startup）。Legacy BIOS 不支持。
- 交换机：同传独立 VLAN，开启 **IGMP snooping + IGMP 查询器**；关闭不必要的风暴控制。所有目标机需同时就绪（组播会话有等待窗口）。
- 目标机磁盘容量不得小于镜像分区布局（Windows 布局：EFI 300M + MSR 16M + Windows 100G + Data 剩余；Linux 布局：EFI 300M + System 100G + Data 剩余）。

### 1.2 网络与端口规划（示例网段）

| 项目 | 值 | 说明 |
| --- | --- | --- |
| 管理机静态 IP | `192.168.10.1` | 同时作为 DHCP 网关、DNS、HTTP、TFTP 与组播源 |
| DHCP 地址池 | `192.168.10.100 ~ 192.168.10.200` | 建议与原业务 DHCP 物理隔离 |
| Web 管理台 | `http://192.168.10.1:8000/` | Token 默认 `change-me`，上线前务必修改 |
| TFTP / DHCP / DNS | UDP 69 / 67 / 53 | dnsmasq 下发 `ipxe.efi` |
| HTTP（内核、initramfs、镜像登记） | TCP 80 | nginx |
| 管理 API / Web | TCP 8000 | `clone-server` |
| UDPcast 全量组播 | UDP 9000（系统分区）、9001（EFI） | 按镜像分区顺序依次发送 |
| CDC 增量组播 | UDP 9002 | 差异包 `CLONEDEL1` |

若现场已有 DHCP 服务器，需关闭它或把同传网段独立出来，避免地址冲突。

---

## 2. 部署管理机（两条路径，任选其一）

把项目目录（或已打包的 `clone-system.zip`）放到管理机上，进入目录后操作。

### 路径 A：免编译快速部署（推荐，直接使用 `dist/` 预编译产物）

管理机**无需安装 Rust**。先确认预编译文件齐全：

```sh
ls -lh dist/clone-server.linux dist/clone-cdc dist/vmlinuz dist/clone-sysprep-gui.exe
ls -lh dist/initramfs.part* dist/initramfs.sha256
# 若仓库版只有分片，先合并出完整 initramfs 并校验：
cat dist/initramfs.part* > dist/initramfs
(cd dist && sha256sum -c initramfs.sha256)
```

安装系统依赖并放置二进制：

```sh
apt-get update
DEBIAN_FRONTEND=noninteractive apt-get install -y \
  dnsmasq nginx udpcast gdisk partclone dosfstools e2fsprogs curl iproute2 jq zstd

mkdir -p /opt/clone/{bin,config,images,http,tftp,logs}
cp dist/clone-server.linux /opt/clone/bin/clone-server
cp dist/clone-cdc         /opt/clone/bin/clone-cdc
chmod +x /opt/clone/bin/clone-server /opt/clone/bin/clone-cdc
cp dist/vmlinuz           /opt/clone/http/vmlinuz
cp dist/initramfs         /opt/clone/http/initramfs
cp config/config.yaml     /opt/clone/config/config.yaml
cp static/index.html      /opt/clone/config/index.html
```

按实际网卡与 IP 修改 `/opt/clone/config/config.yaml`（重点：`public_ip`、`token`、`interface`、`dhcp_range`、`gateway`）。然后用下列命令渲染 dnsmasq / iPXE / nginx 配置（占位符与 `scripts/deploy.sh` 一致）：

```sh
PUBLIC_IP=192.168.10.1
PORT=8000
TOKEN=change-me          # 与 config.yaml 保持一致
IFACE=eth0               # 管理机连接同传交换机的网卡
DHCP_RANGE="192.168.10.100,192.168.10.200,12h"
GATEWAY=192.168.10.1
HTTP_ROOT=/opt/clone/http
TFTP_ROOT=/opt/clone/tftp

render() {
  sed -e "s|__PUBLIC_IP__|$PUBLIC_IP|g" \
      -e "s|__PORT__|$PORT|g" -e "s|__TOKEN__|$TOKEN|g" \
      -e "s|__IFACE__|$IFACE|g" -e "s|__DHCP_RANGE__|$DHCP_RANGE|g" \
      -e "s|__GATEWAY__|$GATEWAY|g" -e "s|__HTTP_ROOT__|$HTTP_ROOT|g" \
      -e "s|__TFTP_ROOT__|$TFTP_ROOT|g" "$1" > "$2"
}
render configs/dnsmasq.conf /etc/dnsmasq.d/clone.conf
render configs/boot.ipxe    "$TFTP_ROOT/boot.ipxe"
render configs/nginx.conf   "$HTTP_ROOT/nginx.conf"

# 获取 iPXE UEFI 引导程序
curl -fsSL -o "$TFTP_ROOT/ipxe.efi" https://boot.ipxe.org/ipxe.efi

ln -sf "$HTTP_ROOT/nginx.conf" /etc/nginx/sites-enabled/clone.conf
[ -f /etc/nginx/sites-enabled/default ] && rm -f /etc/nginx/sites-enabled/default
```

注册 systemd 服务并放行防火墙：

```sh
cat > /etc/systemd/system/clone-server.service <<EOF
[Unit]
Description=LAN Clone Server
After=network-online.target
Wants=network-online.target
[Service]
Type=simple
WorkingDirectory=/opt/clone
Environment=CLONE_CONFIG=/opt/clone/config/config.yaml
Environment=CLONE_DB=sqlite:///opt/clone/clone.db
ExecStart=/opt/clone/bin/clone-server
Restart=on-failure
RestartSec=2
[Install]
WantedBy=multi-user.target
EOF

ufw allow 67/udp; ufw allow 69/udp; ufw allow 80/tcp
ufw allow 8000/tcp; ufw allow 9000:9002/udp
# Rocky/Alma 请用 firewall-cmd --permanent --add-port=... 后 --reload

systemctl daemon-reload
systemctl enable --now clone-server dnsmasq nginx
systemctl restart dnsmasq nginx
```

### 路径 B：一键脚本部署（管理机已装 Rust）

```sh
sh scripts/deploy.sh          # 会安装依赖、渲染配置、编译 clone-server/clone-cdc 并启动服务
sh scripts/acceptance-test.sh # 自检
```

> 注意：`dist/initramfs` 内嵌的默认启动参数为 `SERVER=http://192.168.10.1:8000`、`TOKEN=change-me`、`IFACE=eth0`。若现场网段不同，请修改 `initramfs/build.sh` 顶部变量后重新构建（`sh scripts/build-initramfs.sh`，需 Alpine 3.20 容器），或在 iPXE 内核命令行追加 `clone_iface=<网卡名>`。

### 2.1 部署自检

```sh
sh scripts/acceptance-test.sh
curl http://192.168.10.1:8000/health
# 期望 {"ok":true,...}
systemctl status clone-server dnsmasq nginx --no-pager
tail -f /var/log/dnsmasq-clone.log
```

浏览器打开 `http://192.168.10.1:8000/`，输入 Token，应能看到管理台。

---

## 3. 母机准备（在线系统内完成，不用 WinPE）

### 3.1 Windows 母机（Windows 10/11）

**直接在母机正常启动的 Windows 中操作**，以管理员身份打开命令提示符或 PowerShell，逐条手工执行：

1. **确认分区布局**：需要 EFI 300M(EF00) + MSR 16M(0C01) + Windows 100G(0700) + Data 剩余(0700)，GPT 磁盘。按 `Win+R` 输入 `diskmgmt.msc` 或用 `diskpart` 的 `list disk` / `list partition` 核对。
2. **安装软件与驱动**：安装业务软件、系统更新、目标机型通用驱动；同型号机房可直接封装，异构机型先用 DISM 离线注入网卡/存储驱动：
   ```cmd
   dism /Online /Add-Driver /Driver:D:\drivers /Recurse
   ```
3. **关闭 BitLocker 并等待完全解密**（必须！加密数据做扇区级镜像后无法启动）：
   ```cmd
   manage-bde -off C:
   manage-bde -status C:
   ```
   反复执行 `manage-bde -status C:`，直到显示 `Fully Decrypted`（完全解密）后再继续。
4. **关闭休眠、清理临时系统与事件日志**：
   ```cmd
   powercfg /h off
   del /f /q C:\hiberfil.sys C:\swapfile.sys
   del /f /s /q C:\Windows\Temp\* C:\Windows\SoftwareDistribution\Download\* C:\Windows\Panther\*
   wevtutil cl Application
   wevtutil cl System
   wevtutil cl Security
   wevtutil cl Setup
   ```
   `C:\pagefile.sys` 不要手工删除，由 sysprep 重置。
5. **删除测试账号**：`net user` 查看后删除所有非系统本地账号（保留 `Public`、`Default`、`Default User`、`All Users`）。
6. **执行 sysprep 并自动关机**：
   ```cmd
   C:\Windows\System32\Sysprep\sysprep.exe /generalize /oobe /shutdown
   ```
   需要无人值守应答文件时追加 `/unattend:D:\unattend.xml`。sysprep 失败时查看 `C:\Windows\System32\Sysprep\Panther\setuperr.log`。

> 也可以直接运行 `dist/clone-sysprep-gui.exe` 的「Windows 在线封装模式」：勾选步骤、填驱动目录后点「开始执行选中步骤」，它调用的正是上述系统命令，最后一步执行 sysprep 并关机。详见 `docs/WINPE-GUI.md` 中的在线模式说明——**无需 WinPE 一阶段**。

母机自动关机后，进入第 4 节读取其磁盘。更完整的手工命令与检查点见 `docs/WINDOWS-SYSPREP.md`。

### 3.2 Linux 母机

在母机在线系统中执行：

```sh
# 确认 EFI 分区有 UEFI fallback 引导文件
mkdir -p /boot/efi/EFI/BOOT
cp /boot/efi/EFI/ubuntu/grubx64.efi /boot/efi/EFI/BOOT/BOOTX64.EFI   # 按实际发行版调整

# 清理机器身份信息，避免克隆机重复
truncate -s 0 /etc/machine-id
rm -f /etc/ssh/ssh_host_*
rm -f /etc/NetworkManager/system-connections/*
hostnamectl set-hostname clone-template

# 可选：启用 SELinux 首次开机重打标签
touch /.autorelabel

# 清理日志与临时文件后关机
journalctl --vacuum-time=1d
rm -rf /tmp/* /var/tmp/*
sync
poweroff
```

`/etc/fstab` 按 LABEL 或 UUID 挂载；恢复时会保留 System 分区原 UUID，因此可直接用 UUID。

---

## 4. 用救援 Linux 读取母机磁盘并制作镜像（不用 WinPE）

母机已关机。有三种方式让一块 Linux 主机看到母机磁盘，任选其一：

| 方式 | 操作 | 适用场景 |
| --- | --- | --- |
| **A. PXE 进入本项目 initramfs 的 Debug Shell（推荐）** | 母机 PXE 启动，在 iPXE 菜单或内核命令行追加 `clone_debug=1`，进入交互 shell，此时母机磁盘通常是 `/dev/sda` | 不用拆机、不用 U 盘 |
| **B. Ubuntu/Debian Live USB** | 用 Live USB 启动母机，打开终端；`lsblk -f` 确认母机磁盘 | 现场无 PXE 或网络异常 |
| **C. 硬盘挂到另一台 Linux 机器** | 拆下母机硬盘接 USB 硬盘盒/SATA 口，在另一台 Linux 上 `lsblk -f` 识别（如 `/dev/sdb`） | 母机无法开机 |

确认磁盘与分区（以 `/dev/sda` 为例，按实际替换）：

```sh
lsblk -f
sgdisk -p /dev/sda
# 应有 EFI(300M) + System/Windows(100G) 等分区，且 /dev/sda1 是 EFI
```

把 `scripts/make-image.sh` 与 `dist/clone-cdc`（或管理机上的 `/opt/clone/bin/clone-cdc`）复制到该救援环境，然后执行：

### 4.1 Linux 母机制作镜像

```sh
sh scripts/make-image.sh \
  --name linux --version v1 --os linux --disk /dev/sda \
  --cdc-bin /opt/clone/bin/clone-cdc \
  --upload http://192.168.10.1:8000 change-me
```

### 4.2 Windows 母机制作镜像

```sh
sh scripts/make-image.sh \
  --name win11 --version v1 --os windows --disk /dev/sda \
  --cdc-bin /opt/clone/bin/clone-cdc \
  --upload http://192.168.10.1:8000 change-me
```

脚本会依次完成：
1. 校验 `sgdisk / sfdisk / partclone / sha256sum / jq / blkid` 存在；
2. 挂载 EFI 分区只读，检查 `EFI/BOOT/BOOTX64.EFI`（Linux）或 `EFI/Microsoft/Boot/bootmgfw.efi` + `EFI/Microsoft/Boot/BCD`（Windows）——**缺失会直接报错**；
3. `sfdisk -d` 保存 `d1.partitions`；
4. `partclone.vfat` 制作 EFI 镜像、`partclone.ext4` / `partclone.ntfs` 制作系统镜像；
5. 用 `clone-cdc` 对裸分区生成 `.idx` 索引与去重块仓库 `chunks/`（MIN 1MiB / MAX 4MiB / 平均 2MiB）；
6. 生成 `manifest.json`（含分区模板、文件 sha256、CDC 参数），先写 `.staging` 再原子切换正式目录；
7. 若带 `--upload`，调用 `/api/images` 登记到管理机。

镜像目录结构（`/opt/clone/images/<name>-<version>/`）：

```
efi.vfat.img       # EFI 分区 partclone 镜像
root.ext4.img      # Linux 系统分区（Windows 镜像为 win.ntfs.img）
d1.partitions      # 原始分区表备份
manifest.json      # 分区模板 + 文件 SHA-256 + CDC 元数据
cdc/p1.idx         # EFI 分区 CDC 索引；Windows 另有 cdc/p3.idx（跳过 MSR）
chunks/            # 按 sha256 去重的块仓库
```

校验镜像完整性：

```sh
cd /opt/clone/images/linux-v1
jq . manifest.json
sha256sum -c <<EOF
$(jq -r '.files[] | "\(.sha256)  \(.name)"' manifest.json)
EOF
sh scripts/acceptance-test.sh
```

> 若磁盘紧张，可省略 `--cdc-bin` 只做全量镜像，此时该镜像仅支持 `full` 模式。

---

## 5. 全量批量同传（full）

1. 打开 Web 管理台 `http://192.168.10.1:8000/`，输入 Token。
2. 「镜像管理」确认 v1 镜像已登记（若制作时未带 `--upload`，在此手工登记并选择镜像路径）。
3. 「创建任务」：选择镜像、模式选 **full（全量）**、勾选本批目标机、设置预期接收端数与超时（默认 600s）。
4. 点击「启动 udp-sender 组播」——管理端开始等待接收端。
5. 让目标机逐台 PXE 启动（BIOS：UEFI 模式、关闭 Secure Boot、Boot Option 选 UEFI Network / PXE）：
   - dnsmasq 下发 `ipxe.efi` → iPXE 加载 `boot.ipxe` → HTTP 下载 `vmlinuz` 和 `initramfs`；
   - initramfs 内 `/init` 拉起 DHCP，运行 `clone-client.sh`；
   - 客户端自动向 `/api/register` 注册 MAC、轮询 `/api/task` 领取任务；
   - 按 `FOGMC1` 128B 流标识头校验并接收 UDPcast 流（EFI 先收，系统分区后收）；
   - `sgdisk` 按 `manifest.json` 重建 GPT → `partclone` 恢复 → 写入 EFI 分区 `.clone/version.json` → 重启。
6. 看板每 10 秒刷新各机 `stage` / `progress` / `error`；客户端失败会上报最后 20 行日志。失败机器可在看板点「重试」或「重试失败机器」。

单台手动接口验证：

```sh
curl http://192.168.10.1:8000/health
curl -H 'X-Token: change-me' -H 'Content-Type: application/json' \
  -d '{"mac":"aa:bb:cc:dd:ee:ff"}' http://192.168.10.1:8000/api/register
curl 'http://192.168.10.1:8000/api/task?mac=aa:bb:cc:dd:ee:ff'
curl -H 'X-Token: change-me' http://192.168.10.1:8000/api/logs
```

---

## 6. CDC 增量批量更新（delta）

增量只下发**差异块**，不重建分区表与文件系统，因此**目标机必须已用 full 装好相同分区布局**；空白盘请直接用 full。

### 6.1 操作流程

1. 在其中一台母机上更新软件/补丁，按第 3 节重新封装并关机。
2. 按第 4 节用 **`--version v2`** 制作新镜像并上传（不要覆盖 v1，保留历史版本）：
   ```sh
   sh scripts/make-image.sh --name win11 --version v2 --os windows --disk /dev/sda \
     --cdc-bin /opt/clone/bin/clone-cdc \
     --upload http://192.168.10.1:8000 change-me
   ```
3. 确认镜像带 CDC 索引：
   ```sh
   curl -H 'X-Token: change-me' -X POST http://192.168.10.1:8000/api/images/<id>/diff
   ```
4. Web 创建任务，模式选 **delta（CDC 块级增量）**，勾选目标机，点击「启动 udp-sender 组播」。
5. 目标机 PXE 启动后，客户端在本地用 `clone-cdc index` 扫描裸分区生成 `.idx` 并上报 `/api/delta/index`；服务端等齐后按 sha256 集合求所有目标机差异块并集，合并相邻缺失块为连续区段（≤16MiB），生成单流 `CLONEDEL1` 差异包从 UDP 9002 发送（`/api/delta/ready`）。
6. 每台客户端按自己的本地 idx 只写缺失块，逐块校验 SHA-256；看板显示差异块数、连续区段数、传输量与节省比例。
7. 任一步失败（索引 >256MiB、校验失败、收流超时等）客户端上报 `fallback_to_full`，任务自动转为 full 重排队，保证最终一定能装上。

### 6.2 增量与全量对比

| 项目 | full | delta |
| --- | --- | --- |
| 目标机要求 | 空白盘或任意盘 | 已有同分区布局系统 |
| 传输量 | 整个系统分区已用块 | 仅差异 CDC 块（内容变化局部化） |
| 本地磁盘 I/O | 写全分区 | 扫描本地索引 + 只写差异块 |
| 分区表/文件系统 | 重建 | 不重建 |
| 失败处理 | 重试 | 自动回退 full |

---

## 7. 验收检查

目标机重启后逐项确认：

- **UEFI 正常启动**：Windows 进入 OOBE / 系统桌面，Linux 进入登录界面；无 `No bootable device`、无蓝屏。
- **分区表**：`sgdisk -p /dev/sda`（Linux 救援环境）应符合模板；Windows 可用 `diskpart` 的 `list volume` 核对 EFI/MSR/Windows/Data。
- **版本文件**：在 EFI 分区查看 `.clone/version.json`，确认镜像名与版本（如 `win11-v2`），避免误判旧版本。
- **机器身份**：Linux 各机 `/etc/machine-id` 与 `/etc/ssh/ssh_host_*` 唯一；Windows 各机 SID 唯一（sysprep 已生效）、主机名/加域按 `unattend.xml` 生效。
- **业务软件与补丁**：抽查新装补丁、驱动、业务程序可用性。
- **服务端记录**：Web 日志页查看各机 `stage=done`、无 `error`，事件流完整。

---

## 8. 常见故障速查

| 现象 | 常见原因 | 处理 |
| --- | --- | --- |
| 目标机拿不到 IP / 不显示 iPXE | DHCP 冲突、网卡未插同传 VLAN、Secure Boot 未关 | 关闭现场其他 DHCP；核对 `dnsmasq-clone.log`；BIOS 关 Secure Boot 后重试 |
| 卡在 iPXE 或下载 `vmlinuz`/`initramfs` 失败 | nginx 未启动、IP 与 `config.yaml` 不符、防火墙挡 80 | `curl http://192.168.10.1/boot/vmlinuz` 验证；核对 `/opt/clone/config/config.yaml` |
| `udp-receiver` 超时 / 组播丢包 | 交换机未开 IGMP snooping/查询器、目标机不同时就绪 | 开启 IGMP snooping 与查询器；统一时间启动组播；适当增大 `udpcast.timeout_seconds` |
| 镜像制作报 `EFI 分区缺少 BOOTX64.EFI` | Linux 母机未安装 EFI fallback 引导 | 按 3.2 节复制 `grubx64.efi` 到 `EFI/BOOT/BOOTX64.EFI` |
| 镜像制作报缺 `bootmgfw.efi` / `BCD` | Windows 不是 UEFI 安装或 BCD 损坏 | 用 `bcdboot C:\Windows /s S: /f UEFI` 重建 ESP 后重新封装 |
| 恢复后 Windows 蓝屏 `INACCESSIBLE_BOOT_DEVICE` | 异构机型缺磁盘控制器/网卡驱动，或 BitLocker 未解密 | 封装前 `dism /Online /Add-Driver` 注入驱动；确认 `manage-bde -status` 为完全解密 |
| delta 任务自动变 full | 索引超 256MiB、块校验失败、目标机分区布局不一致 | 查看事件日志中的回退原因；布局不一致时改用 full 重传 |
| `make-image.sh` 提示仅支持 full | 未传可执行的 `--cdc-bin` | 指定 `/opt/clone/bin/clone-cdc` 重做镜像 |
| 克隆机之间 IP/主机名冲突 | Linux 未清 `machine-id`/NetworkManager 连接；Windows 未 sysprep | 重新按第 3 节清理与封装后重做镜像 |

---

## 9. 附录：命令与端口速查

```sh
# 管理机服务
systemctl status clone-server dnsmasq nginx
journalctl -u clone-server -f

# 镜像与自检
sh scripts/acceptance-test.sh
curl -H 'X-Token: change-me' http://192.168.10.1:8000/api/images
curl -H 'X-Token: change-me' http://192.168.10.1:8000/api/machines
curl -H 'X-Token: change-me' http://192.168.10.1:8000/api/tasks

# 目标机 Debug Shell（PXE 内核参数追加 clone_debug=1）
cat /tmp/clone.log
sgdisk -p /dev/sda
udp-receiver --help | head
```

相关文档：`docs/DEPLOY.md`（管理机部署）、`docs/OPERATION.md`（日常操作）、`docs/WINDOWS-SYSPREP.md`（Windows 手工封装命令）、`docs/WINPE-GUI.md`（可选 GUI）、`docs/TROUBLESHOOT.md`（详细排障）。
