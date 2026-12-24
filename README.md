# LajiOS

LajiOS 是一个基于 **AArch64** 架构、采用 **Rust-first** 策略从零构建的模块化宏内核操作系统。

项目不追求 POSIX/Linux ABI 兼容性，而是围绕现代操作系统核心机制设计了一套强类型 **Native ABI** 与 **能力句柄模型（Capability-based Handle）**，并通过 Cargo Workspace 在编译期严格约束架构分层边界。系统完整跑通了从裸机启动、硬件隔离、虚拟文件系统、持久化磁盘加载，到 PID 1 `init` 守护进程与独立 EL0 用户态 Shell 的运行闭环。

---

## 核心特性

* **Rust-first 与极简汇编**：核心子系统均采用 Rust (`no_std`) 编写，仅在启动引导、异常入口、上下文切换及降权指令处保留少量 AArch64 汇编。
* **编译期强制模块化**：通过 Cargo Workspace 将硬件抽象层（HAL）、设备驱动、共享 ABI、内核核心与用户态应用物理隔离，杜绝跨层循环依赖。
* **硬件级隔离与零泄漏内存管理**：
  * 4 级页表与 MMU/Cache 管理，严格执行 W^X（写/执行互斥）权限。
  * 每进程独立 `TTBR0_EL1` 地址空间（`AddressSpace`），进程退出或异常崩溃时通过 Rust RAII (`Drop`) 自动回收私有页表与用户页帧。
* **Native ABI 与能力安全模型**：
  * 内核与用户态共享零依赖 `lajios-abi` 契约，编译器保证系统调用号与错误码两端严格一致。
  * 基于权限位（`Rights::READ | WRITE | DUPLICATE`）的句柄表，统一管理文件、控制台与双向 IPC 通道。
* **设备发现与持久化存储**：内置零依赖扁平设备树（FDT/DTB）解析器、VirtIO-MMIO v2 块设备驱动及轻量级只读磁盘文件系统（`LajiFS`），支持从虚拟磁盘动态加载并执行外部 ELF64 用户程序。
* **完整的用户态进程闭环**：内核启动后仅拉起 PID 1 `init` 服务；`init` 负责启动并守护 EL0 Shell，Shell 崩溃或退出后可由 `init` 自动回收并拉起新实例。
* **纯 Rust 一键构建系统**：采用标准 `cargo xtask` 工作流，集成用户态交叉编译、`LajiFS` 磁盘镜像打包与 QEMU 启动，零外部 `Makefile` 依赖。

---

## 系统架构

### 分层设计

| 层级 | 核心职责 | 对应 Crate / 产物 |
| :--- | :--- | :--- |
| **Applications** | 交互式 EL0 Shell、VFS/IPC 验证程序 | `user/apps/*`（独立 ELF64） |
| **System Services** | PID 1 进程守护服务 (`init`) | `user/services/init` |
| **User Runtime / Native SDK** | 用户态启动宏 `entry!`、系统调用封装、RAII `File` / `Channel` | `user/liblaji` |
| **Shared ABI Contract** | 系统调用号、`SysError`、`Rights` 与默认句柄常量 | `crates/lajios-abi` |
| **Kernel Core** | 内存管理、抢占式调度、ELF 加载器、能力句柄表、VFS、`LajiFS`、IPC | `kernel` |
| **Device & Driver Layer** | DTB 解析、PL011 串口（RX 中断）、VirtIO-blk v2 块设备驱动 | `crates/drivers` |
| **HAL / Arch Layer** | AArch64 启动、异常向量表、GICv3 (PPI+SPI)、Generic Timer、MMU、关中断自旋锁 | `crates/hal-aarch64` |

### 目录结构

```text
lajios/
├── Cargo.toml                  # Workspace 定义
├── .cargo/config.toml          # xtask 命令别名配置
├── docs/                       # 架构、ABI、LajiFS 与构建文档
├── xtask/                      # 纯 Rust 构建、LajiFS 打包与 QEMU 启动工具
├── crates/
│   ├── lajios-abi/             # 内核与用户态共享的 Native ABI 契约
│   ├── hal-aarch64/            # AArch64 架构相关硬件抽象层
│   └── drivers/                # 架构无关外设驱动 (DTB / PL011 / VirtIO-blk)
├── kernel/                     # 宏内核主体与链接脚本 (linker.ld)
└── user/
    ├── liblaji/                # 用户态 Native Rust SDK
    ├── services/
    │   └── init/               # PID 1 守护服务
    └── apps/
        ├── shell/              # 独立 EL0 交互式 Shell
        ├── hello/              # VFS 与能力权限校验示例
        └── ipc_demo/           # 双进程 IPC Channel 通信示例 (ipc-server / ipc-client)
```

---

## 文档

`docs/` 目录提供 README 之外的深入说明：

| 文档 | 内容 |
| :--- | :--- |
| [docs/architecture.md](docs/architecture.md) | 启动流程、内存布局、异常与调度、能力句柄、VFS/IPC 的实现与当前边界 |
| [docs/native-abi.md](docs/native-abi.md) | 寄存器约定、系统调用语义、错误码、句柄权限与用户指针校验 |
| [docs/lajifs.md](docs/lajifs.md) | `LajiFS` 磁盘镜像的字节级格式与打包规则 |
| [docs/build-and-run.md](docs/build-and-run.md) | `cargo xtask` 内部流程、QEMU 参数、启动日志与验证清单 |
| [docs/learning_route.md](docs/learning_route.md) | 从零实现操作系统的学习路线与当前代码映射 |

