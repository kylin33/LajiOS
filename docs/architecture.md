# 系统架构与实现

本文描述 LajiOS 当前版本的实际实现，而不是目标设计。文末列出已知边界，阅读规划相关内容时请以“当前边界”为准。

## 1. 设计取舍

- **AArch64 单核启动**：当前只启用 CPU 0，其余核在 `_start` 中进入 `wfe` 停放；尚不支持 PSCI/SMP。
- **Native ABI 而非 POSIX**：系统调用号、错误码与权限位统一定义在 `crates/lajios-abi`，内核与用户态共享同一份 Rust 类型，不提供 Linux 兼容层。
- **能力句柄而非全局文件描述符**：每个进程持有自己的句柄表，句柄绑定权限位；文件、控制台、IPC 通道统一抽象为内核对象。
- **编译期分层**：Cargo Workspace 按“应用 → 用户运行时 → ABI ← 内核 ← 驱动 ← HAL”的依赖方向组织，依赖只能单向流动，内核不能反向依赖用户态。
- **先保证闭环，再扩展语义**：当前优先把“启动 → 用户态 → 文件/进程/IPC → 退出回收”跑通，许多 POSIX 语义（`argv`、`fork`、可写磁盘、信号）尚未实现。

## 2. 启动流程

内核链接在物理地址 `0x4020_0000`，用户程序链接在 `0x8000_0000`。

| 步骤 | 位置 | 行为 |
| :--- | :--- | :--- |
| 1 | `crates/hal-aarch64/src/cpu.rs` 的 `_start` | 读取 `MPIDR_EL1`，仅 CPU 0 继续；设置 `sp = _stack_top`；清零 `.bss`；跳转 `rust_main` |
| 2 | `kernel/src/main.rs:26` `rust_main` | 安装异常向量表 → 初始化 MMU/堆 → 初始化 VFS → 探测块设备并挂载 `LajiFS` → 初始化调度器 |
| 3 | 同上 | 初始化 GICv3、PL011 接收中断与 Generic Timer（500 ms 时间片） |
| 4 | `kernel/src/user.rs:86` `exec("init")` | 从 `/disk/init` 加载 ELF，创建 PID 1 进程 |
| 5 | `kernel/src/main.rs:43` | 开中断并主动让出 CPU，进入 PID 0 空闲循环（`wfi`） |
| 6 | 用户态 `init` | 循环 `spawn("shell")` + `wait`，Shell 退出或崩溃后自动拉起新实例 |

启动日志示例（地址与磁盘容量随构建变化）：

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

## 3. 分层与依赖

```text
user/apps/* ──┐
              ├──> user/liblaji ──> crates/lajios-abi
user/services/init ─┘                     ^
                                          │
kernel ───────────────────────────────────┤
  ├──> crates/hal-aarch64                 │
  └──> crates/drivers ──> crates/hal-aarch64
```

- `crates/lajios-abi`：零依赖 `no_std`，只包含系统调用号、`SysError`、`Rights` 与默认句柄常量。
- `crates/hal-aarch64`：启动汇编、异常向量、MMU、GICv3、Generic Timer、关中断自旋锁。
- `crates/drivers`：DTB 解析、PL011、VirtIO-blk v2；只依赖 `hal-aarch64` 的地址类型。
- `kernel`：内存、任务、ELF 加载、能力句柄、VFS、`LajiFS`、IPC 与系统调用分发。
- `user/liblaji`：`entry!` 启动宏、系统调用封装、RAII `File`/`Channel` 与 `uprint!`。
- `xtask`：构建与打包工具，不属于内核运行时。

## 4. 内存管理

### 4.1 物理页帧

`kernel/src/mm/frame.rs` 维护一个 bump 分配器与回收池：

- 初始范围：`[_kernel_end, 0x4400_0000)`，即 QEMU 128 MiB 物理内存中的前 64 MiB（见 `kernel/src/mm/mod.rs:17` 的 `RAM_END`）。
- `alloc_frame` 优先从回收池取页，否则推进 `next`；分配后整页清零。
- `dealloc_frame` 把页放回回收池，不与相邻空闲页合并。
- `alloc_contiguous` 只从 bump 区连续分配，用于 4 MiB 内核堆。
- `/sys/mem` 输出 `in_use`、`recycled` 与 `remaining` 三项统计。

### 4.2 内核地址空间

