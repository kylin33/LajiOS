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

/// 从核启动本核私有 Generic Timer（与主核同频率、500ms 周期）
pub fn init_secondary() {
    let freq: u64;
    unsafe { asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack)) };
    let interval = freq / 2; // 500ms，与主核保持一致
    unsafe {
        asm!(
            "msr cntp_tval_el0, {ival}",
            "msr cntp_ctl_el0, {ctl}",
            "isb",
            ival = in(reg) interval,
            ctl = in(reg) 1u64,
            options(nomem, nostack)
        );
    }
}

/// 从核重载本核定时器（不递增全局 TICKS）
pub fn reload_secondary() {
    let freq: u64;
    unsafe { asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack)) };
    let interval = freq / 2;
    unsafe {
        asm!(
            "msr cntp_tval_el0, {ival}",
            ival = in(reg) interval,
            options(nomem, nostack)
        );
    }
}

pub fn uptime_ms() -> u64 {
    let cnt: u64;
    let freq: u64;
    unsafe {
        asm!("mrs {}, cntpct_el0", out(reg) cnt, options(nomem, nostack));
        asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack));
    }
    if freq == 0 { 0 } else { cnt / (freq / 1000) }
}