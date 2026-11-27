#![no_std]
#![no_main]

mod arch;
mod console;
mod pl011;
mod sync;

use core::panic::PanicInfo;
use sync::SpinLock;

static TEST_LOCK: SpinLock<u32> = SpinLock::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn rust_main() -> ! {
    // 先把初始 DAIF 的 IRQ 位清零（模拟开中断状态），方便观察锁的效果
    arch::restore_daif(0);
    kprintln!("LajiOS AArch64 booted.");
    kprintln!("DAIF before lock: {:#x}", arch::read_daif());

    {
        let mut guard = TEST_LOCK.lock();
        *guard += 1;
        // 此时 bit 7 (0x80) 应该被置 1
        kprintln!("DAIF inside lock: {:#x}, val={}", arch::read_daif(), *guard);
    }

    // 离开作用域自动 Drop，DAIF 应恢复为 0x0
    kprintln!("DAIF after lock:  {:#x}", arch::read_daif());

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