内核启动时建立恒等映射（虚拟地址等于物理地址）：

| 区域 | 地址范围 | 权限 |
| :--- | :--- | :--- |
| DTB | `0x4000_0000` 至内核 `.text` 起点 | 只读、不可执行 |
| 内核 `.text` | `0x4020_0000` 起 | EL1 只读、可执行、EL0 不可执行 |
| 内核 `.rodata` | `.text` 之后 | EL1 只读、不可执行 |
| 内核 `.data`/`.bss`/启动栈及剩余物理内存 | `.rodata` 之后至 `0x4400_0000` | EL1 读写、不可执行 |
| GIC Distributor | `0x0800_0000..0x0801_0000` | Device-nGnRnE |
| GIC Redistributor (CPU 0) | `0x080A_0000..0x080C_0000` | Device-nGnRnE |
| PL011 UART | `0x0900_0000..0x0900_1000` | Device-nGnRnE |
| VirtIO-MMIO | `0x0A00_0000..0x0A00_4000` | Device-nGnRnE |

内核堆是启动时从页帧分配器取的 1024 个连续页（4 MiB），由 `kernel/src/mm/heap.rs` 的链表分配器管理，支持相邻空闲块合并。

### 4.3 用户地址空间

每个进程有独立的 `AddressSpace`（`kernel/src/mm/address_space.rs`）：

- 新建时分配独立的 L0/L1 页表，并把内核 L1 的 MMIO（slot 0）与 RAM（slot 1）表项共享进来；L1 的其余槽位隔离，因此用户态无法访问其他用户映射。
- 用户 ELF 段从 `0x8000_0000` 起按页映射，按段权限选择 `FLAGS_USER_CODE` / `FLAGS_USER_DATA` / `FLAGS_USER_RODATA`，保证 W^X。
- 用户栈固定映射 `0x8010_0000` 起的 4 页（16 KiB），可读写、不可执行。
- `map_page` 拒绝映射低于 `0x8000_0000` 的地址，防止用户页覆盖内核/MMIO 区域。
- `Drop for AddressSpace` 回收该进程拥有的全部页表页与数据页，并断言不会释放 CPU 当前正在使用的根页表。

### 4.4 ELF 加载

`kernel/src/elf.rs` 只支持 ELF64 小端、`PT_LOAD` 段：

- 校验 `p_filesz <= p_memsz`、文件区间与段边界。
- 同一页被多个段共享时复用已分配页帧，避免覆盖。
- `p_memsz > p_filesz` 的 `.bss` 部分依赖页帧分配后的清零。
- 加载完成后刷新指令缓存。

## 5. 异常与系统调用

### 5.1 异常向量

`crates/hal-aarch64/src/trap.rs` 安装 2048 字节对齐的向量表，当前实际使用：

- EL1h 同步异常：`handle_sync_exception`，识别 `BRK` 并跳过，数据中止直接 panic。
- EL1h IRQ：`handle_irq_exception`。
- EL0 同步异常：`handle_el0_sync_exception`，进入系统调用或终止故障进程。
- 其余向量统一 panic。

`TrapFrame` 保存 `x0..x30`、`elr_el1`、`spsr_el1` 与 `sp_el0`，共 272 字节。

### 5.2 EL0 系统调用路径

1. 用户执行 `svc #0`，`x8` 为系统调用号，`x0..x3` 为参数。
2. `kernel/src/user.rs:128` `handle_el0_sync` 读取 `ESR_EL1`，仅当 `EC == 0x15` 时按 `SyscallId::try_from(x8)` 分发。
3. 指针参数先经 `is_valid_user_range` 校验：`[ptr, ptr+len)` 必须完整落在此进程注册的某一个用户区间内（ELF 段页或用户栈），否则返回 `InvalidPointer`。
4. 句柄参数经当前进程 `HandleTable::get(handle, required_rights)` 校验，权限不足返回 `PermissionDenied`。
5. 结果用 `encode_result` 编码：非负数为成功值，负数为 `SysError`；写回 `frame.regs[0]`。
6. 非系统调用的 EL0 同步异常（越权访问、未定义指令等）打印 `[USER FAULT]` 后以退出码 `-1` 终止当前进程，不影响其他进程。

## 6. 任务与进程生命周期

### 6.1 调度器

`kernel/src/task.rs` 实现单核轮转调度：

