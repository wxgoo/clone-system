# 局域网系统同传（Linux / Windows，全量 + CDC 块级增量）

基于《同传软件AI实现.docx》规格实现，并借鉴 FOG Project 1.8.x 的 CDC 内容定义分块与组播流标识头。

- 管理机：Linux（Debian 12 / Ubuntu 22.04+ / Rocky 9 / Alma 9），Rust(axum) + SQLite + dnsmasq + nginx + udpcast
- 目标机：Linux 或 Windows 10/11，UEFI（关闭 Secure Boot），GPT
  - Linux：EFI 300M + System 100G(ext4) + Data 剩余
  - Windows：EFI 300M + MSR 16M + Windows 100G(NTFS) + Data 剩余
- 客户端：Alpine initramfs 内 POSIX sh + 静态 `clone-cdc` 小工具，目标机无需预装软件
- 前端：单文件 HTML + fetch，无前端构建工具
- 版本文件：保存在 EFI 分区 `/boot/efi/.clone/version.json`，不依赖 ntfs-3g

## 目录结构

```
clone-system/
├── Cargo.toml, config/config.yaml, config/config-windows.yaml
├── src/
│   ├── cdc.rs              # CDC 切分、.idx 流式索引、delta 包格式与 diff/区段合并
│   ├── bin/clone-cdc.rs    # 静态小工具（index/pack/verify/apply），供 initramfs 与母机使用
│   ├── udpcast.rs          # udp-sender 管理 + FOGMC1 128B 流标识头
│   └── routes/delta.rs     # 索引上报、并集差异块计算、delta 包生成
│   └── routes/unicast.rs   # HTTP 单播流式下发（跨 VLAN 兜底，共用 128B 流头）
├── static/index.html       # Web 管理台
├── initramfs/              # init、clone-client.sh、build.sh（Alpine 3.20 容器内构建）
├── scripts/                # setup.sh（一键部署向导）、make-image.sh、build-initramfs.sh、deploy.sh、acceptance-test.sh（全 POSIX sh）
├── configs/                # dnsmasq/boot.ipxe/nginx 模板
├── winpe-gui/              # 原生 Win32 GUI 源码（WinPE/Windows 母机封装助手，零外部依赖）
├── clone-maker-installer/  # 原生 Win32 GUI 源码（母机 D 盘本地镜像制作安装包）
├── dist/                   # 预编译产物：clone-server.linux、clone-cdc、vmlinuz、initramfs、grubx64.efi、clone-maker-installer.exe
└── docs/                   # MANUAL（无 WinPE 完整手册）/ CLONE-MAKER（D 盘本地制镜像安装包）/ CROSS-VLAN（跨 VLAN 同传）/ DEPLOY / OPERATION / TROUBLESHOOT / WINDOWS-SYSPREP / WINPE-GUI
```

完整端到端操作步骤（含不用 WinPE 的母机封装、救援 Linux 制镜像、全量/增量下发与验收）见 **[docs/MANUAL.md](docs/MANUAL.md)**。

## 快速开始（L1 + L2 傻瓜式一键路径）

```sh
# 1. 管理机一键部署：自动探测网卡/IP/网关、生成 Token、免编译使用 dist/ 产物、装服务并自检
sh scripts/setup.sh

# 2. 母机制镜像（二选一，均无需 WinPE）：
#   A. 推荐：解压 dist/clone-maker-install.zip 到母机 D 盘，管理员运行
#      clone-maker-installer.exe，填好镜像信息与管理机地址，点「安装并封装关机」；
#      下次开机自动恢复原引导、本地制作并上传镜像（详见 docs/CLONE-MAKER.md）
#   B. 手工：在线封装关机后进救援 Linux 执行 make-image.sh
sh scripts/make-image.sh --name lab-a --version v1 --os windows --disk /dev/sda \
  --cdc-bin /opt/clone/bin/clone-cdc \
  --upload http://192.168.10.1:8000 <Token>

# 3. Web 管理台输入 Token → 「扫描镜像」→「一键同传」选型号组 → 「开始同传」
```

