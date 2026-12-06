# Native ABI

LajiOS 不实现 POSIX 系统调用，而是定义一套内核与用户态共同编译的 Native ABI。唯一事实来源是 `crates/lajios-abi/src/lib.rs`；本文解释其语义与使用约束。

## 1. 寄存器约定

系统调用通过 `svc #0` 触发，遵循 AArch64 调用约定：

| 寄存器 | 用途 |
| :--- | :--- |
| `x8` | `SyscallId`（`u64`） |
| `x0` | 参数 0；返回时存放结果 |
| `x1` | 参数 1 |
| `x2` | 参数 2 |
| `x3` | 参数 3 |
| `x0..x18` | 调用者保存，系统调用可能改写 |
| `x19..x30` | 被调用者保存，内核切换上下文时保护 |

返回值编码在 `x0`：

- 非负数：成功，含义由系统调用决定（字节数、句柄、PID 或 0）。
- 负数：`SysError` 的原始值（`-1 .. -9`），用户态用 `decode_result` 还原为 `Result<usize, SysError>`。

没有单独的 `errno` 指针，也没有“部分成功”语义：成功返回完整长度或完整对象，否则返回错误。

## 2. 系统调用

| 编号 | 名称 | 参数寄存器 | 成功返回 | 主要错误 |
| :---: | :--- | :--- | :--- | :--- |
| 1 | `Write` | `x0=handle`, `x1=buf`, `x2=len` | 写入字节数 | `InvalidHandle`、`PermissionDenied`、`InvalidPointer`、`InvalidUtf8`、`PeerClosed` |
| 2 | `GetTicks` | 无 | 定时器 tick 计数（`u64`） | 无 |
| 3 | `Exit` | `x0=code` | 不返回 | 无 |
| 4 | `Read` | `x0=handle`, `x1=buf`, `x2=len` | 读取字节数，0 表示文件末尾 | `InvalidHandle`、`PermissionDenied`、`InvalidPointer`、`PeerClosed` |
| 5 | `Open` | `x0=path`, `x1=path_len`, `x2=rights_bits`, `x3=create` | 新句柄（`u32`） | `InvalidPointer`、`InvalidUtf8`、`PermissionDenied`、`NotFound`、`NotSupported` |
| 6 | `Close` | `x0=handle` | 0 | `InvalidHandle` |
| 7 | `Spawn` | `x0=name`, `x1=name_len` | 子进程 PID（`u64`） | `InvalidPointer`、`InvalidUtf8`、`NotFound`、`NotSupported` |
| 8 | `Wait` | `x0=pid`, `x1=status_ptr` | 0，并把退出码写入 `status_ptr` | `InvalidPointer`、`NotFound` |

说明：

- `GetTicks` 不走 `Result` 编码；`liblaji` 直接返回 `u64`。
- `Exit` 的 `code` 按 `i32` 传入，内核保存为 `i64`；`Wait` 写回的是 8 字节 `i64`。
- `Write` 对控制台要求内容是合法 UTF-8；对磁盘只读文件和只读权限句柄返回 `PermissionDenied` 或由文件节点拒绝。
- `Read` 在控制台上阻塞，直到至少读到一个字节；文件读到末尾返回 0。
- `Open` 的 `create` 只在 tmpfs 命名空间内创建新节点；`/disk/*` 即使 `create == true` 也返回 `PermissionDenied`；`/dev/console`、`/sys/*`、`/etc/motd` 直接打开已有节点，`create` 不改变它们的只读性质。
- `Spawn` 的 `name` 是 `/disk` 下的文件名（如 `hello`），不是完整路径；子进程不会继承父进程的句柄。
- `Wait` 可等待任意存活 PID，不限于子进程；`status_ptr == 0` 表示不接收退出码，此时不检查对齐。

## 3. 权限位

`Rights` 是 `u32` 位图，当前有效位：

| 位 | 名称 | 含义 |
| :---: | :--- | :--- |
| 0 | `READ` | 允许 `Read` |
| 1 | `WRITE` | 允许 `Write` |
| 2 | `DUPLICATE` | 预留，当前没有复制句柄的系统调用 |

`Rights::from_bits` 会屏蔽未定义位；组合用 `|`，例如 `Rights::READ | Rights::WRITE`。权限只在句柄操作时检查，不改变底层文件节点自身的只读属性。

