# Windows 母机 D 盘本地镜像制作安装包（无需 WinPE / 救援 Linux）

适用于**已经装好系统和全部应用软件、准备做成同传母机**的 Windows 电脑。把安装包解压到 D 盘，图形界面填好镜像信息并点「安装本地引导」，之后执行 sysprep 封装并关机；**下次开机自动进入本地 Linux 镜像制作环境**，恢复原引导、制作全量 + CDC 索引镜像、流式上传管理机并自动关机。全程不需要 WinPE、Ubuntu Live USB、拆机挂盘或进 PXE Debug Shell。

---

## 1. 原理与流程

Windows 运行时无法镜像自己正在使用的系统盘，所以安装包采用「临时接管 UEFI 启动 → 离线 Linux 制作 → 恢复原引导」的方式：

1. 安装器把 `vmlinuz` / `initramfs` / `maker.conf` 复制到 `D:\clone-maker\`；
2. 挂载 EFI 系统分区（ESP），把原 `EFI\Microsoft\Boot\bootmgfw.efi` 备份为 `bootmgfw.clonebak`，再将**内嵌 NTFS 驱动的 GRUB 单文件**临时替换为 `bootmgfw.efi`；
3. 母机完成应用安装与 sysprep 封装后关机；
4. 开机时 UEFI 固件按原路径加载 `bootmgfw.efi`（此时是 GRUB），默认 3 秒后自动从 D 盘读取内核与 initramfs 启动 Linux 镜像制作环境；
5. Linux 制作环境依次执行：
   - 读取 `D:\clone-maker\maker.conf`；
   - **恢复 ESP 原始 `bootmgfw.efi` 并删除 `bootmgfw.clonebak` 与临时 GRUB 文件**（因此做进镜像的 EFI 分区是干净的，目标机不会多出启动菜单）；
   - 清理 D 盘 `clone-maker` 目录，在 D 盘建立临时工作区；
   - 调用 `make-image.sh` 制作 `efi.vfat.img`、`win.ntfs.img`（或 `root.ext4.img`）、`manifest.json` 与裸分区 CDC 索引/块仓库；
   - `tar -C <image> -cf - . | curl -X PUT --data-binary @-` 流式上传到管理机 `/api/images/upload`，管理端解包并自动登记数据库；
   - 清理临时目录后关机。
6. 打开 Web 管理台 →「扫描镜像」→「一键同传」选型号组即可分发。

> 如果中途需要退回 Windows：GRUB 倒计时内按 `Esc` 选择「Boot Windows - 恢复原系统引导」，进入 Windows 后点安装器的「恢复原引导/卸载」即可。

---

## 2. 安装包内容

`dist/clone-maker-install.zip`（约 121 MB）解压后：

```
clone-maker-installer.exe      # 原生 Win32 GUI，MSVC 静态 CRT，无 .NET / PowerShell / bat / ps1
payload/
  vmlinuz                      # Linux 6.6.142-lts 内核
  initramfs                    # 含 partclone、ntfs-3g、sgdisk、clone-cdc、make-image.sh、clone-maker.sh
  grubx64.efi                  # 内嵌 NTFS 只读驱动与自动启动菜单的 GRUB 单文件
  grub-standalone.cfg          # 内嵌菜单源码（供核对）
  README.txt
```

也可以不解压 zip，直接使用仓库中的 `dist/clone-maker-installer.exe` 与 `dist/payload/`（保持 exe 与 payload 同级）。

---

## 3. 前置条件

| 项目 | 要求 |
| --- | --- |
| 固件 | UEFI + GPT；**必须在 BIOS 中关闭 Secure Boot**（否则未签名 GRUB 无法启动） |
| 权限 | 管理员身份运行安装器 |
| 加密 | 系统盘若启用 BitLocker，先执行 `manage-bde -off C:` 并等待完全解密（`manage-bde -status C:` 显示「完全解密」）；否则 sysprep 报 `0x80310039`，「封装母机并关机」按钮也会提前拦截 |
| Appx | 新版安装器在 sysprep 前自动读取 `setuperr.log` 并移除未为所有用户预配的每用户包（如 `MSTeams`），避免 `0x80073cf2`；也可按 `docs/WINDOWS-SYSPREP.md` 提前手工清理 |
| 磁盘 | D 盘（NTFS）剩余空间需大于 System 分区实际占用量 + EFI 镜像 + CDC 块仓库；Windows 模板系统分区 100 GiB，建议 D 盘剩余 ≥ 已用系统空间 × 1.2 |
| 分区 | 母机磁盘需符合 Windows 模板：EFI 300M + MSR 16M + Windows 100G + Data(rest)；即系统装在 C 盘、数据盘为 D 盘且在同一块物理盘上 |
| 网络 | 母机与管理机同网段，能访问 `http://<管理机IP>:8000/health` |
| 管理机 | 已运行 `scripts/setup.sh` 或 `scripts/deploy.sh` 部署好的 `clone-server`（含 `/api/images/upload`） |

---

## 4. 操作步骤

### 4.1 准备母机

在母机正常启动的 Windows 中安装好操作系统、补丁、驱动与全部业务软件，按 `docs/WINDOWS-SYSPREP.md` 完成前置检查（账号、驱动、网络等）。