**同组同镜像，不同组各走各的**：目标机 PXE 启动后自动按 DMI 型号入组，只接收同组镜像；服务端与客户端双重校验，跨组混发会被拒绝。同组机器只有内存和硬盘容量不同时无需改配置——`Data` 分区自动吸收剩余空间，磁盘容量不足的机器在收流前自动排除。完整规则与手工路径见 **[docs/MANUAL.md](docs/MANUAL.md)**。

Windows 目标机使用 `config/config-windows.yaml` 的分区模板；目标机分区表与文件系统均由镜像 `manifest.json` 驱动，同一管理机可同时服务 Linux 与 Windows 镜像。

**跨 VLAN 同传**：目标机分布在不同 VLAN 但三层互通时，在 `setup.sh` 中选「跨 VLAN 同传」并启用 proxy DHCP（各 VLAN 保留原 DHCP，只加 option 66/67 指向管理机）；Web 一键同传按子网分批、端口错开、组播失败自动回退 HTTP 单播。三种模式（proxy DHCP 分批 / DHCP 中继 + 三层组播 / 纯 HTTP 单播）与交换机配置见 **[docs/CROSS-VLAN.md](docs/CROSS-VLAN.md)**。

如需从源码重建 PXE 启动文件：`SERVER=http://192.168.10.1:8000 TOKEN=change-me sh scripts/build-initramfs.sh`（自动编译 musl 静态 `clone-cdc` + Alpine 3.20 容器构建 initramfs）。

### 预编译产物（dist/，已随仓库保存）

无需重新编译即可直接部署到 x86_64 管理机（Alpine 3.20 / Linux 6.6.142-lts / Rust 1.101.0 musl 静态链接）：

| 文件 | 用途 |
| --- | --- |
| `dist/clone-server.linux` | 静态管理端，放到 `/opt/clone/bin/clone-server` |
| `dist/clone-cdc` | 静态 CDC 索引/打包/校验/还原工具，放到 `/opt/clone/bin/clone-cdc` |
| `dist/clone-sysprep-gui.exe` | WinPE / Windows 母机封装 GUI（静态 CRT，仅依赖系统 DLL），用法见 `docs/WINPE-GUI.md` |
| `dist/clone-maker-installer.exe` + `dist/payload/`（或 `dist/clone-maker-install.zip`） | 母机 D 盘本地镜像制作安装包，解压后管理员运行 exe，用法见 `docs/CLONE-MAKER.md` |
| `dist/grubx64.efi` | 内嵌 NTFS 驱动与自动启动菜单的单文件 GRUB EFI，由 `scripts/build-grub.sh` 构建 |
| `dist/vmlinuz` | PXE / 本地制镜像内核（含 e1000e/igb/ixgbe/r8169/virtio_net 等常见网卡驱动模块） |
| `dist/initramfs.part*` | PXE initramfs 16 MiB 分片（含 partclone、udpcast、sgdisk、clone-cdc、clone-client.sh），用 `cat dist/initramfs.part* > initramfs` 合并，校验见 `dist/initramfs.sha256` 与 `dist/README.md` |

`dist/initramfs` 内嵌的默认配置为 `SERVER=http://192.168.10.1:8000`、`TOKEN=change-me`、`IFACE=eth0`；实际环境请按管理机 IP 修改 `initramfs/build.sh` 的变量后重新打包，或在内核命令行用 `clone_iface=...` 覆盖网卡名。

## 增量原理（为什么不会错位）

原方案对 **partclone 稀疏镜像**按固定 4 MiB 偏移比对，只要 v2 新增文件导致块表后移，后续所有偏移失效。本实现改为 **裸分区块设备级 CDC**：

