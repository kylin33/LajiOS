# 从零实现 LajiOS：学习路线与实现映射

这条路线最初按 5 个阶段组织：异常与同步、内存与 MMU、中断与时钟、并发与任务、用户态与外设。项目现在已经跑到“PID 1 + EL0 Shell + 磁盘 ELF + 能力/VFS/IPC”的闭环，下面保留每个阶段的学习目标与 Rust 实战点，并标注当前实现状态和对应源码入口。

状态说明：

- **已完成**：目标行为可在当前系统中直接验证。
- **部分完成**：核心机制存在，但验收项或配套能力尚未完整接通。
- **预留**：有代码骨架，未进入主流程。
- **规划中**：尚未实现。

## 阶段总览

| 阶段 | 核心目标 | 当前状态 | 主要入口 |
| :--- | :--- | :--- | :--- |
| 1. 异常与同步基石 | 异常向量、TrapFrame、同步异常解码、关中断自旋锁 | 已完成 | `crates/hal-aarch64/src/trap.rs`、`kernel/src/trap.rs` |
| 2. 内存与 MMU | 页帧分配、4 级页表、MMU/Cache、内核堆 | 已完成 | `kernel/src/mm/`、`crates/hal-aarch64/src/mmu.rs` |
| 3. 中断与时钟 | GICv3、Generic Timer、PL011 接收中断 | 已完成 | `crates/hal-aarch64/src/{gic,timer}.rs`、`crates/drivers/src/pl011.rs` |
| 4. 并发与任务 | 上下文切换、时间片抢占、异步执行器 | 部分完成 | `kernel/src/task.rs`、`kernel/src/async_rt.rs` |
| 5. 用户态与外设 | EL0 降权、ELF64 加载、系统调用、VirtIO-blk | 已完成（DMA 为零拷贝预留） | `kernel/src/{user,elf}.rs`、`crates/drivers/src/virtio_blk.rs` |

## 阶段 1：异常与同步基石

**学习目标**

- 理解 AArch64 异常向量表（`VBAR_EL1`）的 16 个入口与 EL1h/EL0 的区分。
- 理解 `TrapFrame` 如何保存 `x0..x30`、`ELR_EL1`、`SPSR_EL1`、`SP_EL0`。
- 学会解码 `ESR_EL1` 的 `EC`/ISS 与 `FAR_EL1`，定位同步异常原因。
- 用 RAII 守卫实现关中断自旋锁，避免“持锁时被中断、中断里再抢同一把锁”的死锁。

**Rust 实战点**

- `SpinLockGuard<'a, T>` + `Deref`/`Drop`。
- `#[repr(C)]` 的 `TrapFrame` 与汇编栈布局严格对应。
- `global_asm!` 保存/恢复上下文，`unsafe` 边界集中在入口处。

**当前实现**

- 向量表在 `crates/hal-aarch64/src/trap.rs`，EL1h 同步、EL1h IRQ、EL0 同步三类入口已接通。
- `kernel/src/trap.rs` 处理 `BRK`、IRQ 与 EL0 系统调用；EL1 数据中止目前直接 panic。
- `crates/hal-aarch64/src/sync.rs` 提供关中断保护的 `SpinLock`，调度器与 VFS/IPC 都依赖它。

**验收方式**

- Shell 执行 `crash`：EL0 越权读内核地址，内核打印 `[USER FAULT]` 并杀死进程，`init` 重新拉起 Shell。
- 内核态 `brk #0` 会被 `handle_sync_exception` 捕获并跳过；可在调试时临时加入。

**与原路线的差异**

原验收项“故意执行非法内存访问，内核能捕获并精准打印异常原因与出错 PC”在 EL0 侧已实现；EL1 侧数据中止仍是 panic，尚未做可恢复的缺页/错误处理。

## 阶段 2：内存与 MMU

**学习目标**

- 解析 QEMU 传入的 DTB，取得内存范围与设备信息。
- 实现物理页帧分配器，理解 bump 分配与回收池的取舍。
- 建立 AArch64 4 级页表，配置 `MAIR_EL1`/`TCR_EL1`/`TTBR0_EL1`，开启 MMU 与 Cache。
- 实现 `GlobalAlloc` 内核堆，支持 `Vec`、`Box`、`BTreeMap` 等 `alloc` 类型。

**Rust 实战点**

- `PhysAddr` / `VirtAddr` Newtype，编译期阻止地址混用。
- `NonNull`、`MaybeUninit`、`GlobalAlloc` 与链表分配器。
- 用 `Drop` 管理页表页与用户页帧的生命周期。

**当前实现**