---

## 快速开始

### 环境依赖

* **Rust 工具链**（支持 Edition 2024），并安装裸机 AArch64 编译目标：
  ```bash
  rustup target add aarch64-unknown-none-softfloat
  ```
* **QEMU**（需支持 `virt` 机器、`gic-version=3` 及 `virtio-blk-device`）：
  * Ubuntu / Debian：`sudo apt install qemu-system-arm`
  * macOS：`brew install qemu`

### 编译与运行

在仓库根目录直接执行 `cargo xtask run`，工具将自动完成所有用户态 ELF 编译、生成 `disk.img`、编译内核并启动 QEMU：

```bash
cargo xtask run
```

常用构建子命令：

```bash
cargo xtask run --release   # 以 Release 模式构建并运行
cargo xtask build           # 仅构建内核、用户程序与 disk.img，不启动 QEMU
cargo xtask disk            # 仅重新编译用户程序并打包 disk.img
cargo xtask clean           # 清理构建产物与 disk.img
```

> 退出 QEMU：按 `Ctrl-A`，松开后按 `X`。

---

## 用户态 Shell 使用示例

系统启动完成后将由 PID 1 `init` 自动拉起 EL0 Shell（提示符 `lajios(el0)> `），内置以下命令：

| 命令 | 说明 |
| :--- | :--- |
| `help` | 查看可用命令列表 |
| `ls` | 读取 `/sys/files`，列出 `tmpfs` 与 `/disk` 中的全部文件及大小 |
| `cat <path>` | 读取并打印文件内容（例如 `cat /etc/motd`） |
| `mem` | 读取 `/sys/mem`，查看内核堆空闲字节与物理页帧回收统计 |
| `ticks` | 查询当前 ARM Generic Timer 滴答计数 |
| `run <app>` | 通过 `Spawn` + `Wait` 运行 `/disk/<app>`（例如 `run hello`） |
| `crash` | 故意触发 EL0 越权读取内核内存，验证硬件拦截与 PID 1 自动重启 Shell |
| `exit` | 正常退出当前 Shell，验证 PID 1 自动拉起新实例 |

---

## Native ABI 概览

系统调用遵循 AArch64 `svc #0` 约定：`x8` 传递 `SyscallId`，`x0..x3` 传递参数，`x0` 返回结果（非负值为成功返回值，负值对应 `SysError` 枚举）。

| 编号 | 名称 | 参数签名 | 说明 |
| :---: | :--- | :--- | :--- |
| `1` | `Write` | `(handle, ptr, len)` | 向具备 `WRITE` 权限的文件、控制台或 IPC 通道写入数据 |
| `2` | `GetTicks` | `()` | 获取系统时钟滴答计数 |
| `3` | `Exit` | `(code)` | 终止当前进程并记录退出码，回收地址空间与句柄表 |
| `4` | `Read` | `(handle, ptr, len)` | 从具备 `READ` 权限的文件、控制台或 IPC 通道读取数据 |
| `5` | `Open` | `(path_ptr, path_len, rights, create)` | 打开或创建 VFS 节点，返回绑定指定权限位的句柄 |
| `6` | `Close` | `(handle)` | 关闭句柄并释放底层内核对象引用 |
| `7` | `Spawn` | `(name_ptr, name_len)` | 从 `/disk/<name>` 加载 ELF64 并创建独立 EL0 子进程，返回 PID |
| `8` | `Wait` | `(pid, status_ptr)` | 阻塞等待指定子进程退出，并将退出码写回用户态地址 |

---

## 演进路线

- [x] **M1**：Cargo Workspace 拆分、`lajios-abi` 契约与 `hal-aarch64` / `drivers` 架构解耦
- [x] **M2**：用户态 SDK (`liblaji`)、ELF64 解析加载器、每进程独立页表与页帧回收
- [x] **M3**：能力句柄表、VFS (`tmpfs` / `/dev/console`)、双向 `IPC Channel` 与多 EL0 进程并发
- [x] **M4**：DTB 设备树解析、`VirtIO-blk` 块设备驱动、`LajiFS` 与磁盘动态加载 ELF
- [x] **M5**：`cargo xtask` 构建系统、进程生命周期 (`Spawn`/`Wait`)、PID 1 `init` 与独立 EL0 Shell
- [ ] **M6**：LajiFS v3、重定向与多级管道已实现，待补文件系统异常路径测试
- [ ] **M7**：VMA 与按需分页已实现，待补页帧引用计数
- [ ] **M8**：多核启动与跨核唤醒已实现，待补单核和四核回归验证
- [ ] **M8.5（当前主线）**：RamDisk 无 VirtIO 启动、板级支持与真机 EL0 Shell
- [ ] **M9**：`VirtIO-net`、`smoltcp` 与用户态网络程序
- [ ] **M10**：写时复制、共享映射与多核负载均衡
- [ ] **M11**：系统服务与应用

具体任务、进度和验收条件见[开发路线图](docs/roadmap.md)。

---

## 许可证

本项目采用 MIT / Apache-2.0 双许可证（按需替换为你的实际许可证文件）。