1. 母机 `make-image.sh` 用 gear hash 对裸分区切块，参数 `MIN 1MiB / MAX 4MiB / 平均 2MiB / 512B 对齐`，输出 FOG 风格 `.idx` 流式索引（`<offset> <length> <sha256>`）与按 sha256 去重的块仓库 `chunks/`
2. 目标机在 initramfs 内用 `clone-cdc index` 扫描本地分区并上报 `.idx`（**不需要保留 base 镜像**）
3. 服务端按 sha256 集合比对，求所有目标机差异块并集，合并相邻缺失块为连续区段，生成单流 delta 包
4. 单流组播下发；每台客户端按自己的本地 idx 只写缺失块，逐块校验 sha256；任一步失败自动上报 `fallback_to_full` 回退全量

因为切点由内容决定，文件系统写入固定块只影响局部 CDC 块，不会整盘失效。索引超过 256 MiB 或校验失败一律回退全量。

## 借鉴 FOG Project 的设计

- **CDC 内容定义分块**：对应 FOG `ImageChunker.php`（gear 表 `sha256('fog-cdc-v1-'||i)` 前 4 字节、流式 `.idx`、相邻缺失块 Range 合并、失败回退全量），块长放大到适合 PXE 扫描的 2 MiB 平均值
- **UDPcast 128B 流标识头**：`FOGMC1 %-120s\n`，对应 `MulticastTask.php` 与 issue #1742，防止接收端掉队导致后续分区写错
- **引导链分离**：DHCP/TFTP 只加载小 iPXE，kernel/initramfs 经 HTTP 下载；`pxe-service` 按 UEFI 架构分发
- **内存 Linux 客户端**：无线网卡/文件系统/克隆工具全在 initramfs，目标机无需预装任何软件
- **按分区已使用块镜像**：partclone 逐分区镜像 + 独立元数据（`manifest.json`、`d1.partitions`）
- **两级存储提交**：`make-image.sh` 先写 `.staging` 再原子切换正式目录，失败不污染镜像库
- **组播会话等待窗口**：Web 可指定“预期接收端数”，对应 FOG 命名会话；`timeout_seconds` 控制 `--start-timeout`
- **Debug 模式**：内核参数 `clone_debug=1` 进入交互 shell 手动分步排障

## Windows 母机封装（必须）

同型号机房可直接批量部署；异构机型需先用 DISM 离线注入网卡/存储驱动。本项目**不含任何 `.bat` / `.cmd` / `.ps1` 脚本**，Windows 母机封装请在管理员 PowerShell 中按 `docs/WINDOWS-SYSPREP.md` 逐条手工执行命令：UEFI/ESP 校验 → 关闭 BitLocker 并等待解密完成 → `powercfg /h off` 清 hiberfil/swapfile → 清理临时文件与事件日志 → DISM 注入驱动 → `sysprep /generalize /oobe /shutdown`。

**不做封装会增加 SID 重复（加域/组策略异常）、NTFS dirty bit 蓝屏的风险**。Boot Camp/双系统、动态磁盘、BitLocker 加密卷不支持直接同传。

## 当前范围与限制

- 支持 **Linux 与 Windows 10/11** 目标机（UEFI + GPT）；Legacy BIOS 不支持
- `delta` 增量要求母机镜像包含 `cdc` 索引与 `chunks/` 块仓库；旧镜像自动仅支持 full
- `delta` 扫描本地分区需要读取整盘（100G 约数分钟），增量省的是**网络传输量**而非本地磁盘 I/O
- 块仓库额外占用约等于分区已用数据的磁盘空间；`delta` 只写差异块，不重建分区表与文件系统
- 组播要求交换机开启 IGMP snooping/查询器，所有目标机需同时就绪
- 全量模式镜像总大小需小于目标机可用内存的 80%（接收临时目录为 tmpfs）
- 未做慢主机自动拆会话与单播回退队列；未按 MAC 生成主机名或自动加域（可用 unattend.xml 处理）
