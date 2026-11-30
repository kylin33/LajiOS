#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod console;
mod gic;
mod mm;
mod pl011;
mod sync;
mod timer;
mod trap;

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;
use core::panic::PanicInfo;

fn test_heap() {
    let (free_before, blocks_before) = mm::heap::stats();
    kprintln!(
        "[HEAP] before: free={} bytes, blocks={}",
        free_before,
        blocks_before
    );

    {
        let b1 = Box::new(0x1122_3344_5566_7788u64);
        let b2 = Box::new(0xDEAD_BEEF_CAFE_BABEu64);
        let mut v = Vec::new();
        for i in 0..100u32 {
            v.push(i * i);
        }
        let s = format!("Heap works! b1={:#x}, v[99]={}", *b1, v[99]);
        kprintln!("[HEAP] {}", s);

        // 故意先释放夹在中间的 b1，制造一个独立空闲洞
        drop(b1);
        let (free_mid, blocks_mid) = mm::heap::stats();
        kprintln!(
            "[HEAP] mid (after dropping b1): free={} bytes, blocks={} (b2={:#x})",
            free_mid,
            blocks_mid,
            *b2
        );
    }

    // 离开作用域后所有对象自动 Drop，空闲块应完全合并回最初的 1 整块
    let (free_after, blocks_after) = mm::heap::stats();
    kprintln!(
        "[HEAP] after:  free={} bytes, blocks={}",
        free_after,
        blocks_after
    );
    assert_eq!(free_before, free_after);
    assert_eq!(blocks_after, 1);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_main() -> ! {
    kprintln!("LajiOS AArch64 booted.");
    trap::init();
    mm::init();
    test_heap();
    gic::init();
    timer::init();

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