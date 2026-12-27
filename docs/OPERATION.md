# 操作流程（全量 + CDC 增量，Linux / Windows）

> 目标机跨 VLAN 但三层互通时，一键同传会自动按 VLAN/子网分批下发，组播不通时回退 HTTP 单播；配置与排障见 **[docs/CROSS-VLAN.md](CROSS-VLAN.md)**。

## 1. 母机准备

母机按目标布局安装好 Linux（EFI 300M + System 100G + Data 剩余），并确保：

- EFI 分区有 `EFI/BOOT/BOOTX64.EFI`（UEFI 固件 fallback 路径）：
  ```sh
  mkdir -p /boot/efi/EFI/BOOT
  cp /boot/efi/EFI/ubuntu/grubx64.efi /boot/efi/EFI/BOOT/BOOTX64.EFI   # 按实际发行版调整
  ```
- `/etc/fstab` 按 LABEL 或 UUID 挂载；本方案恢复时会保留 System 分区原 UUID，因此可直接用 UUID
- 清理机器身份信息，避免所有克隆机重复：
  ```sh
  truncate -s 0 /etc/machine-id
  rm -f /etc/ssh/ssh_host_*
  rm -f /etc/NetworkManager/system-connections/*
  hostnamectl set-hostname clone-template
  ```
- 如需 SELinux，创建 `/.autorelabel` 让首次开机重打标签

### Windows 母机准备

在管理员 PowerShell 中按 `docs/WINDOWS-SYSPREP.md` 逐条手工执行封装命令（本项目不含 `.bat` / `.ps1` 脚本）：

- 分区布局需为 EFI 300M(EF00) + MSR 16M(0C01) + Windows 100G(0700) + Data 剩余(0700)
- 需关闭 BitLocker 并等待完全解密、关闭休眠、清理临时文件/事件日志、按需 DISM 注入驱动，最后 `sysprep /generalize /oobe /shutdown`
- BIOS 设为 UEFI 并关闭 Secure Boot；安装系统时不要启用动态磁盘或 BitLocker

## 2. 制作并登记镜像

在挂载了母机磁盘的救援环境（可用同传 initramfs 或 Alpine Live）执行：

```sh
sh scripts/make-image.sh --name linux --version v1 --os linux --disk /dev/sda \
  --cdc-bin /opt/clone/bin/clone-cdc \
  --upload http://192.168.10.1:8000 change-me

# Windows 母机（先按 docs/WINDOWS-SYSPREP.md 封装并关机）
sh scripts/make-image.sh --name win11 --version v1 --os windows --disk /dev/sda \
  --cdc-bin /opt/clone/bin/clone-cdc \
  --upload http://192.168.10.1:8000 change-me
```

产出目录含 `efi.vfat.img`、`root.ext4.img` 或 `win.ntfs.img`、`manifest.json`，以及 CDC 索引 `cdc/` 与去重块仓库 `chunks/`。

## 3. 下发同传任务

1. 打开 Web 管理台，输入 Token
2. 在「镜像管理」登记镜像（若步骤 2 未使用 `--upload`）
3. 在「创建并启动全量同传任务」选择镜像、勾选目标机、创建任务
4. 点击「启动 udp-sender 组播」
5. 让目标机 PXE 启动（UEFI 网络启动），进入 initramfs 后自动注册、轮询任务、收流、重建分区、恢复并重启

## 4. 查看进度与重试

- 任务看板每 10 秒自动刷新各机 `stage` / `progress` / `error`
- 失败的机器可在看板点「重试」或「重试失败机器」；重试会重新拉起对应组播
- 日志页按 MAC 或任务 ID 过滤事件；客户端失败时会上报最后 20 行日志

## 单台手动验证命令

```sh
curl http://192.168.10.1:8000/health
curl -H 'X-Token: change-me' -H 'Content-Type: application/json' \
  -d '{"mac":"aa:bb:cc:dd:ee:ff"}' http://192.168.10.1:8000/api/register
curl 'http://192.168.10.1:8000/api/task?mac=aa:bb:cc:dd:ee:ff'
```

## CDC 增量同传操作步骤

1. 确认镜像有 CDC 索引：`curl -H 'X-Token: change-me' -X POST http://192.168.10.1:8000/api/images/1/diff`
2. Web 中模式选 `delta（CDC 块级增量）`，勾选目标机并创建任务，点击「启动 udp-sender 组播」
3. 目标机 PXE 启动后会自动扫描本地分区生成 `.idx` 并上报；服务端等齐后生成差异包并开传
4. 任务看板显示差异块数、连续区段数、传输量与节省比例；任一 client 失败会自动回退到 full 并重新排队

增量只下发差异块、不重建分区表与文件系统，因此要求目标机此前已用全量同传装好同分区布局。若目标机为空白盘，请直接使用 full 模式。

## 本地验证 CDC 工具

```sh
cargo test --lib cdc
cargo build --release --bin clone-cdc
./target/release/clone-cdc index /path/to/partition /tmp/test.idx
./target/release/clone-cdc pack  /path/to/partition /tmp/test.idx /tmp/chunks
./target/release/clone-cdc verify /path/to/partition /tmp/test.idx
```