- `kernel/src/mm/frame.rs`：`[_kernel_end, 0x4400_0000)` 的页帧分配器，带回收池与统计。
- `kernel/src/mm/mod.rs`：恒等映射内核各段、DTB、GIC、UART、VirtIO MMIO；按 W^X 设置权限。
- `kernel/src/mm/heap.rs`：4 MiB 连续堆，按地址排序的空闲链表，支持相邻块合并。
- `kernel/src/mm/address_space.rs`：每进程独立 L0/L1，共享内核 MMIO 与 RAM 表项，`Drop` 回收全部私有页。
- `/sys/mem` 可查看堆与页帧统计。

**验收方式**

- 系统启动日志出现 `MMU and Caches enabled` 与 `Kernel heap initialized: 4096 KiB`。
- 用户程序正常运行，说明 `Vec`/`Box` 与用户页表均可用。
- 反复 `run hello` 或 `crash` 后，`mem` 的 `recycled` 增长，说明地址空间析构生效。

**与原路线的差异**

原路线提到“分配器纯算法层通过宿主机 `cargo miri test`”。当前没有为分配器建立宿主机单测与 Miri 测试，页帧分配器也尚未做空闲块合并。

## 阶段 3：中断与时钟

**学习目标**

- 驱动 GICv3：Distributor、Redistributor、PPI/SPI 的使能与优先级。
- 配置 ARM Generic Timer 周期中断，维护 tick 计数。
- 用 PL011 接收中断把串口输入放入缓冲区，而不是轮询寄存器。

**Rust 实战点**

- Trait 抽象设备接口（`BlockDevice`、`VfsNode`）。
- 安全 MMIO 封装：`read_volatile` / `write_volatile` 与位域常量。
- 中断上下文与 `Send`/`Sync` 边界：共享设备状态放在 `SpinLock` 后。

**当前实现**

- `crates/hal-aarch64/src/gic.rs`：GICD/GICR 初始化，PPI 30（定时器）、SPI 33（UART）。
- `crates/hal-aarch64/src/timer.rs`：`cntfrq/2` 即 500 ms 周期，tick 用原子变量累加。
- `crates/drivers/src/pl011.rs`：RX/RT 中断排空 FIFO 到 `VecDeque`，`try_read_byte` 供控制台读使用。
- 定时器与 UART IRQ 都会触发一次调度，因此输入和时钟都能推动任务切换。

**验收方式**

- Shell 执行 `ticks`，数值持续增长。
- 在 Shell 中输入字符有回显，`help`、`ls` 等命令可交互。

**与原路线的差异**

原路线要求“每秒定时打印 Tick”。当前不自动打印，改为通过 `ticks` 系统调用按需查询，避免串口输出干扰 Shell。

## 阶段 4：并发与任务

**学习目标**

- 实现内核线程上下文切换：保存 `x19..x30` 与 `sp`，支持主动让出与时间片抢占。
- 实现就绪队列与轮转调度，理解“关中断 + 调度锁”的临界区设计。
- 手写无栈协程执行器：`Future`、`Waker`、`Context`、`Pin<Box<dyn Future>>`。
- 用无锁或低锁环形缓冲区连接中断与异步任务。

**Rust 实战点**

- `Pin<&mut T>`、`Future`、`Waker` 与手写执行器。
- `Arc<SpinLock<...>>` 的唤醒路径，避免在持锁时调用 `wake`。
- 任务生命周期与 `Drop`：退出任务延迟回收，避免在调度锁内释放地址空间。

**当前实现**

- `kernel/src/task.rs`：`TaskContext` + `switch_context` 汇编；16 KiB 内核栈；`VecDeque` 就绪队列；`schedule`/`exit_current`/`wait_pid`。
- 定时器与 UART 中断触发抢占；`yield_now` 用于主动让出。
- `kernel/src/async_rt.rs`：完整的执行器骨架（`TaskWaker`、就绪队列、`wfi` 空闲）。
- `crates/drivers/src/pl011.rs` 有 `RxByteFuture` 与 `read_byte`。

**当前状态：部分完成**

- 线程/进程级上下文切换与时间片抢占已完成，用户进程可并发运行。
- 异步执行器与 `RxByteFuture` 尚未接入主流程；当前控制台读仍走“内核态 `try_read_byte` + `yield_now`”路径。
- 没有 SPSC 环形缓冲区的独立实现；PL011 使用 `SpinLock<VecDeque<u8>>`。
- 没有专门的内核线程演示程序；`spawn` 接口存在，但启动流程只创建用户进程。

**验收方式**

- 同时运行多个用户进程（例如嵌套 `run shell`），定时器中断能让它们轮转。
- `crash` 只杀死当前 Shell，`init` 仍能继续运行并拉起新 Shell，说明调度与回收没有被破坏。

**下一步建议**

1. 把 `async_rt::Executor` 接入内核主循环，用一个内核任务消费 `pl011::read_byte()`。
2. 为控制台读增加等待队列，替换 `yield_now` 轮询。
3. 增加 SPSC 环形缓冲区，作为中断与异步任务之间的无锁通道。

