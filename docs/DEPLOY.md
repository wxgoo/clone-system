# 管理机部署

支持 Debian 12 / Ubuntu 22.04+ / Rocky 9 / Alma 9（x86_64）。目标机为 Linux 或 Windows 10/11（UEFI，Secure Boot 关闭，GPT）。

> **傻瓜式一键部署**：若已拿到随仓库保存的 `dist/` 预编译产物，直接在项目目录执行 `sh scripts/setup.sh`，它会自动探测网卡/IP/网关、生成 Token、渲染配置、安装服务并运行自检，无需手工编辑 YAML 或安装 Rust。下方为手工部署步骤，供需要精细控制时使用。

## 1. 规划网络

编辑 `config/config.yaml`：

- `server.public_ip`：管理机静态 IP（如 192.168.10.1）
- `server.token`：管理 API 口令，客户端通过内核命令行写入 initramfs
- `network.interface`：管理机连接同传交换机的网卡（如 eth0）
- `network.dhcp_range`：DHCP 分配范围，建议与现有 DHCP 隔离
- `network.gateway`：指向管理机自身 IP
- **跨 VLAN 时**：设 `network.proxy_dhcp: true`（各 VLAN 保留原 DHCP，只加 option 66/67 指向管理机）、`vlan.enabled: true`，并按需调整 `network.vlan_prefix_len`；详见 **[docs/CROSS-VLAN.md](CROSS-VLAN.md)**
- `partition_template`：默认 Linux（EFI 300M + System 100G + Data 剩余）；Windows 目标机可参考 `config/config-windows.yaml`（EFI 300M + MSR 16M + Windows 100G + Data 剩余）。实际分区由镜像 `manifest.json` 驱动，一份配置可同时服务 Linux 与 Windows 镜像

## 2. 构建 PXE 启动文件

在有 Docker + Rust 的机器上执行一键脚本（自动编译 musl 静态 `clone-cdc` 并构建 initramfs）：

```sh
SERVER=http://192.168.10.1:8000 TOKEN=change-me sh scripts/build-initramfs.sh
```

产出 `http/vmlinuz` 与 `http/initramfs`，复制到管理机 `/opt/clone/http/`。

## 3. 一键部署管理机

```sh
sh scripts/deploy.sh
sh scripts/acceptance-test.sh
```

脚本会安装 dnsmasq/nginx/udpcast/partclone 等、渲染配置、获取 `ipxe.efi`、放行防火墙、编译并启动 `clone-server`。

## 4. 交换机要求

- 同传网段开启 IGMP snooping 与 IGMP 查询器（或组播路由）
- 建议千兆或万兆独立交换机，关闭不必要的风暴控制
- 目标机 BIOS：UEFI 模式，关闭 Secure Boot，关闭快速启动
- **跨 VLAN 场景**：需配置 DHCP 中继或 option 66/67，并按 VLAN 分批下发或启用三层组播；华为 / H3C / 思科 / 锐捷的完整交换机命令、原 DHCP 配置与分阶段部署步骤见 **[docs/CROSS-VLAN.md](CROSS-VLAN.md)**

Web 管理台：`http://<public_ip>:8000/`，Token 填 `config.yaml` 中的 `server.token`。

## 5. 启用 CDC 增量同传

`deploy.sh` 已把 `clone-cdc` 安装到 `/opt/clone/bin/clone-cdc`，并在 config.yaml 默认开启 `delta.enabled: true`（端口 9002/udp 已在防火墙放行）。

构建 initramfs 直接使用 `sh scripts/build-initramfs.sh`（已包含 musl 静态 `clone-cdc` 编译步骤）。

制作镜像时 `make-image.sh` 会自动生成 `cdc/p1.idx`、系统分区 `.idx` 与去重块仓库 `chunks/`：

```sh
sh scripts/make-image.sh --name linux --version v2 --os linux --disk /dev/sda \
  --cdc-bin /opt/clone/bin/clone-cdc \
  --upload http://192.168.10.1:8000 change-me
```

注意：块仓库额外占用约等于分区已用数据的磁盘空间；若磁盘紧张，可只保留全量镜像（不带 `--cdc-bin`），此时该镜像只能用于 full 模式。

## 6. Windows 目标机部署

1. 母机在管理员 PowerShell 按 `docs/WINDOWS-SYSPREP.md` 逐条手工执行封装命令（关 BitLocker/休眠、清临时数据、DISM 注入驱动、`sysprep /generalize /oobe /shutdown`），关机后 PXE 进入救援 Linux
2. 救援环境执行 `sh scripts/make-image.sh --name win11 --version v1 --os windows --disk /dev/sda --cdc-bin /opt/clone/bin/clone-cdc --upload http://192.168.10.1:8000 change-me`
3. Web 创建任务并启动组播；目标机 PXE 启动后按 manifest 自动重建 EFI + MSR + Windows + Data 分区，用 `partclone.ntfs` 恢复，版本文件写入 EFI 分区 `/boot/efi/.clone/version.json`
4. 异构硬件机房需在步骤 1 用 `dism /Online /Add-Driver /Driver:<dir> /Recurse` 注入目标机网卡与磁盘控制器驱动；若使用 unattend.xml 自动加域/改主机名，在 `sysprep.exe` 命令追加 `/unattend:<path>`
