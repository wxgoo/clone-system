# WinPE 母机封装 GUI（clone-sysprep-gui.exe）

`docs/WINDOWS-SYSPREP.md` 的手工命令已做成单文件原生 Win32 GUI：`dist/clone-sysprep-gui.exe`（约 353 KB）。
仅依赖 `KERNEL32.dll`、`USER32.dll`、`ADVAPI32.dll`、`ntdll.dll` 与系统 API-set，**不需要 .NET Framework、PowerShell、VC++ 运行库，也不包含任何 `.bat` / `.cmd` / `.ps1` 脚本**，可直接放进 WinPE 运行。

## 关键限制：WinPE 里不能执行 sysprep

WinPE 是**离线 Windows**：`sysprep.exe` 不在 WinPE 中，且不支持对离线系统执行 `/generalize`。因此 GUI 自动识别环境并分两阶段：

| 阶段 | 运行环境 | 可做的工作 |
| --- | --- | --- |
| 一阶段 | WinPE（系统盘 `X:`） | 检查目标 Windows 分区与 ESP/BCD、离线挂起 BitLocker 保护、`dism /Image:` 离线注入网卡/存储驱动、离线清理临时文件/休眠文件/事件日志、把自身复制到目标 Windows 并写入 `RunOnce` |
| 二阶段 | 重启进入目标 Windows | 由 `RunOnce` 自动带 `--auto` 拉起同一 exe：关闭 BitLocker 并等待完全解密、`powercfg /h off`、清理临时系统与事件日志、`dism /Online` 注入驱动、列出本地账号、`sysprep /generalize /oobe /shutdown` |

关机后再 PXE 进入救援 Linux，执行 `scripts/make-image.sh --os windows` 制作镜像。

## 在 WinPE 中使用

1. 制作 WinPE 时建议加入可选组件 `WinPE-BitLocker`（否则 `manage-bde.exe` 缺失，BitLocker 步骤会给出提示；目标的完全解密会在二阶段完成）：

   ```cmd
   dism /Image:X:\mount /Add-Package /PackagePath:"<WinPE ADK>\WinPE_OCS\winpe-bitlocker.cab"
   ```

2. 把 `dist/clone-sysprep-gui.exe` 复制到 WinPE 镜像的 `Windows\System32\` 或 U 盘：

   ```cmd
   copy dist\clone-sysprep-gui.exe X:\mount\Windows\System32\
   ```

3. 从 WinPE 启动后，在命令提示符输入 `clone-sysprep-gui.exe`（或双击 exe）。界面中可勾选步骤、填写驱动目录（默认 `D:\drivers`）、目标 Windows 盘符（默认 `C:`）、可选 `unattend.xml` 路径，点击「仅环境检查」或「开始执行选中步骤」。
   - 写入 RunOnce 前程序会自动启用 `SeBackupPrivilege` / `SeRestorePrivilege`，避免离线加载 `SOFTWARE` 单元时 `RegLoadKeyW` 返回 `1314`（ERROR_PRIVILEGE_NOT_HELD）。
   - 若仍报 1314/5，请确认以管理员身份运行，且目标 Windows 未处于休眠/快速启动状态（离线 hive 被占用）。
4. 一阶段完成后按提示重启，从本地硬盘进入 Windows，程序会自动完成封装并关机。二阶段执行 sysprep 前会自动读取 `C:\Windows\System32\Sysprep\Panther\setuperr.log`，移除其中记录的「仅安装给某用户、未为所有用户预配」的 Appx 包（典型如 `MSTeams`），避免 `0x80073cf2` 中止。
5. 日志同时显示在窗口内，并写入 `X:\clone-sysprep.log`（WinPE）/ `C:\Windows\clone-sysprep.log`（Windows）。

## 自行编译 exe

在 Windows 上（需 MSVC 工具链）：

```sh
cd winpe-gui
RUSTFLAGS="-C target-feature=+crt-static" cargo build --release
# 输出：target/release/clone-sysprep-gui.exe
```

`--selftest` 只创建窗口与控件并退出，不执行任何系统命令，可用于验证兼容性；`--auto` 为 RunOnce 自动模式（按顺序执行全部步骤）。

## 安全提示

- 二阶段最后一步会执行 `sysprep /generalize /oobe /shutdown` 并**自动关机**，请在确认母机已安装所需软件、驱动且无需保留账号数据后再运行。
- 若目标盘 BitLocker 仍加密，必须先完成完全解密再做扇区级镜像，否则恢复后无法解密启动。
- 本项目不含任何脚本文件；所有操作均由 exe 调用 Windows 自带系统命令完成。
