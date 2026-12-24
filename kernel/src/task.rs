use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::arch::global_asm;
use core::sync::atomic::{AtomicU64, Ordering};

use hal_aarch64::cpu;
use hal_aarch64::gic;
use hal_aarch64::mmu::{self, PhysAddr};
use hal_aarch64::sync::SpinLock;

use crate::cap::HandleTable;
use crate::kprintln;
use crate::mm;
use crate::mm::address_space::AddressSpace;
use crate::smp::{self, MAX_CPUS};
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
    pub cwd: String,
}

struct Task {
    id: u64,
    name: String,
    is_idle: bool,
    wake_pending: bool,
    ctx: TaskContext,
    _stack: Option<Box<[u8]>>,
    user: Option<UserProcessState>,
}

impl Task {
    fn new_idle(cpu_id: usize) -> Box<Self> {
        Box::new(Self {
            id: 0,
            name: alloc::format!("idle/{}", cpu_id),
            is_idle: true,
            wake_pending: false,
            ctx: TaskContext::default(),
            _stack: None,
            user: None,
        })
    }

    fn l0_pa(&self) -> PhysAddr {
        self.user
            .as_ref()
            .map(|u| u.space.l0_pa())
            .unwrap_or_else(mm::kernel_l0)
    }
}

struct Scheduler {
    currents: [Option<Box<Task>>; MAX_CPUS],
    idle_tasks: [Option<Box<Task>>; MAX_CPUS],
    ready_queue: VecDeque<Box<Task>>,
    blocked_tasks: BTreeMap<u64, Box<Task>>,
    dead_tasks: Vec<Box<Task>>,
}

impl Scheduler {
    const fn new() -> Self {
        Self {
            currents: [const { None }; MAX_CPUS],
            idle_tasks: [const { None }; MAX_CPUS],
            ready_queue: VecDeque::new(),
            blocked_tasks: BTreeMap::new(),
            dead_tasks: Vec::new(),
        }
    }

    fn take_next(&mut self, cpu_id: usize) -> Box<Task> {
        self.ready_queue
            .pop_front()
            .or_else(|| self.idle_tasks[cpu_id].take())
            .expect("no runnable or idle task left")
    }

    /// 查找一个当前正处于 idle 休眠的其他在线核心
    fn find_idle_other_cpu(&self, me: usize) -> Option<usize> {
        for c in 0..MAX_CPUS {
            if c != me && self.currents[c].as_ref().is_some_and(|t| t.is_idle) {
                return Some(c);
            }
        }
        None
    }
}

static NEXT_TID: AtomicU64 = AtomicU64::new(1);
static IDLE_WFI_COUNT: AtomicU64 = AtomicU64::new(0);
static SCHEDULER: SpinLock<Scheduler> = SpinLock::new(Scheduler::new());
static EXITED_PROCS: SpinLock<BTreeMap<u64, i64>> = SpinLock::new(BTreeMap::new());
static PROC_EXIT_WAITERS: WaitQueue = WaitQueue::new();

#[inline]
fn cur_cpu() -> usize {
    cpu::cpu_id().min(MAX_CPUS - 1)
}

pub fn init() {
    SCHEDULER.lock().currents[0] = Some(Task::new_idle(0));
    kprintln!("Task scheduler initialized (SMP multi-core, event-driven blocking).");
}

/// 从核上线后初始化本核的 idle 任务槽位
pub fn init_secondary(cpu_id: usize) {
    SCHEDULER.lock().currents[cpu_id] = Some(Task::new_idle(cpu_id));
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
        is_idle: false,
        wake_pending: false,
        ctx,
        _stack: Some(stack),
        user,
    });

    let target_cpu = {
        let mut sched = SCHEDULER.lock();
        sched.ready_queue.push_back(task);
        sched.find_idle_other_cpu(cur_cpu())
    };
    if let Some(c) = target_cpu {
        gic::send_sgi(c, gic::SGI_IPI_ID);
    }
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
    cwd: String,
) -> u64 {
    let entry_va = launch.entry_va;
    let state = UserProcessState {
        space,
        handles: Arc::new(SpinLock::new(handles)),
        launch,
        cwd,
    };
    let id = spawn_internal(name, crate::user::user_task_entry, entry_va, Some(state));
    // kprintln!("[PROC] Spawned EL0 process #{} ({}) at {:#x}", id, name, entry_va);
    id
}

