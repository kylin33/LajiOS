use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::arch::global_asm;
use core::sync::atomic::{AtomicU64, Ordering};

use hal_aarch64::cpu;
use hal_aarch64::mmu::{self, PhysAddr};
use hal_aarch64::sync::SpinLock;

use crate::cap::HandleTable;
use crate::kprintln;
use crate::mm;
use crate::mm::address_space::AddressSpace;
use crate::wait_queue::WaitQueue;

const KERNEL_STACK_SIZE: usize = 16 * 1024;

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
    x29: u64,
    x30: u64,
    sp: u64,
}

global_asm!(
    r#"
    .section .text
    .global switch_context
switch_context:
    stp x19, x20, [x0, #0]
    stp x21, x22, [x0, #16]
    stp x23, x24, [x0, #32]
    stp x25, x26, [x0, #48]
    stp x27, x28, [x0, #64]
    stp x29, x30, [x0, #80]
    mov x9, sp
    str x9, [x0, #96]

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
    mov x0, x19
    mov x1, x20
    bl rust_task_entry
    "#
);

unsafe extern "C" {
    fn switch_context(prev: *mut TaskContext, next: *const TaskContext);
    fn task_entry_trampoline();
}

#[derive(Copy, Clone)]
pub struct UserLaunchInfo {
    pub entry_va: usize,
    pub stack_top: usize,
    pub args_ptr: usize,
    pub args_len: usize,
}

pub struct UserProcessState {
    pub space: AddressSpace,
    pub handles: Arc<SpinLock<HandleTable>>,
    pub launch: UserLaunchInfo,
}

struct Task {
    id: u64,
    name: String,
    ctx: TaskContext,
    _stack: Option<Box<[u8]>>,
    user: Option<UserProcessState>,
}

impl Task {
    fn l0_pa(&self) -> PhysAddr {
        self.user
            .as_ref()
            .map(|u| u.space.l0_pa())
            .unwrap_or_else(mm::kernel_l0)
    }
}

struct Scheduler {
    current: Option<Box<Task>>,
    idle_task: Option<Box<Task>>,
    ready_queue: VecDeque<Box<Task>>,
    blocked_tasks: BTreeMap<u64, Box<Task>>,
    dead_tasks: Vec<Box<Task>>,
}

impl Scheduler {
    const fn new() -> Self {
        Self {
            current: None,
            idle_task: None,
            ready_queue: VecDeque::new(),
            blocked_tasks: BTreeMap::new(),
            dead_tasks: Vec::new(),
        }
    }

    fn take_next(&mut self) -> Box<Task> {
        self.ready_queue
            .pop_front()
            .or_else(|| self.idle_task.take())
            .expect("no runnable or idle task left")
    }
}

static NEXT_TID: AtomicU64 = AtomicU64::new(1);
static IDLE_WFI_COUNT: AtomicU64 = AtomicU64::new(0);
static SCHEDULER: SpinLock<Scheduler> = SpinLock::new(Scheduler::new());
static EXITED_PROCS: SpinLock<BTreeMap<u64, i64>> = SpinLock::new(BTreeMap::new());
static PROC_EXIT_WAITERS: WaitQueue = WaitQueue::new();

pub fn init() {
    let boot_task = Box::new(Task {
        id: 0,
        name: "idle".to_string(),
        ctx: TaskContext::default(),
        _stack: None,
        user: None,
    });
    SCHEDULER.lock().current = Some(boot_task);
    kprintln!("Task scheduler initialized (event-driven blocking, idle = #0).");
}

fn spawn_internal(
    name: &str,
    adapter: fn(usize),
    arg: usize,
    user: Option<UserProcessState>,
) -> u64 {
    let id = NEXT_TID.fetch_add(1, Ordering::Relaxed);
    let stack = vec![0u8; KERNEL_STACK_SIZE].into_boxed_slice();
    let stack_top = (stack.as_ptr() as usize + stack.len()) & !0xF;

    let mut ctx = TaskContext::default();
    ctx.x19 = adapter as usize as u64;
    ctx.x20 = arg as u64;
    ctx.x30 = task_entry_trampoline as *const () as usize as u64;
    ctx.sp = stack_top as u64;

    let task = Box::new(Task {
        id,
        name: name.to_string(),
        ctx,
        _stack: Some(stack),
        user,
    });

    SCHEDULER.lock().ready_queue.push_back(task);
    id
}

#[allow(dead_code)]
fn kernel_thread_adapter(entry_addr: usize) {
    let entry: fn() = unsafe { core::mem::transmute(entry_addr) };
    entry();
}

#[allow(dead_code)]
pub fn spawn(name: &str, entry: fn()) {
    let id = spawn_internal(name, kernel_thread_adapter, entry as usize, None);
    kprintln!("Spawned kernel task #{} ({})", id, name);
}

pub fn spawn_user(
    name: &str,
    space: AddressSpace,
    handles: HandleTable,
    launch: UserLaunchInfo,
) -> u64 {
    let entry_va = launch.entry_va;
    let state = UserProcessState {
        space,
        handles: Arc::new(SpinLock::new(handles)),
        launch,
    };
    let id = spawn_internal(name, crate::user::user_task_entry, entry_va, Some(state));
    kprintln!("[PROC] Spawned EL0 process #{} ({}) at {:#x}", id, name, entry_va);
    id
}

pub fn current_launch_info() -> Option<UserLaunchInfo> {
    SCHEDULER
        .lock()
        .current
        .as_ref()
        .and_then(|t| t.user.as_ref())
        .map(|u| u.launch)
}

pub fn current_id() -> u64 {
    SCHEDULER
        .lock()
        .current
        .as_ref()
        .map(|t| t.id)
        .unwrap_or(0)
}

pub fn current_handles() -> Option<Arc<SpinLock<HandleTable>>> {
    SCHEDULER
        .lock()
        .current
        .as_ref()
        .and_then(|t| t.user.as_ref())
        .map(|u| Arc::clone(&u.handles))
}

pub fn is_valid_user_range(ptr: usize, len: usize) -> bool {
    let Some(end) = ptr.checked_add(len) else {
        return false;
    };
    let sched = SCHEDULER.lock();
    let Some(user) = sched.current.as_ref().and_then(|t| t.user.as_ref()) else {
        return false;
    };
    user.space
        .user_ranges()
        .iter()
        .any(|&(start, stop)| ptr >= start && end <= stop)
}

/// 为当前运行中的用户进程执行匿名内存映射
pub fn mmap_current(pages: usize) -> Result<usize, lajios_abi::SysError> {
    let mut sched = SCHEDULER.lock();
    let user = sched
        .current
        .as_mut()
        .and_then(|t| t.user.as_mut())
        .ok_or(lajios_abi::SysError::PermissionDenied)?;
    user.space.map_anonymous(pages)
}

pub fn current_name() -> String {
    SCHEDULER
        .lock()
        .current
        .as_ref()
        .map(|t| t.name.clone())
        .unwrap_or_else(|| "<none>".to_string())
}

pub fn record_idle_wfi() {
    IDLE_WFI_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// 返回 (就绪任务数, 阻塞任务数, idle wfi 休眠次数)
pub fn stats() -> (usize, usize, u64) {
    let sched = SCHEDULER.lock();
    (
        sched.ready_queue.len(),
        sched.blocked_tasks.len(),
        IDLE_WFI_COUNT.load(Ordering::Relaxed),
    )
}

/// 将当前任务移入 blocked_tasks 并切到下一个就绪任务（或 idle）
/// 调用前必须已关闭本地 IRQ（由 WaitQueue::wait_until 保证）
pub fn block_current() {
    let (reap_list, prev_ctx, next_ctx, prev_l0, next_l0) = {
        let mut sched = SCHEDULER.lock();
        let reap: Vec<Box<Task>> = sched.dead_tasks.drain(..).collect();

        let prev = sched.current.take().expect("no current task to block");
        assert_ne!(prev.id, 0, "idle task must never block");

        let prev_id = prev.id;
        let prev_l0 = prev.l0_pa();
        sched.blocked_tasks.insert(prev_id, prev);
        // Box<Task> 在堆上的地址固定，即使 BTreeMap 后续调整节点也不会失效
        let prev_ctx = &mut sched.blocked_tasks.get_mut(&prev_id).unwrap().ctx as *mut TaskContext;

        let next = sched.take_next();
        let next_l0 = next.l0_pa();
        sched.current = Some(next);
        let next_ctx = &sched.current.as_ref().unwrap().ctx as *const TaskContext;

        (reap, prev_ctx, next_ctx, prev_l0, next_l0)
    };

    drop(reap_list);

    if next_l0 != prev_l0 {
        mmu::switch_ttbr0(next_l0);
    }
    unsafe {
        switch_context(prev_ctx, next_ctx);
    }
}

/// 将指定阻塞任务移回就绪队列
pub fn wake_task(tid: u64) {
    let mut sched = SCHEDULER.lock();
    if let Some(task) = sched.blocked_tasks.remove(&tid) {
        sched.ready_queue.push_back(task);
    }
}

pub fn schedule() {
    let saved_daif = cpu::disable_irq_save();

    let (reap_list, switch_info) = {
        let mut sched = SCHEDULER.lock();
        let reap: Vec<Box<Task>> = sched.dead_tasks.drain(..).collect();

        if sched.current.is_none() || sched.ready_queue.is_empty() {
            (reap, None)
        } else {
            let prev = sched.current.take().unwrap();
            let next = sched.ready_queue.pop_front().unwrap();

            let prev_l0 = prev.l0_pa();
            let next_l0 = next.l0_pa();

            let prev_ctx = if prev.id == 0 {
                sched.idle_task = Some(prev);
                &mut sched.idle_task.as_mut().unwrap().ctx as *mut TaskContext
            } else {
                sched.ready_queue.push_back(prev);
                &mut sched.ready_queue.back_mut().unwrap().ctx as *mut TaskContext
            };

            sched.current = Some(next);
            let next_ctx = &sched.current.as_ref().unwrap().ctx as *const TaskContext;

            (reap, Some((prev_ctx, next_ctx, prev_l0, next_l0)))
        }
    };

    drop(reap_list);

    if let Some((prev_ctx, next_ctx, prev_l0, next_l0)) = switch_info {
        if next_l0 != prev_l0 {
            mmu::switch_ttbr0(next_l0);
        }
        unsafe {
            switch_context(prev_ctx, next_ctx);
        }
    }

    cpu::restore_daif(saved_daif);
}

pub fn yield_now() {
    schedule();
}

pub fn wait_pid(pid: u64) -> Result<i64, lajios_abi::SysError> {
    PROC_EXIT_WAITERS.wait_until(|| {
        if let Some(code) = EXITED_PROCS.lock().remove(&pid) {
            return Some(Ok(code));
        }

        let alive = {
            let sched = SCHEDULER.lock();
            let in_cur = sched.current.as_ref().is_some_and(|t| t.id == pid);
            let in_ready = sched.ready_queue.iter().any(|t| t.id == pid);
            let in_blocked = sched.blocked_tasks.contains_key(&pid);
            in_cur || in_ready || in_blocked
        };

        if !alive {
            if let Some(code) = EXITED_PROCS.lock().remove(&pid) {
                return Some(Ok(code));
            }
            return Some(Err(lajios_abi::SysError::NotFound));
        }
        None
    })
}

#[unsafe(no_mangle)]
extern "C" fn rust_task_entry(adapter_addr: usize, arg: usize) -> ! {
    cpu::enable_irq();
    let adapter: fn(usize) = unsafe { core::mem::transmute(adapter_addr) };
    adapter(arg);
    exit_current(0);
}

pub fn exit_current(code: i64) -> ! {
    cpu::disable_irq_save();

    let exiting_user_pid = {
        let sched = SCHEDULER.lock();
        sched
            .current
            .as_ref()
            .and_then(|t| t.user.as_ref().map(|_| t.id))
    };

    if let Some(pid) = exiting_user_pid {
        EXITED_PROCS.lock().insert(pid, code);
        PROC_EXIT_WAITERS.wake_all();
    }

    let (old_ctx, next_ctx, next_l0) = {
        let mut sched = SCHEDULER.lock();
        let old = sched.current.take().expect("no current task to exit");
        let next = sched.take_next();
        let next_l0 = next.l0_pa();

        sched.dead_tasks.push(old);
        let old_ctx = &mut sched.dead_tasks.last_mut().unwrap().ctx as *mut TaskContext;

        sched.current = Some(next);
        let next_ctx = &sched.current.as_ref().unwrap().ctx as *const TaskContext;

        (old_ctx, next_ctx, next_l0)
    };

    mmu::switch_ttbr0(next_l0);
    unsafe {
        switch_context(old_ctx, next_ctx);
    }
    unreachable!("exited task should never be resumed");
}