# 预编译产物（x86_64）

| 文件 | 说明 |
| --- | --- |
| `clone-server.linux` | musl 静态链接管理端（Rust 1.101.0） |
| `clone-cdc` | musl 静态链接 CDC 工具（index / pack / verify / apply） |
| `clone-sysprep-gui.exe` | WinPE / Windows 母机封装 GUI（原生 Win32，静态 CRT，详见 `docs/WINPE-GUI.md`） |
| `vmlinuz` | Linux 6.6.142-lts 内核 |
| `initramfs.part00`, `initramfs.part01` | PXE initramfs 分片（每片 < 100 MB，规避 Gitee/GitHub 单文件限制） |
| `initramfs.sha256` | 合并后完整 initramfs 的 SHA-256 校验值 |

合并与校验：

```sh
cat dist/initramfs.part* > /srv/tftp/boot/initramfs
(cd /srv/tftp/boot && sha256sum -c /path/to/dist/initramfs.sha256)
cp dist/vmlinuz /srv/tftp/boot/vmlinuz
```

内置默认启动配置：`SERVER=http://192.168.10.1:8000`、`TOKEN=change-me`、`IFACE=eth0`。
部署到实际管理机时请按 `initramfs/build.sh` 中的变量重新生成，或在内核命令行追加 `clone_iface=<网卡名>`。

重新构建：`sh scripts/build-initramfs.sh`（需 Alpine 3.20 容器与 musl 静态 `clone-cdc`）。
