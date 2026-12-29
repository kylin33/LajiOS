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
mod board;

use core::panic::PanicInfo;

use hal_aarch64::{cpu, gic, timer};
use lajios_drivers::pl011;

#[unsafe(no_mangle)]
pub extern "C" fn rust_main(boot_dtb_pa: usize, boot_el: u64) -> ! {
    let board = board::current();
    console::init_early(board.uart_base);

    let dtb_pa = if lajios_drivers::dtb::read_total_size(boot_dtb_pa).is_some() {
        boot_dtb_pa
    } else {
        board.default_dtb_base
    };

    early_println!(
        "LajiOS AArch64 booted (board={}, boot_el=EL{}, dtb={:#x}).",
        board.name,
        boot_el,
        dtb_pa
    );

    trap::init();
    mm::init(dtb_pa);
    vfs::init();
    blk::init(dtb_pa);
    fs::init();
    task::init();
    smp::init_primary();
    gic::init(board.gic);
    pl011::init_rx_irq();
    let freq = timer::init();

    #[cfg(not(feature = "single-core"))]
    smp::boot_secondary_cores();
    #[cfg(feature = "single-core")]
    kprintln!("[SMP] Single-core mode enabled; secondary cores parked.");

    kprintln!("ARM Generic Timer initialized (freq={} Hz, timeslice=500ms)", freq);

    user::exec("init").expect("Failed to spawn PID 1 '/disk/init'");

    kprintln!("[BOOT] Enabling IRQs and entering scheduler...");
    cpu::enable_irq();
    task::yield_now();

    loop {
        crate::task::idle_wait();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln!("KERNEL PANIC: {}", info);
    loop {
        cpu::wait_for_interrupt();
    }
}