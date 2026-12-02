use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::arch::global_asm;
use core::sync::atomic::{AtomicU64, Ordering};

use hal_aarch64::{cpu, gic, timer};
use hal_aarch64::sync::SpinLock;
use hal_aarch64::mmu::*;
use hal_aarch64::trap::TrapFrame;

use crate::{kprint, kprintln};

const KERNEL_STACK_SIZE: usize = 16 * 1024; // 每个内核线程 16 KiB 独立栈

/// AArch64 被调用者保存寄存器上下文（总大小 13 * 8 = 104 字节）
#[repr(C)]
#[derive(Default)]
struct TaskContext {
    x19: u64,
    x20: u64,
    x21: u64,
    x22: u64,
    x23: u64,
    x24: u64,
    x25: u64,
    x26: u64,
    x27: u64,
    x28: u64,
    x29: u64, // fp
    x30: u64, // lr
    sp: u64,
}

global_asm!(
    r#"
    .section .text
    .global switch_context
switch_context:
    // 保存当前任务上下文到 x0 (prev)
    stp x19, x20, [x0, #0]
    stp x21, x22, [x0, #16]
    stp x23, x24, [x0, #32]
    stp x25, x26, [x0, #48]
    stp x27, x28, [x0, #64]
    stp x29, x30, [x0, #80]
    mov x9, sp
    str x9, [x0, #96]

    // 从 x1 (next) 恢复下一个任务上下文
    ldp x19, x20, [x1, #0]
    ldp x21, x22, [x1, #16]
    ldp x23, x24, [x1, #32]
    ldp x25, x26, [x1, #48]
    ldp x27, x28, [x1, #64]
    ldp x29, x30, [x1, #80]
    ldr x9, [x1, #96]
    mov sp, x9

    ret

    .global task_entry_trampoline
task_entry_trampoline:
    // 新任务首次被调度时，x19 中存放着 Rust 入口函数地址
    mov x0, x19
    bl rust_task_entry
    "#
);

unsafe extern "C" {
    fn switch_context(prev: *mut TaskContext, next: *const TaskContext);
    fn task_entry_trampoline();
}

struct Task {
    id: u64,
    name: &'static str,
    ctx: TaskContext,
    /// 启动线程 (Task 0) 复用 linker.ld 的启动栈，为 None；其余线程持有堆上独立栈
    _stack: Option<Box<[u8]>>,
}

struct Scheduler {
    current: Option<Box<Task>>,
    ready_queue: VecDeque<Box<Task>>,
    /// 延迟回收已退出任务的栈，避免释放当前正在使用的栈
    dead_tasks: Vec<Box<Task>>,
}

impl Scheduler {
    const fn new() -> Self {
        Self {
            current: None,
            ready_queue: VecDeque::new(),
            dead_tasks: Vec::new(),
        }
    }
}

static NEXT_TID: AtomicU64 = AtomicU64::new(1);
static SCHEDULER: SpinLock<Scheduler> = SpinLock::new(Scheduler::new());

/// 将当前启动执行流注册为 0 号主线程 (boot/idle)
pub fn init() {
    let boot_task = Box::new(Task {
        id: 0,
        name: "idle",
        ctx: TaskContext::default(),
        _stack: None,
    });
    SCHEDULER.lock().current = Some(boot_task);
    kprintln!("Task scheduler initialized (boot task = #0).");
}

/// 创建一个新的内核线程并加入就绪队列
pub fn spawn(name: &'static str, entry: fn()) {
    let id = NEXT_TID.fetch_add(1, Ordering::Relaxed);
    let stack = vec![0u8; KERNEL_STACK_SIZE].into_boxed_slice();
    // 栈向下增长，且 AArch64 强制要求 SP 16 字节对齐
    let stack_top = (stack.as_ptr() as usize + stack.len()) & !0xF;

    let mut ctx = TaskContext::default();
    ctx.x19 = entry as usize as u64;
    ctx.x30 = task_entry_trampoline as *const () as usize as u64;
    ctx.sp = stack_top as u64;

    let task = Box::new(Task {
        id,
        name,
        ctx,
        _stack: Some(stack),
    });

    SCHEDULER.lock().ready_queue.push_back(task);
    kprintln!("Spawned kernel task #{} ({})", id, name);
}

/// 触发一次轮转调度（可由时钟中断抢占调用，也可由任务主动 yield 调用）
pub fn schedule() {
    // 整个上下文切换过程必须屏蔽本地 IRQ
    let saved_daif = cpu::disable_irq_save();

    let switch_pair = {
        let mut sched = SCHEDULER.lock();
        // 安全回收之前已退出任务的栈内存
        sched.dead_tasks.clear();

        if sched.current.is_none() || sched.ready_queue.is_empty() {
            None
        } else {
            let prev = sched.current.take().unwrap();
            let next = sched.ready_queue.pop_front().unwrap();

            sched.ready_queue.push_back(prev);
            let prev_ctx = &mut sched.ready_queue.back_mut().unwrap().ctx as *mut TaskContext;

            sched.current = Some(next);
            let next_ctx = &sched.current.as_ref().unwrap().ctx as *const TaskContext;

            Some((prev_ctx, next_ctx))
        }
    }; // 此处释放 SCHEDULER 锁，避免持锁切换导致死锁

    if let Some((prev_ctx, next_ctx)) = switch_pair {
        unsafe {
            switch_context(prev_ctx, next_ctx);
        }
    }

    cpu::restore_daif(saved_daif);
}

/// 任务主动让出 CPU
pub fn yield_now() {
    schedule();
}

#[unsafe(no_mangle)]
extern "C" fn rust_task_entry(entry_addr: usize) -> ! {
    // 首次进入新任务时主动开启 IRQ，确保能被时钟抢占
    cpu::enable_irq();

    let entry: fn() = unsafe { core::mem::transmute(entry_addr) };
    entry();

    exit_current();
}

/// 当前任务执行完毕，移入延迟回收队列并永久切出
fn exit_current() -> ! {
    cpu::disable_irq_save();

    let (old_ctx, next_ctx) = {
        let mut sched = SCHEDULER.lock();
        let old = sched.current.take().expect("no current task to exit");
        kprintln!("[TASK] #{} ({}) exited.", old.id, old.name);

        let next = sched
            .ready_queue
            .pop_front()
            .expect("no runnable task left (idle task missing)");

        sched.dead_tasks.push(old);
        let old_ctx = &mut sched.dead_tasks.last_mut().unwrap().ctx as *mut TaskContext;

        sched.current = Some(next);
        let next_ctx = &sched.current.as_ref().unwrap().ctx as *const TaskContext;

        (old_ctx, next_ctx)
    };

    unsafe {
        switch_context(old_ctx, next_ctx);
    }
    unreachable!("exited task should never be resumed");
}