## 4. 默认句柄

| 句柄 | 对象 | 默认权限 | 说明 |
| :---: | :--- | :--- | :--- |
| 1 | 控制台 | `READ + WRITE` | 每个用户进程启动时自动安装 |
| 2 | IPC 通道端点 | `READ + WRITE` | 仅当内核通过 `spawn_ipc_demo` 创建并传入通道时安装 |

普通 `Spawn` 创建的子进程只有句柄 1。句柄表是进程私有的，`Close` 只影响当前进程。

## 5. 用户指针校验

内核不会直接信任用户传入的地址。`kernel/src/user.rs` 的 `is_valid_user_range` 要求 `[ptr, ptr + len)` 完整位于当前进程注册的某一个区间内：

- ELF 每个 `PT_LOAD` 段按页登记；
- 用户栈 `0x8010_0000..0x8010_4000` 单独登记；
- 区间不能跨越两个不连续区域；
- 指针加法溢出直接判为非法；
- `Open` 与 `Spawn` 的路径/名称还必须是合法 UTF-8。

`Wait` 的 `status_ptr` 额外要求 8 字节对齐；传 0 表示不写回。违反上述规则返回 `InvalidPointer`。

## 6. 错误码

| 值 | 名称 | 触发场景 |
| :---: | :--- | :--- |
| -1 | `InvalidSyscall` | `x8` 不是已知系统调用号 |
| -2 | `InvalidPointer` | 用户指针区间非法、溢出或未对齐 |
| -3 | `InvalidUtf8` | 路径、名称或控制台写入内容不是合法 UTF-8 |
| -4 | `PermissionDenied` | 句柄缺少所需权限，或对只读节点执行写操作 |
| -5 | `NotFound` | 路径/文件/PID 不存在 |
| -6 | `OutOfMemory` | 内核分配失败 |
| -7 | `InvalidHandle` | 句柄不存在或已被关闭 |
| -8 | `NotSupported` | ELF 格式不支持等 |
| -9 | `PeerClosed` | IPC 对端已关闭 |

## 7. 用户态封装

`user/liblaji/src/lib.rs` 把裸系统调用包装为安全接口：

| 封装 | 对应系统调用 | 说明 |
| :--- | :--- | :--- |
| `entry!(main)` | — | 生成 `_start`，调用 `main() -> i32` 后用返回值执行 `Exit` |
| `write_handle` / `read_handle` | `Write` / `Read` | 原始句柄读写 |
| `open_raw` / `close_handle` | `Open` / `Close` | 原始句柄管理 |
| `File::open` / `File::read` / `File::write` | `Open` / `Read` / `Write` | `Drop` 时自动 `Close` |
| `Channel::send` / `Channel::recv` | `Write` / `Read` | 包装固定 IPC 句柄 |
| `get_ticks` | `GetTicks` | 直接返回 `u64` |
| `spawn` / `wait` | `Spawn` / `Wait` | 子进程管理 |
| `uprint!` / `uprintln!` | `Write` | 通过控制台句柄 1 输出 |

用户程序需要使用 `#![no_std]`、`#![no_main]`，并依赖 `liblaji`；链接脚本由各程序的 `user.ld` 指定。

## 8. 新增系统调用

新增一个系统调用需要同步修改三处，缺一不可：

1. `crates/lajios-abi/src/lib.rs`：在 `SyscallId`、`TryFrom<u64>`（以及必要时 `SysError`）中加入新项。
2. `kernel/src/user.rs` 的 `handle_el0_sync`：增加分支，完成参数校验、权限检查与结果编码。
3. `user/liblaji/src/lib.rs`：增加 `svc #0` 封装，供用户程序调用。

由于内核、`liblaji` 与应用在同一个 Workspace 中一起构建，当前不承诺二进制级 ABI 稳定；升级时重新编译全部组件即可。

## 9. 兼容性说明

- 系统调用号一旦发布应尽量保持稳定；破坏性变更应同时更新 ABI、内核与所有用户程序。
- 结构体跨特权级传递时使用 `#[repr(C)]` 或固定宽度整数；当前 ABI 只传标量和指针，没有共享结构体。
- 用户态不能假设内核会保留未定义寄存器；跨系统调用需要保存的值应放在 callee-saved 寄存器或内存中。