pub fn current_launch_info() -> Option<UserLaunchInfo> {
    let c = cur_cpu();
    SCHEDULER
        .lock()
        .currents[c]
        .as_ref()
        .and_then(|t| t.user.as_ref())
        .map(|u| u.launch)
}

pub fn current_id() -> u64 {
    let c = cur_cpu();
    SCHEDULER
        .lock()
        .currents[c]
        .as_ref()
        .map(|t| t.id)
        .unwrap_or(0)
}

pub fn current_handles() -> Option<Arc<SpinLock<HandleTable>>> {
    let c = cur_cpu();
    SCHEDULER
        .lock()
        .currents[c]
        .as_ref()
        .and_then(|t| t.user.as_ref())
        .map(|u| Arc::clone(&u.handles))
}

/// 校验用户态缓冲区权限并按需映射 lazy 页
pub fn ensure_user_range(ptr: usize, len: usize, need_write: bool) -> bool {
    let c = cur_cpu();
    let mut sched = SCHEDULER.lock();
    let Some(user) = sched.currents[c].as_mut().and_then(|t| t.user.as_mut()) else {
        return false;
    };
    user.space.ensure_user_range(ptr, len, need_write)
}

pub fn munmap_current(addr: usize, len: usize) -> Result<(), lajios_abi::SysError> {
    let c = cur_cpu();
    let mut sched = SCHEDULER.lock();
    let user = sched.currents[c]
        .as_mut()
        .and_then(|t| t.user.as_mut())
        .ok_or(lajios_abi::SysError::PermissionDenied)?;
    user.space.munmap(addr, len)
}

pub fn mprotect_current(
    addr: usize,
    len: usize,
    prot: lajios_abi::ProtFlags,
) -> Result<(), lajios_abi::SysError> {
    let c = cur_cpu();
    let mut sched = SCHEDULER.lock();
    let user = sched.currents[c]
        .as_mut()
        .and_then(|t| t.user.as_mut())
        .ok_or(lajios_abi::SysError::PermissionDenied)?;
    user.space.mprotect(addr, len, prot)
}

pub fn handle_user_page_fault(far: usize, is_write: bool, is_exec: bool) -> bool {
    let c = cur_cpu();
    let mut sched = SCHEDULER.lock();
    let Some(user) = sched.currents[c].as_mut().and_then(|t| t.user.as_mut()) else {
        return false;
    };
    user.space.handle_page_fault(far, is_write, is_exec)
}

pub fn mmap_current(pages: usize) -> Result<usize, lajios_abi::SysError> {
    let c = cur_cpu();
    let mut sched = SCHEDULER.lock();
    let user = sched.currents[c]
        .as_mut()
        .and_then(|t| t.user.as_mut())
        .ok_or(lajios_abi::SysError::PermissionDenied)?;
    user.space.map_anonymous(pages)
}

pub fn current_name() -> String {
    let c = cur_cpu();
    SCHEDULER
        .lock()
        .currents[c]
        .as_ref()
        .map(|t| t.name.clone())
        .unwrap_or_else(|| "<none>".to_string())
}

pub fn clear_wake_pending() {
    let c = cur_cpu();
    if let Some(t) = SCHEDULER.lock().currents[c].as_mut() {
        t.wake_pending = false;
    }
}

pub fn record_idle_wfi() {
    IDLE_WFI_COUNT.fetch_add(1, Ordering::Relaxed);
}