### 4.2 安装本地引导

解压 `clone-maker-install.zip` 到 D 盘（例如 `D:\clone-maker-install\`），**以管理员身份运行 `clone-maker-installer.exe`**：

- 镜像名称：如 `lab-a`（与型号组对应，便于识别）
- 版本：首次 `v1`，后续迭代 `v2`、`v3`
- 系统类型：`windows`（Linux 母机填 `linux`）
- 型号组：建议留空，制作时自动按母机 DMI 归组；也可填写与 Web 台一致的组名
- 管理机地址：`http://192.168.10.1:8000`（改成实际管理机 IP）
- Token：与管理机 `config.yaml` 中的 `server.token` 一致
- 安装盘符：`D:`

建议先点「**环境检查**」确认管理员权限、UEFI、Secure Boot 已关闭、payload 完整、ESP 可挂载，再点「**安装本地引导**」。

### 4.3 封装并关机

点「**安装并封装关机**」可一次性完成安装 + 关闭休眠 + 组件清理 + 清事件日志与临时文件 + `sysprep /generalize /oobe /shutdown` 并关机；也可以只点「安装本地引导」，然后按 `docs/WINDOWS-SYSPREP.md` 手工执行封装命令后关机。

> 封装前请确认所有业务软件已激活/配置完毕，sysprep 后不要再次启动进 Windows，应直接关机并等待下次开机进入镜像制作环境。

### 4.4 开机自动制镜像

母机通电开机 → GRUB 显示「Clone Image Maker - 自动制作并上传镜像」3 秒倒计时 → 自动进入 Linux 制作 → 屏幕输出制作与上传日志 → 成功后自动关机。

制作完成后在 Web 管理台点「扫描镜像」，即可看到 `<镜像名>-<版本>` 与所属型号组，点「一键同传」开始下发。

---

## 5. 界面按钮说明

| 按钮 | 作用 |
| --- | --- |
| 环境检查 | 检查管理员权限、UEFI、Secure Boot、payload 文件、安装盘符与 ESP 挂载状态（只读，不改动系统） |
| 安装本地引导 | 复制 payload 与 maker.conf 到 `D:\clone-maker`，挂载 ESP 备份并临时替换 `bootmgfw.efi` |
| 安装并封装关机 | 先安装本地引导，再执行在线清理与 `sysprep /generalize /oobe /shutdown` 关机 |
| 恢复原引导/卸载 | 将 `bootmgfw.clonebak` 恢复为 `bootmgfw.efi`，删除 `D:\clone-maker`（制作成功后 Linux 端已自动恢复，此按钮用于制作失败/取消时回退） |
| 查看失败日志 | 显示上次 Linux 制作失败时留在 `D:\clone-maker-fail.log` 的原因 |

安装日志保存在 `D:\clone-maker\install.log`；制作日志在 Linux 环境的 `/tmp/clone-maker.log`。

---

## 6. 故障排查

| 现象 | 原因与处理 |
| --- | --- |
| 安装器提示 Secure Boot 已开启 | 进 BIOS 关闭 Secure Boot 后重跑安装器 |
| 开机没进 GRUB，直接进了 Windows | 检查是否已执行 sysprep 关机（Windows 快速启动/重启可能绕过一次性引导），或 ESP 中 `bootmgfw.efi` 被 Windows 更新覆盖；重新点「安装本地引导」 |
| 开机 GRUB 后卡在 `search` 或找不到 vmlinuz | GRUB 2.14 内嵌 ntfs 模块读取 NTFS 失败；检查 D 盘是否为 BitLocker 加密（需先解密），或把 D 盘换为未加密 NTFS |
| 制作失败并自动关机 | 重启回 Windows 后运行安装器点「查看失败日志」；常见原因为管理机地址/Token 错误、D 盘空间不足、磁盘分区不符合模板 |
| 上传失败 | 确认管理机 `/health` 可访问、防火墙放行 8000 端口、Token 一致；`maker.conf` 中的地址不要带末尾斜杠 |
| 目标机开机多出 GRUB 启动项 | 正常情况下 Linux 制作端已恢复 ESP；若手工中断制作，请在 Windows 中点「恢复原引导/卸载」 |
| 想重新制作同一版本镜像 | 上传接口会原子替换 `<images_dir>/<name>-<version>` 目录并更新数据库记录，无需先手工删除旧镜像 |

---

## 7. 重新构建安装包

在 Linux 构建机上：

```sh
# 1. 编译安装器（Windows MSVC 静态 CRT）
cd clone-maker-installer && RUSTFLAGS="-C target-feature=+crt-static" cargo build --release && cd ..

# 2. 生成 GRUB EFI 单文件（需 Ubuntu grub-efi-amd64-bin + grub-common）
sh scripts/build-grub.sh

# 3. 编译 musl 静态产物与 initramfs
sh .wsl-cache/final-build.sh     # 或用 scripts/build-initramfs.sh + cargo build

# 4. 组装安装包
sh scripts/package-installer.sh
```

`/api/images/upload` 接受任意 tar 流（`X-Token` 鉴权），校验成员路径无 `..` 与绝对路径后解包到 `images_dir/<name>-<version>` 并登记数据库，因此同样可用于其它离线镜像导入场景。
