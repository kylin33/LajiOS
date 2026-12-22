#![no_std]
#![no_main]

extern crate alloc;

#[allow(dead_code)]
mod async_rt;
mod blk;
mod cap;
mod console;
mod elf;
mod fs;
mod ipc;
mod mm;
mod task;
mod trap;
mod user;
mod vfs;
mod wait_queue;
mod smp;

use core::panic::PanicInfo;

use hal_aarch64::{cpu, gic, timer};
use lajios_drivers::pl011;

#[unsafe(no_mangle)]
pub extern "C" fn rust_main() -> ! {
    kprintln!("LajiOS AArch64 booted.");
    trap::init();
    mm::init();
    vfs::init();
    blk::init();
    fs::init();
    task::init();
    smp::init_primary();
    gic::init();
    pl011::init_rx_irq();
    let freq = timer::init();
    smp::boot_secondary_cores();
    kprintln!("ARM Generic Timer initialized (freq={} Hz, timeslice=500ms)", freq);

    // 启动用户态 1 号进程 (PID 1 init)
    user::exec("init").expect("Failed to spawn PID 1 '/disk/init'");

    cpu::enable_irq();
    task::yield_now();

    // Core 0 空闲循环 (PID 0 idle)
    loop {
        task::record_idle_wfi();
        cpu::wait_for_interrupt();
        task::schedule();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln!("KERNEL PANIC: {}", info);
    loop {
        cpu::wait_for_interrupt();
    }
}