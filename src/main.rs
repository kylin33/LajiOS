#![no_std]
#![no_main]

mod arch;
mod console;
mod gic;
mod pl011;
mod sync;
mod timer;
mod trap;

use core::panic::PanicInfo;

#[unsafe(no_mangle)]
pub extern "C" fn rust_main() -> ! {
    kprintln!("LajiOS AArch64 booted.");
    trap::init();
    gic::init();
    timer::init();

    // 所有中断处理链就绪后，最后解除本地 IRQ 屏蔽
    arch::enable_irq();
    kprintln!("IRQs enabled. Waiting for timer ticks...");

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