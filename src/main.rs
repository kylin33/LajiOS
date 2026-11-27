#![no_std]
#![no_main]

mod arch;
mod console;
mod pl011;
mod sync;
mod trap;

use core::arch::asm;
use core::panic::PanicInfo;

#[unsafe(no_mangle)]
pub extern "C" fn rust_main() -> ! {
    kprintln!("LajiOS AArch64 booted.");
    trap::init();

    kprintln!("Triggering software breakpoint (brk #42)...");
    unsafe {
        asm!("brk #42", options(nomem, nostack));
    }

    kprintln!("Resumed cleanly after BRK exception!");

    loop {
        arch::wait_for_event();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln!("KERNEL PANIC: {}", info);
    loop {
        arch::wait_for_event();
    }
}