pub fn stats() -> (usize, usize, u64) {
    let sched = SCHEDULER.lock();
    (
        sched.ready_queue.len(),
        sched.blocked_tasks.len(),
        IDLE_WFI_COUNT.load(Ordering::Relaxed),
    )
}

/// 上下文切换返回后统一收尾：在持有 SCHEDULER 锁期间摘取 dead_tasks，释放锁后再安全 drop
fn finish_switch() {
    let reap: Vec<Box<Task>> = unsafe {
        let sched = SCHEDULER.get_mut_unchecked();
        sched.dead_tasks.drain(..).collect()
    };
    unsafe {
        SCHEDULER.unlock_raw();
    }
    drop(reap);
}

/// 将当前任务移入 blocked_tasks 并切到下一个就绪任务（或本核 idle）
/// 调用前已由 WaitQueue::wait_until 关中断
pub fn block_current() {
    let saved_daif = cpu::disable_irq_save();
    let c = cur_cpu();

    let (prev_ctx, next_ctx, prev_l0, next_l0) = unsafe {
        let sched = SCHEDULER.lock_raw_no_irq();

        // 若在入队后已被其他核唤醒，放弃休眠直接返回重新检查条件
        if let Some(cur) = sched.currents[c].as_mut() {
            if cur.wake_pending {
                cur.wake_pending = false;
                SCHEDULER.unlock_raw();
                cpu::restore_daif(saved_daif);
                return;
            }
        }

        let prev = sched.currents[c].take().expect("no current task to block");
        assert!(!prev.is_idle, "idle task must never block");

        let prev_id = prev.id;
        let prev_l0 = prev.l0_pa();
        sched.blocked_tasks.insert(prev_id, prev);
        let prev_ctx = &mut sched.blocked_tasks.get_mut(&prev_id).unwrap().ctx as *mut TaskContext;

        let next = sched.take_next(c);
        let next_l0 = next.l0_pa();
        sched.currents[c] = Some(next);
        let next_ctx = &sched.currents[c].as_ref().unwrap().ctx as *const TaskContext;

        (prev_ctx, next_ctx, prev_l0, next_l0)
    };

    smp::current_cpu().ctx_switches.fetch_add(1, Ordering::Relaxed);
    if next_l0 != prev_l0 {
        mmu::switch_ttbr0(next_l0);
    }
    unsafe {
        switch_context(prev_ctx, next_ctx);
    }
    finish_switch();
    cpu::restore_daif(saved_daif);
}

/// 将指定阻塞任务移回就绪队列；若仍在某核运行中则置位 wake_pending 防丢唤醒
pub fn wake_task(tid: u64) {
    let target_cpu = {
        let mut sched = SCHEDULER.lock();
        if let Some(mut task) = sched.blocked_tasks.remove(&tid) {
            task.wake_pending = false;
            sched.ready_queue.push_back(task);
            sched.find_idle_other_cpu(cur_cpu())
        } else {
            for slot in sched.currents.iter_mut() {
                if let Some(t) = slot.as_mut() {
                    if t.id == tid {
                        t.wake_pending = true;
                        break;
                    }
                }
            }
            None
        }
    };

    if let Some(c) = target_cpu {
        gic::send_sgi(c, gic::SGI_IPI_ID);
    }
}

