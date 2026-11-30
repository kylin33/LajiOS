#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod console;
mod gic;
mod mm;
mod pl011;
mod sync;
mod task;
mod timer;
mod trap;

use core::panic::PanicInfo;

fn busy_delay() {
    for _ in 0..8_000_000 {
        core::hint::spin_loop();
    }
}

fn worker_a() {
    let mut count = 0u64;
    loop {
        count += 1;
        kprintln!("[Task A] tick={} iter={}", timer::ticks(), count);
        busy_delay();
    }
}

fn worker_b() {
    let mut count = 0u64;
    loop {
        count += 1;
        kprintln!("[Task B] tick={} iter={}", timer::ticks(), count);
        busy_delay();
    }
}

fn short_task_c() {
    for i in 1..=3 {
        kprintln!("[Task C] step {}/3 (yield)", i);
        task::yield_now();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_main() -> ! {
    kprintln!("LajiOS AArch64 booted.");
    trap::init();
    mm::init();
    task::init();

    task::spawn("worker-A", worker_a);
    task::spawn("worker-B", worker_b);
    task::spawn("short-C", short_task_c);

    gic::init();
    timer::init();

    arch::enable_irq();
    kprintln!("IRQs enabled. Starting preemptive multitasking...");

    // 0 号主线程充当 idle 线程
    loop {
        arch::wait_for_interrupt();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln!("KERNEL PANIC: {}", info);
    loop {
        arch::wait_for_interrupt();
    }
}