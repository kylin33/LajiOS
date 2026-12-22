use alloc::boxed::Box;
use alloc::vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use hal_aarch64::cpu;
use hal_aarch64::gic;
use hal_aarch64::mmu::{self, PhysAddr};
use hal_aarch64::psci::{self, SecondaryBootInfo};
use hal_aarch64::timer;

use crate::{kprintln, mm};

pub const MAX_CPUS: usize = 4;
const SECONDARY_STACK_SIZE: usize = 16 * 1024;

#[repr(align(64))]
pub struct PerCpu {
    pub cpu_id: usize,
    pub online: AtomicBool,
    pub timer_irqs: AtomicU64,
    pub sgi_irqs: AtomicU64,
    pub ctx_switches: AtomicU64,
}

impl PerCpu {
    const fn new(cpu_id: usize) -> Self {
        Self {
            cpu_id,
            online: AtomicBool::new(false),
            timer_irqs: AtomicU64::new(0),
            sgi_irqs: AtomicU64::new(0),
            ctx_switches: AtomicU64::new(0),
        }
    }
}

static PER_CPU: [PerCpu; MAX_CPUS] = [
    PerCpu::new(0),
    PerCpu::new(1),
    PerCpu::new(2),
    PerCpu::new(3),
];

/// 主核初始化自身的 PerCpu 并绑定 TPIDR_EL1
pub fn init_primary() {
    PER_CPU[0].online.store(true, Ordering::Release);
    cpu::set_tpidr_el1(&PER_CPU[0] as *const PerCpu as usize);
}

/// 读取当前核的 PerCpu 引用（通过 TPIDR_EL1 零开销获取）
#[inline]
pub fn current_cpu() -> &'static PerCpu {
    let ptr = cpu::get_tpidr_el1() as *const PerCpu;
    if ptr.is_null() {
        &PER_CPU[cpu::cpu_id().min(MAX_CPUS - 1)]
    } else {
        unsafe { &*ptr }
    }
}

/// 由 Core 0 依次通过 PSCI 唤醒 Core 1..MAX_CPUS
pub fn boot_secondary_cores() {
    let l0_pa = mm::kernel_l0().as_usize() as u64;
    let entry_pa = psci::secondary_entry_pa();

    for id in 1..MAX_CPUS {
        // 为该从核分配永久内核栈，并在堆上构造启动信息（故意 leak 保持物理地址有效）
        let stack = vec![0u8; SECONDARY_STACK_SIZE].into_boxed_slice();
        let stack_top = (stack.as_ptr() as usize + stack.len()) & !0xF;
        let _ = Box::leak(stack);

        let info = Box::leak(Box::new(SecondaryBootInfo {
            cpu_id: id as u64,
            stack_top: stack_top as u64,
            l0_pa,
            entry: secondary_rust_entry as *const () as usize as u64,
        }));

        let info_pa = info as *const SecondaryBootInfo as usize;
        // 清理 D-Cache 到 PoC，确保 MMU 关闭的从核能读到真实数据
        cpu::clean_dcache_range(info_pa, core::mem::size_of::<SecondaryBootInfo>());

        match psci::cpu_on(id, entry_pa, info_pa) {
            Ok(()) => {
                // 等待该从核完成 MMU/GIC 初始化并置位 online
                while !PER_CPU[id].online.load(Ordering::Acquire) {
                    core::hint::spin_loop();
                }
            }
            Err(code) => {
                kprintln!("[SMP] Core {} not available (PSCI ret={})", id, code);
                break;
            }
        }
    }

    let online_cnt = PER_CPU
        .iter()
        .filter(|c| c.online.load(Ordering::Acquire))
        .count();
    kprintln!("[SMP] {} CPU core(s) online. Testing cross-core SGI...", online_cnt);
    send_ipi_all_others();
}

/// 从核 Rust 入口：此时 MMU 尚未开启，严禁在 mmu::enable 前使用任何 SpinLock / kprintln!
extern "C" fn secondary_rust_entry(info: *const SecondaryBootInfo) -> ! {
    let (cpu_id, l0_pa) = unsafe { ((*info).cpu_id as usize, PhysAddr::new((*info).l0_pa as usize)) };

    // 1. 立即开启 MMU（共享内核 L0 页表），此后才可安全使用缓存与原子锁
    mmu::enable(l0_pa);

    // 2. 安装本核异常向量表、绑定 TPIDR_EL1、初始化本核 GICR 与私有定时器
    hal_aarch64::trap::init();
    cpu::set_tpidr_el1(&PER_CPU[cpu_id] as *const PerCpu as usize);
    gic::init_cpu(cpu_id);
    timer::init_secondary();

    kprintln!("[SMP] Core {} booted (MMU + GICR + Timer ready).", cpu_id);
    crate::task::init_secondary(cpu_id);
    PER_CPU[cpu_id].online.store(true, Ordering::Release);

    // 3. 开启中断并进入低功耗 WFI 休眠，等待时钟或核间中断
    cpu::enable_irq();
    loop {
        crate::task::record_idle_wfi();
        cpu::wait_for_interrupt();
        crate::task::schedule();
    }
}

/// 向除当前核以外的所有在线核心发送 SGI 核间中断
pub fn send_ipi_all_others() {
    let me = cpu::cpu_id();
    for c in &PER_CPU {
        if c.cpu_id != me && c.online.load(Ordering::Acquire) {
            gic::send_sgi(c.cpu_id, gic::SGI_IPI_ID);
        }
    }
}

/// 返回各核运行统计：(cpu_id, online, timer_irqs, sgi_irqs, ctx_switches)
pub fn stats() -> [(usize, bool, u64, u64, u64); MAX_CPUS] {
    core::array::from_fn(|i| {
        let c = &PER_CPU[i];
        (
            c.cpu_id,
            c.online.load(Ordering::Acquire),
            c.timer_irqs.load(Ordering::Relaxed),
            c.sgi_irqs.load(Ordering::Relaxed),
            c.ctx_switches.load(Ordering::Relaxed),
        )
    })
} 