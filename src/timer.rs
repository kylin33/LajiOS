use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::kprintln;

static TICKS: AtomicU64 = AtomicU64::new(0);
static TIMER_INTERVAL: AtomicU64 = AtomicU64::new(0);

fn read_cntfrq() -> u64 {
    let freq: u64;
    unsafe { asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack)) };
    freq
}

fn set_next_tick(interval: u64) {
    unsafe {
        asm!("msr cntp_tval_el0, {}", in(reg) interval, options(nomem, nostack));
    }
}

pub fn init() {
    let freq = read_cntfrq();
    TIMER_INTERVAL.store(freq, Ordering::Relaxed);
    set_next_tick(freq);

    unsafe {
        // CNTP_CTL_EL0: bit 0 = ENABLE (1), bit 1 = IMASK (0, 不屏蔽)
        asm!("msr cntp_ctl_el0, {}", in(reg) 1u64, options(nomem, nostack));
    }

    kprintln!("ARM Generic Timer initialized (freq={} Hz, interval=1s)", freq);
}

pub fn handle_irq() {
    // 立刻重装载倒计时，自动清除硬件中断挂起状态
    let interval = TIMER_INTERVAL.load(Ordering::Relaxed);
    set_next_tick(interval);

    let tick = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    kprintln!("[IRQ] Timer tick #{}", tick);
}