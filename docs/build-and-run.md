# 构建、运行与验证

本文对应 `xtask/src/main.rs` 的当前实现。所有命令都在仓库根目录执行。

## 1. 环境依赖

- Rust 工具链：需要支持 Edition 2024 的稳定版工具链。
- 裸机目标：

  ```bash
  rustup target add aarch64-unknown-none-softfloat
  ```

- QEMU：需要 `qemu-system-aarch64`，并支持 `virt` 机器、GICv3 与 `virtio-blk-device`。

  ```bash
  # Ubuntu / Debian
  sudo apt install qemu-system-arm
  # macOS
  brew install qemu
  ```

## 2. xtask 命令

`.cargo/config.toml` 定义了别名 `xtask = "run --package xtask --"`，因此可以直接使用 `cargo xtask`。

| 命令 | 行为 |
| :--- | :--- |
| `cargo xtask run` | 构建用户程序 → 生成 `disk.img` → 构建内核 → 启动 QEMU |
| `cargo xtask run --release` | 同上，使用 release profile |
| `cargo xtask build` | 构建用户程序、`disk.img` 与内核，不启动 QEMU |
| `cargo xtask disk` | 只构建用户程序并重新生成 `disk.img` |
| `cargo xtask clean` | 删除 `disk.img` 并执行 `cargo clean` |
| `cargo xtask help` | 打印内置帮助 |

`--release` 可以出现在命令前后；xtask 取第一个不以 `-` 开头的参数作为子命令。

## 3. 构建细节

`cargo xtask build` 的顺序：

1. 调用 `cargo build --target aarch64-unknown-none-softfloat`，一次性构建 `USER_PACKAGES`：
   `lajios-init`、`lajios-shell`、`lajios-hello`、`lajios-ipc-demo`。
2. 从 `target/aarch64-unknown-none-softfloat/{debug,release}/` 读取产物，按 `DISK_FILES` 映射打包 `disk.img`。
3. 构建内核 `lajios-kernel`。

关键产物：

| 产物 | 路径 |
| :--- | :--- |
| 内核 ELF | `target/aarch64-unknown-none-softfloat/<profile>/lajios-kernel` |
| 用户程序 | 同目录下的 `lajios-init`、`lajios-shell`、`lajios-hello`、`ipc-server`、`ipc-client` |
| 磁盘镜像 | 仓库根目录 `disk.img` |

`target/` 与 `disk.img` 已在 `.gitignore` 中忽略。

### QEMU 启动参数

`cargo xtask run` 实际执行：

```bash
qemu-system-aarch64 \
  -machine virt,gic-version=3 \
  -cpu cortex-a72 \
  -nographic \
  -global virtio-mmio.force-legacy=false \
  -drive file=disk.img,if=none,format=raw,id=hd0 \
  -device virtio-blk-device,drive=hd0 \
  -kernel target/aarch64-unknown-none-softfloat/debug/lajios-kernel
```

`virtio-mmio.force-legacy=false` 用于让设备报告 VirtIO MMIO v2；驱动只接受版本 2。

## 4. 启动日志

正常启动时（地址、磁盘容量与固件频率可能不同）：

```text
LajiOS AArch64 booted.
Exception vectors installed at 0x4023b800
MMU and Caches enabled (L0=0x40266000)!
Kernel heap initialized: 4096 KiB
VFS initialized (tmpfs mounted, /dev/console ready).
[DTB] Memory: 0x40000000..0x48000000 (128 MiB)
[DTB] Found 32 virtio,mmio slot(s).
[VIRTIO-BLK] Attached disk at 0xa003e00 (8772 sectors, 4386 KiB)
[FS] Mounted LajiFS at /disk (5 file(s)).
Task scheduler initialized (boot task = #0).
ARM Generic Timer initialized (freq=62500000 Hz, timeslice=500ms)
[PROC] Spawned EL0 process #1 (init) at 0x80000000
[init] LajiOS PID 1 init service started.
[PROC] Spawned EL0 process #2 (shell) at 0x80000000
=== LajiOS Userspace Shell (EL0) ===
Type 'help' for commands.
lajios(el0)>
```

判断启动成功的三个关键行：

- `[FS] Mounted LajiFS at /disk (5 file(s)).`
- `[PROC] Spawned EL0 process #1 (init)`
- `lajios(el0)>` 提示符出现

## 5. Shell 验证

在提示符下依次执行：