## 阶段 5：用户态与外设

**学习目标**

- 用 `eret` 从 EL1 降权到 EL0，设置 `SPSR_EL1=0` 与 `SP_EL0`。
- 解析 ELF64，按 `PT_LOAD` 段建立用户页表，落实 W^X。
- 实现 `svc #0` 分发、用户指针校验、错误码传播。
- 驱动 VirtIO-blk，从磁盘镜像加载并运行用户程序。

**Rust 实战点**

- 跨特权级安全边界：用户指针区间校验、`from_raw_parts` 的 `unsafe` 前置条件。
- `Result` 错误传播：内核错误编码为负 `i64`，用户态 `decode_result` 还原。
- DMA 缓冲区生命周期：当前用固定 bounce frame + 拷贝，尚未做到零拷贝。

**当前实现**

- `kernel/src/user.rs`：`enter_user_mode` 汇编、用户栈映射、系统调用分发、EL0 故障终止。
- `kernel/src/elf.rs`：ELF64 `PT_LOAD` 加载，段权限映射，指令缓存刷新。
- `crates/drivers/src/virtio_blk.rs`：VirtIO MMIO v2、split virtqueue、轮询完成、512 字节扇区读写。
- `kernel/src/fs.rs`：`LajiFS` 挂载与按扇区读取。
- `user/liblaji` + `user/apps/{shell,hello,ipc_demo}` + `user/services/init`：完整的用户态闭环。

**验收方式**

- 启动后自动进入 EL0 Shell。
- `run hello` 从磁盘加载独立 ELF，完成 VFS 读写与能力权限校验。
- 从 Shell 直接 `run ipc-server` 不会建立通道：子进程只拿到控制台句柄，通道句柄 2 只由内核 `spawn_ipc_demo()` 安装，而该入口尚未接入启动流程。

**与原路线的差异**

原路线中的“零拷贝 DMA 缓冲区生命周期管理”尚未实现：VirtIO 请求使用固定的 bounce frame，数据在用户/内核缓冲与 DMA 缓冲之间各拷贝一次。这是后续可优化的方向。

## 已超出原路线的部分

在原 5 个阶段之外，项目还完成了：

| 能力 | 入口 |
| :--- | :--- |
| Cargo Workspace 分层与 Native ABI 契约 | `Cargo.toml`、`crates/lajios-abi` |
| 用户态 SDK（`entry!`、RAII `File`/`Channel`、`uprint!`） | `user/liblaji` |
| 能力句柄表与权限位 | `kernel/src/cap.rs` |
| VFS（tmpfs、`/dev/console`、`/sys/*`、`/disk/*`） | `kernel/src/vfs.rs` |
| 双向 IPC Channel 与 `PeerClosed` | `kernel/src/ipc.rs` |
| 持久化磁盘镜像与打包工具 | `xtask/src/mkfs.rs`、`docs/lajifs.md` |
| PID 1 `init` 守护与 Shell 自动重启 | `user/services/init`、`user/apps/shell` |
| `cargo xtask` 一键构建/QEMU 启动 | `xtask/src/main.rs` |

## 后续路线

README 中的 M6 规划可以拆成以下学习/实现顺序：

1. **SMP 与核间中断**：PSCI 启动从核、每核 GIC Redistributor、SGI 调度 IPI、每核就绪队列或全局队列。
2. **等待队列与真正的阻塞**：用 `Waker`/等待队列替换 `wait_pid` 与控制台读的 `yield_now` 轮询。
3. **进程参数与用户堆**：`argv`/`env` 传递、`brk`/`mmap`、按需缺页。
4. **可写文件系统**：在 `LajiFS` 上增加分配器与目录，或接入更完整的文件系统。
5. **网络**：`VirtIO-net` + `smoltcp`，从 ARP/ICMP 做到 TCP echo。
6. **可观测性与测试**：宿主机单测、QEMU 自动化启动脚本、内核日志分级。

## 建议阅读顺序

1. `crates/hal-aarch64/src/cpu.rs` → `kernel/src/main.rs`：先看清启动到 `rust_main` 的路径。
2. `kernel/src/mm/`：理解页帧、页表、堆与地址空间。
3. `crates/hal-aarch64/src/trap.rs` → `kernel/src/trap.rs` → `kernel/src/user.rs`：理解异常如何进入系统调用。
4. `kernel/src/task.rs`：理解进程如何被创建、切换、退出与回收。
5. `kernel/src/cap.rs` → `kernel/src/vfs.rs` → `kernel/src/fs.rs` → `kernel/src/ipc.rs`：理解资源如何被安全地暴露给用户态。
6. `user/liblaji` → `user/services/init` → `user/apps/shell`：从用户态反看 ABI。
7. `xtask/src/main.rs` → `xtask/src/mkfs.rs`：理解构建与磁盘镜像如何生成。
