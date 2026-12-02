use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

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

pub fn init() -> u64 {
    let freq = read_cntfrq();
    let interval = freq / 2; // 500ms
    TIMER_INTERVAL.store(interval, Ordering::Relaxed);
    set_next_tick(interval);
    unsafe {
        asm!("msr cntp_ctl_el0, {}", in(reg) 1u64, options(nomem, nostack));
    }
    freq
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

pub fn handle_irq() {
    let interval = TIMER_INTERVAL.load(Ordering::Relaxed);
    set_next_tick(interval);
    TICKS.fetch_add(1, Ordering::Relaxed);
}