- 任务上下文只保存 callee-saved 寄存器 `x19..x30` 与 `sp`，由 `switch_context` 汇编切换。
- 每个任务有 16 KiB 内核栈；用户进程额外持有 `AddressSpace`、`HandleTable` 与已注册用户区间。
- 就绪队列为 `VecDeque`；`schedule` 在关中断状态下取下一个任务，切换 `TTBR0_EL1` 后调用 `switch_context`。
- 已退出任务先放入 `dead_tasks`，在调度锁释放后统一 `drop`，从而安全触发 `AddressSpace` 与 `HandleTable` 的析构。
- 触发调度的时机：500 ms 定时器中断、PL011 接收中断、显式 `yield_now`（如控制台阻塞读、`wait_pid` 轮询）。

### 6.2 创建与退出

- `spawn_from_disk`：从 `/disk/<name>` 读入完整 ELF，创建地址空间并加载，映射用户栈，创建默认含控制台句柄的句柄表，然后交给调度器。
- `exit_current`：记录用户进程退出码到 `EXITED_PROCS`，把当前任务移入 `dead_tasks`，切换到下一个就绪任务。
- `wait_pid`：若目标已退出则立即返回退出码；若目标仍在运行则循环 `yield_now`；若既不在运行队列也不在退出表则返回 `NotFound`。当前不校验父子关系。
- PID 1 `init` 只做一件事：循环启动并等待 `shell`。Shell 正常 `exit` 或执行 `crash` 被内核杀死后，`init` 都会重新拉起 Shell。

## 7. 能力句柄

`kernel/src/cap.rs` 的 `HandleTable` 是每个进程私有的 `BTreeMap<u32, HandleEntry>`：

- 每个进程创建时预置句柄 `1`，绑定 `/dev/console`，权限为 `READ | WRITE`。
- `Open` 成功后插入新句柄，权限位由用户传入；若 `create == true` 但未请求 `WRITE`，直接拒绝。
- `Read`/`Write` 分别要求 `READ`/`WRITE`，权限检查发生在每次操作时。
- `OpenFile` 为每个打开实例维护独立读写偏移，不支持 `seek`。
- `Close` 从表中移除句柄；重复关闭返回 `InvalidHandle`。
- `KernelObject` 目前有 `File` 与 `Channel` 两种；进程退出时句柄表被释放，`ChannelEndpoint` 的 `Drop` 会把本端标记为已关闭，对端随后收到 `PeerClosed`。
- `Rights::DUPLICATE` 已定义，但当前没有复制句柄的系统调用，属于预留能力位。

## 8. 虚拟文件系统

`kernel/src/vfs.rs` 定义统一的 `VfsNode` trait：`read_at` / `write_at` / `size`。当前节点类型与路径：

| 路径 | 类型 | 行为 |
| :--- | :--- | :--- |
| `/dev/console` | 字符设备 | 写入走 PL011；读取阻塞等待接收缓冲区，期间 `yield_now` |
| `/etc/motd` | tmpfs 文件 | 启动时预置欢迎文本 |
| `/sys/files` | 动态只读节点 | 打开时生成当前 tmpfs 与 `/disk` 文件列表快照 |
| `/sys/mem` | 动态只读节点 | 打开时生成堆与页帧统计快照 |
| `/disk/<name>` | `LajiFS` 只读文件 | 通过 VirtIO-blk 按扇区读取，写入返回 `PermissionDenied` |
| 其他绝对路径 | tmpfs 文件 | `create == true` 时创建空文件；否则仅查找已存在文件 |

当前没有目录树、`unlink`、`rename`、权限位或时间戳；`/sys/*` 是打开时快照，不是持续更新的文件。

## 9. 块设备与 LajiFS

- 启动时解析 `0x4000_0000` 处的 DTB，找到 `virtio,mmio` 节点，逐个探测版本 2、设备 ID 2 的 VirtIO-blk。
- 驱动使用一条 16 项 split virtqueue，一次请求固定 3 个描述符（请求头、512 字节数据、状态字节），完成方式为轮询 used ring，不使用中断。
- 读写通过固定的 bounce frame 中转，并在内核缓冲区间做一次拷贝；当前不是零拷贝 DMA。
- `LajiFS` 由 `kernel/src/fs.rs` 读取，格式与打包规则见 [lajifs.md](lajifs.md)。