pub fn schedule() {
    let saved_daif = cpu::disable_irq_save();
    let c = cur_cpu();

    let switch_info = unsafe {
        let sched = SCHEDULER.lock_raw_no_irq();

        if sched.currents[c].is_none() || sched.ready_queue.is_empty() {
            let reap: Vec<Box<Task>> = sched.dead_tasks.drain(..).collect();
            SCHEDULER.unlock_raw();
            drop(reap);
            None
        } else {
            let prev = sched.currents[c].take().unwrap();
            let next = sched.ready_queue.pop_front().unwrap();

            let prev_l0 = prev.l0_pa();
            let next_l0 = next.l0_pa();

            let prev_ctx = if prev.is_idle {
                sched.idle_tasks[c] = Some(prev);
                &mut sched.idle_tasks[c].as_mut().unwrap().ctx as *mut TaskContext
            } else {
                sched.ready_queue.push_back(prev);
                &mut sched.ready_queue.back_mut().unwrap().ctx as *mut TaskContext
            };

            sched.currents[c] = Some(next);
            let next_ctx = &sched.currents[c].as_ref().unwrap().ctx as *const TaskContext;

            Some((prev_ctx, next_ctx, prev_l0, next_l0))
        }
    };

    if let Some((prev_ctx, next_ctx, prev_l0, next_l0)) = switch_info {
        smp::current_cpu().ctx_switches.fetch_add(1, Ordering::Relaxed);
        if next_l0 != prev_l0 {
            mmu::switch_ttbr0(next_l0);
        }
        unsafe {
            switch_context(prev_ctx, next_ctx);
        }
        finish_switch();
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
            let in_cur = sched
                .currents
                .iter()
                .any(|slot| slot.as_ref().is_some_and(|t| t.id == pid));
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
    // 刚从 switch_context 切入新任务：必须先完成锁交接再开中断
    finish_switch();
    cpu::enable_irq();
    let adapter: fn(usize) = unsafe { core::mem::transmute(adapter_addr) };
    adapter(arg);
    exit_current(0);
}

pub fn exit_current(code: i64) -> ! {
    cpu::disable_irq_save();
    let c = cur_cpu();

    let exiting_user_pid = {
        let sched = SCHEDULER.lock();
        sched.currents[c]
            .as_ref()
            .and_then(|t| t.user.as_ref().map(|_| t.id))
    };

    if let Some(pid) = exiting_user_pid {
        EXITED_PROCS.lock().insert(pid, code);
        PROC_EXIT_WAITERS.wake_all();
    }

    let (old_ctx, next_ctx, next_l0) = unsafe {
        let sched = SCHEDULER.lock_raw_no_irq();
        let old = sched.currents[c].take().expect("no current task to exit");
        let next = sched.take_next(c);
        let next_l0 = next.l0_pa();

        sched.dead_tasks.push(old);
        let old_ctx = &mut sched.dead_tasks.last_mut().unwrap().ctx as *mut TaskContext;

        sched.currents[c] = Some(next);
        let next_ctx = &sched.currents[c].as_ref().unwrap().ctx as *const TaskContext;

        (old_ctx, next_ctx, next_l0)
    };

    smp::current_cpu().ctx_switches.fetch_add(1, Ordering::Relaxed);
    mmu::switch_ttbr0(next_l0);
    unsafe {
        switch_context(old_ctx, next_ctx);
    }
    unreachable!("exited task should never be resumed");
}

pub fn idle_wait() {
    let saved_daif = cpu::disable_irq_save();
    let has_work = !SCHEDULER.lock().ready_queue.is_empty();
    if !has_work {
        record_idle_wfi();
        cpu::wait_for_interrupt();
    }
    cpu::restore_daif(saved_daif);
    schedule();
}

pub fn current_cwd() -> String {
    let c = cur_cpu();
    SCHEDULER.lock().currents[c]
        .as_ref()
        .and_then(|t| t.user.as_ref())
        .map(|u| u.cwd.clone())
        .unwrap_or_else(|| "/".to_string())
}

pub fn set_current_cwd(new_cwd: String) -> Result<(), lajios_abi::SysError> {
    let c = cur_cpu();
    let mut sched = SCHEDULER.lock();
    let user = sched.currents[c]
        .as_mut()
        .and_then(|t| t.user.as_mut())
        .ok_or(lajios_abi::SysError::PermissionDenied)?;
    user.cwd = new_cwd;
    Ok(())
}