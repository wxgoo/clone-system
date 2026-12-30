# 故障排查

| 现象 | 排查要点 |
|---|---|
| 目标机不进 PXE |  BIOS 为 UEFI 且关闭 Secure Boot；`dnsmasq` 日志 `/var/log/dnsmasq-clone.log`；`tftp_root/ipxe.efi` 存在；同网段无其他 DHCP 服务器 |
| 进 initramfs 但拿不到 IP | `init` 中 `IFACE` 与实际网卡名一致（可用 `clone_iface=` 覆盖）；`initramfs/build.sh` 已包含对应网卡驱动模块；`udhcpc` 输出见 `/tmp/clone.log`（需串口/屏幕查看） |
| 客户端未注册 | `/etc/clone.conf` 中 `SERVER`/`TOKEN` 正确；管理机防火墙放行 8000/tcp；`curl /api/register` 返回 200 |
| 一直停在「等待任务」 | Web 上已创建任务并点击「启动 udp-sender 组播」；客户端 MAC 与勾选的 MAC 一致；`GET /api/task?mac=` 返回 `pending:true` |
| udp-receiver 收不到数据 | 交换机开启 IGMP snooping/查询器；防火墙放行 9000-9002/udp；`udp-sender` 日志在 `/opt/clone/logs/udp-task*.log`；所有接收端必须同时就绪，`--min-receivers` 等待窗口内不足会提前结束 |
| 内存不足报错 | 镜像总大小需小于目标机可用内存的 80%（`/tmp` 是 tmpfs）；可换更大内存机器，或改造客户端使用磁盘临时分区 |
| sgdisk / partclone 失败 | 磁盘容量需大于 EFI 300M + System 100G + Data；`dmesg` 看是否有 I/O 错误；确认 `/dev/sda` 是目标盘而非管理盘 |
| 恢复后无法引导 |  EFI 分区缺少 `EFI/BOOT/BOOTX64.EFI`；检查 `/etc/fstab` 中 UUID 与 System 分区一致；若改用 xfs 需在 chroot 中重装 grub 并 `update-grub` |
| 所有克隆机 hostname / SSH 指纹相同 | 母机未按 OPERATION.md 清理 `/etc/machine-id` 与 `/etc/ssh/ssh_host_*` |
| 校验失败 | 客户端比对 `manifest.json` 中的 sha256；重新运行 `make-image.sh` 并检查网络与交换机组播 |

## Debug 模式（借鉴 FOG Debug 任务）

在 iPXE 内核命令行追加 `clone_debug=1`，客户端拉起网络后不自动执行同传，而是进入交互 shell：

```sh
# 手动分步执行
/usr/local/bin/clone-client.sh
# 查看日志
cat /tmp/clone.log
# 手动验证组播
udp-receiver --file /tmp/test.img --portbase 9000 --interface eth0
```

## Windows 目标机排障

| 现象 | 排查要点 |
|---|---|
| Windows 恢复后蓝屏 0x7B / INACCESSIBLE_BOOT_DEVICE | 异构硬件未注入网卡/存储驱动；按 `docs/WINDOWS-SYSPREP.md` 执行 `dism /Online /Add-Driver /Driver:<dir> /Recurse` 后重新封装 |
| 加域失败或组策略异常 | 母机未执行 `sysprep /generalize`，SID 重复；或已加域未退域 |
| NTFS 分区恢复后提示需要修复 | 母机 BitLocker 未完全解密、休眠未关或 NTFS dirty bit；确认 `powercfg /h off` 与 `Get-BitLockerVolume` 为 FullyDecrypted |
| sysprep 报 `0x80310039`（BitLocker is on for the OS volume） | 系统盘 BitLocker 未关闭；执行 `manage-bde -off C:` 并等 `manage-bde -status C:` 显示「完全解密」后再封装 |
| sysprep 报 `0x80073cf2`（Package ... was installed for a user, but not provisioned for all users） | 每用户 Appx 包未预配（常见 `MSTeams`）；执行 `Get-AppxPackage -AllUsers -Name MSTeams \| Remove-AppxPackage -AllUsers`（其他包按 setuperr.log 中的包名替换）；新版 GUI 已自动清理 |
| WinPE 一阶段 `RegLoadKeyW` 失败，错误码 1314 | 缺少 `SeBackupPrivilege`/`SeRestorePrivilege`；新版 `clone-sysprep-gui.exe` 已自动启用特权，请更新 exe 并以管理员身份运行；若报 5 则检查离线 hive 是否被占用 |
| Windows 目标机无法 UEFI 引导 | EFI 分区缺少 `EFI/Microsoft/Boot/bootmgfw.efi` 或 BCD；`make-image.sh --os windows` 会强制检查两者 |
| MSR 分区丢失或 Windows 安装器报错 | 分区模板 MSR(0C01) 需从 304MiB 开始、16MiB 对齐，Windows(0700) 从 320MiB 开始；`config/config-windows.yaml` 已按此配置 |
| 版本文件写在哪个分区 | 与 Linux 一样在 EFI 分区 `/boot/efi/.clone/version.json`，不依赖 ntfs-3g；Windows 引导检查路径为 `EFI/Microsoft/Boot/bootmgfw.efi` |

## 增量（delta）排障

- **创建 delta 任务报 "has no CDC index"**：母机 `make-image.sh` 时未找到 `clone-cdc`，重做镜像并传 `--cdc-bin /opt/clone/bin/clone-cdc`
- **客户端卡在 `waiting_delta`**：组播需所有 delta 目标机都上报 `.idx` 后才会生成差异包；查看 `/api/delta/ready?mac=&task_id=` 的 `waiting` 字段确认掉队机器
- **客户端自动回退全量**：事件日志出现 `fallback_to_full`，常见原因是缺 `clone-cdc`、分区设备不存在、流标识头校验失败或 delta 块 sha256 不匹配；回退后目标 `mode` 变为 `full`，等待全量组播即可
- **delta 节省比例很低**：两次镜像之间大量块变化（如系统升级/重装），或本机尚未做过全量同传；CDC 只覆盖局部写入，整体重装应直接用 full
- **流标识头错误 / 流错配**：发送端与接收端版本不一致，或 udpcast 会话错位；确认 initramfs 由当前代码构建，且所有接收端在同一 `--min-receivers` 会话中