| 命令 | 预期结果 |
| :--- | :--- |
| `help` | 打印 8 个内置命令 |
| `ls` | 列出 `/etc/motd`、`/disk/init`、`/disk/shell`、`/disk/hello`、`/disk/ipc-server`、`/disk/ipc-client` |
| `cat /etc/motd` | 输出 `Welcome to LajiOS VFS (tmpfs)!` |
| `ticks` | 输出递增的 `Timer ticks` |
| `mem` | 输出堆空闲字节数、块数，以及页帧 `in_use` / `recycled` / `remaining` |
| `run hello` | 运行 ELF 示例：读 `/etc/motd`、创建并写 `/notes.txt`、验证只读句柄写入被拒绝 |
| `cat /notes.txt` | 输出 `Written by EL0 Rust app via Capability Handle!` |
| `run shell` | 启动一个嵌套 Shell；在嵌套 Shell 中 `exit` 返回外层 |
| `crash` | Shell 故意读取内核地址，内核打印 `[USER FAULT]`，`init` 重新拉起 Shell |
| `exit` | 当前 Shell 正常退出，`init` 重新拉起新 Shell |

说明：

- `run hello` 创建的 `/notes.txt` 位于内核 tmpfs，Shell 重启后仍存在，但重启 QEMU 后丢失。
- `ipc-server` 与 `ipc-client` 已打包进 `disk.img`，但 Shell 没有建立通道的命令。内核保留了 `spawn_ipc_demo()` 演示入口，但它尚未接入启动流程；需要临时调用该函数才能验证双向 IPC。
- 阻塞在 `lajios(el0)>` 时，按 `Ctrl-A` 松开再按 `X` 退出 QEMU。

## 6. 新增一个用户程序

以 `user/apps/hello` 为模板：

1. 新建 `user/apps/<name>/`，包含 `Cargo.toml`、`src/main.rs`、`user.ld`、`build.rs`。
2. `Cargo.toml` 依赖 `liblaji`，并使用 `#![no_std]` / `#![no_main]`。
3. 程序入口写 `entry!(main);`，`main` 返回 `i32` 作为退出码。
4. `build.rs` 通过 `cargo:rustc-link-arg-bins=-T<user.ld>` 指定链接脚本。
5. 把包名加入根 `Cargo.toml` 的 `members`。
6. 把包名加入 `xtask/src/main.rs` 的 `USER_PACKAGES`，并把 `(磁盘文件名, 产物名)` 加入 `DISK_FILES`。
7. 重新执行 `cargo xtask disk`（或 `cargo xtask run`），然后在 Shell 中 `run <磁盘文件名>`。

`user.ld` 应把程序链接到 `0x8000_0000` 起，并保留 `.text._start` 段，否则 `entry!` 的入口可能被丢弃。

## 7. 排障

| 现象 | 可能原因与处理 |
| :--- | :--- |
| `qemu-system-aarch64: command not found` | 未安装 QEMU，参考第 1 节 |
| 编译报 `can't find crate for core` / 目标不存在 | 未安装 `aarch64-unknown-none-softfloat` |
| 启动停在 `LajiOS AArch64 booted.` | 异常向量或 MMU 初始化失败；检查 QEMU 是否为 `virt,gic-version=3` |
| 没有 `[FS] Mounted LajiFS` | `disk.img` 缺失或未重新生成，执行 `cargo xtask disk` |
| `[FS] ... (5 file(s))` 数量不对 | `DISK_FILES` 与构建产物不一致，检查用户包是否编译成功 |
| Shell 不出现，反复重启 | 检查 `[PROC] Spawned EL0 process #2 (shell)` 与 `/disk/shell` 是否存在 |
| `run hello` 返回 `NotFound` | `disk.img` 是旧的，重新执行 `cargo xtask disk` |
| 按键无回显 | PL011 接收中断未使能或 GIC 配置问题；对比启动日志中的 UART/GIC 初始化 |
| 退出 QEMU 后终端异常 | 使用 `Ctrl-A` 后 `X`，不要直接关闭终端；必要时执行 `reset` |
| 修改链接脚本后仍用旧布局 | `cargo xtask clean` 后重新构建 |

## 8. 验证清单

一次完整的功能验证建议按以下顺序：

1. `cargo xtask build` 成功，无警告升级为错误的构建错误。
2. `cargo xtask run` 出现 `lajios(el0)>`。
3. `ls` 能看到 6 个条目（`/etc/motd` 加 5 个磁盘文件）。
4. `cat /etc/motd` 内容正确。
5. `run hello` 输出 VFS 与权限校验成功信息。
6. `cat /notes.txt` 能读回 `hello` 写入的内容。
7. `crash` 后出现 `[USER FAULT]`，随后 Shell 重新出现。
8. `exit` 后 Shell 重新出现。
9. `mem` 中 `recycled` 在多次 `run hello` / `crash` 后不为零，说明页帧回收生效。
