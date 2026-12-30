# Windows 母机封装（手工命令，无 .bat / .ps1 脚本）

本项目不包含任何 `.bat` / `.cmd` / `.ps1` 脚本。Windows 母机封装请**以管理员身份打开 PowerShell，逐条手工执行**下列命令；全部完成后母机会自动关机，再 PXE 进入救援 Linux 执行 `scripts/make-image.sh --os windows`。

> 若需在 **WinPE 安装母机时以图形界面执行**，可直接使用 `dist/clone-sysprep-gui.exe`（原生 Win32 GUI，自动分 WinPE 离线准备与目标 Windows 在线封装两阶段），详见 `docs/WINPE-GUI.md`。

## 1. 确认 UEFI + GPT + EFI 系统分区

```powershell
Get-Partition -DiskNumber 0 | Select-Object PartitionNumber, GptType, DriveLetter, @{N='SizeGB';E={[math]::Round($_.Size/1GB,2)}}
```

期望分区：`1=EFI(300M, EF00)`、`2=MSR(16M, 0C01)`、`3=Windows(100G, 0700)`、`4=Data(剩余, 0700)`。

若 ESP 没有盘符，用 `diskpart` 分配（把 `N` 换成实际 ESP 分区号）：

```powershell
"select disk 0", "select partition N", "assign letter=S", "exit" | diskpart
type S:\EFI\Microsoft\Boot\bootmgfw.efi
type S:\EFI\Microsoft\Boot\BCD
```

## 2. 关闭 BitLocker 并等待完全解密

```powershell
Get-BitLockerVolume -MountPoint C:
Disable-BitLocker -MountPoint C:
```

循环确认 `Get-BitLockerVolume -MountPoint C:` 的 `VolumeStatus` 变为 `FullyDecrypted` 后再继续；加密数据未解密就做扇区级镜像会导致恢复后无法解密启动。若 BitLocker 未关闭，`sysprep /generalize` 会在预校验阶段报 `0x80310039`（`BitLocker is on for the OS volume`）并中止。

## 2b. 清理未预配给所有用户的 Appx 包（MSTeams 等）

Windows 11 的 Teams 个人版（`MSTeams_1.0.0.1_x64__8wekyb3d8bbwe`）常只安装到当前用户、未为所有用户预配，导致 `sysprep /generalize` 报 `0x80073cf2`（`Package ... was installed for a user, but not provisioned for all users`）并中止。封装前在管理员 PowerShell 执行：

```powershell
Get-AppxPackage -AllUsers | Where-Object {$_.Name -eq 'MSTeams'} | Remove-AppxPackage -AllUsers
```

其他包触发同样报错时，从 `C:\Windows\System32\Sysprep\Panther\setuperr.log` 找到 `Package <包名> was installed for a user` 一行，把 `<包名>` 代入上面命令即可。`clone-sysprep-gui.exe` 与 `clone-maker-installer.exe` 已内置该检测与自动清理。

## 3. 关闭休眠、清理临时系统文件

```powershell
powercfg /h off
Remove-Item C:\hiberfil.sys, C:\swapfile.sys -Force -ErrorAction SilentlyContinue
@("$env:TEMP\*", "C:\Windows\Temp\*", "C:\Windows\SoftwareDistribution\Download\*", "C:\Windows\Panther\*") |
  ForEach-Object { Get-ChildItem $_ -Force -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue }
wevtutil cl Application
wevtutil cl System
wevtutil cl Security
wevtutil cl Setup
```

`C:\pagefile.sys` 不要手工删除，由 `sysprep /generalize` 重置。

## 4. 异构机型注入网卡/存储驱动（可选）

同型号机房可跳过；跨机型部署时，把目标机型的 `.inf` 驱动放到 `D:\drivers` 后执行：

```powershell
dism /Online /Add-Driver /Driver:D:\drivers /Recurse
```

## 5. 清理测试账号

删除所有非系统本地账号（保留 `Public`、`Default`、`Default User`、`All Users`），避免 SID 与用户配置被带入镜像。

## 6. 执行 sysprep 并关机

```powershell
C:\Windows\System32\Sysprep\sysprep.exe /generalize /oobe /shutdown
```

如需无人值守应答文件，追加 `/unattend:D:\unattend.xml`。失败时查看 `C:\Windows\System32\Sysprep\Panther\setuperr.log`。

关机后从 PXE 启动进入救援 Linux，执行：

```sh
sh scripts/make-image.sh --os windows --name win11 --version v1 --disk /dev/sda \
  --cdc-bin /opt/clone/bin/clone-cdc \
  --upload http://192.168.10.1:8000 change-me
```