## 10. IPC

`kernel/src/ipc.rs` 提供双向消息通道：

- `create_pair` 创建两个端点，共享两条 `VecDeque<Vec<u8>>` 队列（A→B、B→A）与两个关闭标志。
- `send` 复制消息入队；对端已关闭时返回 `PeerClosed`。
- `recv` 取队首消息，按用户缓冲区长度截断拷贝；缓冲不足时剩余部分被丢弃，不保留消息边界。
- 队列无容量上限，消息在堆上分配；没有优先级、超时或广播。
- 当前 `Spawn` 不会向子进程传递通道；`kernel/src/user.rs:112` 的 `spawn_ipc_demo` 会创建一对端点，把句柄 `2` 分别固定安装到 `ipc-server` 与 `ipc-client`，但该函数尚未接入 Shell 或启动流程，属于演示入口。

## 11. 中断与设备

| 组件 | 实现 | 说明 |
| :--- | :--- | :--- |
| GICv3 | `crates/hal-aarch64/src/gic.rs` | 使能 Distributor 与 CPU 0 Redistributor；PPI 30 为定时器，SPI 33 为 UART |
| Generic Timer | `crates/hal-aarch64/src/timer.rs` | `cntfrq/2` 即 500 ms 周期；每次 IRQ 重装 `cntp_tval_el0` 并累加 ticks |
| PL011 | `crates/drivers/src/pl011.rs` | RX/RT 中断把字节排入 `VecDeque`；`try_read_byte` 供阻塞读使用；另有未启用的异步 `read_byte` Future |
| VirtIO-blk | `crates/drivers/src/virtio_blk.rs` | 版本 2、MMIO；polled completion；每次读写 512 字节 |
| DTB | `crates/drivers/src/dtb.rs` | 零依赖 FDT 解析，只提取 memory 与 `virtio,mmio` 列表 |

## 12. 当前边界

以下内容尚未实现，或只有预留代码，不要按“已支持”使用：

- **单核**：仅 CPU 0 运行，其他核停放；无 PSCI、SMP、SGI。
- **进程模型**：无 `fork`/`exec` 语义、无 `argv`/`env`/工作目录、无信号、无用户态堆与 `mmap`；用户程序只有静态 ELF 段和固定 16 KiB 栈。
- **阻塞语义**：`Wait` 与控制台读通过 `yield_now` 轮询实现，没有等待队列或睡眠状态。
- **文件系统**：`LajiFS` 只读，无目录、删除、重命名、权限和时间戳；tmpfs 只在内存中，重启丢失；最多 64 个磁盘文件。
- **IPC**：无通道容量限制、无消息边界、无超时；Shell 没有启动 IPC 演示的命令。
- **异步运行时**：`kernel/src/async_rt.rs` 有完整的执行器骨架，但未接入主流程；当前调度仍为线程/进程轮转。
- **内存**：内核恒等映射，无 KASLR；页帧分配器只使用前 64 MiB 物理内存；内核堆固定 4 MiB；回收池不做相邻块合并。
- **设备**：无网络、无中断驱动块 I/O、无多队列 VirtIO；VirtIO 完成靠自旋轮询。
- **安全模型**：只有句柄权限位，没有 UID/GID、能力派生、审计或地址空间随机化。

## 13. 关键源码索引

| 主题 | 入口 |
| :--- | :--- |
| 启动汇编 | `crates/hal-aarch64/src/cpu.rs` |
| 内核初始化 | `kernel/src/main.rs:26` |
| 页帧/堆/地址空间 | `kernel/src/mm/{frame,heap,address_space}.rs` |
| 异常与 IRQ | `kernel/src/trap.rs`、`crates/hal-aarch64/src/trap.rs` |
| EL0 系统调用分发 | `kernel/src/user.rs:128` |
| 调度与进程生命周期 | `kernel/src/task.rs` |
| 能力句柄 | `kernel/src/cap.rs` |
| VFS | `kernel/src/vfs.rs` |
| LajiFS | `kernel/src/fs.rs` |
| VirtIO-blk | `crates/drivers/src/virtio_blk.rs` |
| IPC | `kernel/src/ipc.rs` |
| 用户态 SDK | `user/liblaji/src/lib.rs` |
| 构建与打包 | `xtask/src/main.rs`、`xtask/src/mkfs.rs` |
