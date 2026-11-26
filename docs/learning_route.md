阶段,OS 核心目标,对应的 Rust 深度实战点,阶段验收标准
1. 异常与同步基石,模块化分层、VBAR_EL1 异常向量表、TrapFrame 上下文保存/恢复、同步异常解码 (ESR_EL1/ELR_EL1),"RAII 锁守卫 (SpinLockGuard<'a, T> + Deref/Drop)、关中断防死锁、#[repr(C)] 汇编交互",故意执行 brk #0 或非法内存访问，内核能捕获并精准打印异常原因与出错 PC 地址
2. 内存与 MMU,解析 QEMU 传入的 DTB 设备树、物理页帧分配器、AArch64 4 级页表、开启 MMU 与 Cache、内核堆分配器,Newtype 模式（PhysAddr/VirtAddr 编译期防混用）、Typestate、NonNull/MaybeUninit/GlobalAlloc,开启 MMU 后内核正常运行，alloc::vec::Vec 与 Box 可用，分配器纯算法层通过宿主机 cargo miri test
3. 中断与时钟,GICv3 中断控制器驱动、ARM Generic Timer 周期中断、PL011 UART 接收中断,Trait 驱动抽象、安全 MMIO 寄存器封装（Volatile 读写与位域）、中断上下文与 Send/Sync 边界,终端每秒定时打印 Tick，敲击键盘能触发 UART RX 中断并回显
4. 并发与任务,内核线程上下文切换 (x19-x30/sp)、时间片抢占调度；内核态异步 I/O 执行器,Pin<&mut T>、Future、Waker、Context 手写无栈协程调度器、无锁环形缓冲区 (SPSC RingBuffer),两个内核线程交替抢占运行，同时用 async/await 异步消费串口输入流
5. 用户态与外设,eret 降权到 EL0、ELF64 解析加载、svc 系统调用分发、VirtIO-blk 块设备驱动,跨特权级安全边界封装（校验用户态指针与切片）、Result 错误传播、零拷贝 DMA 缓冲区生命周期管理,成功从磁盘镜像加载并运行一个独立的 EL0 用户态程序，通过系统调用打印输出