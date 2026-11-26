#![no_std]
#![no_main]

use core::arch::global_asm;
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

global_asm!(
    r#"
    .section .text.boot
    .global _start
_start:
    // 仅保留 Core 0 启动，其余核心进入低功耗休眠
    mrs x0, mpidr_el1
    and x0, x0, #0xFF
    cbnz x0, .Lpark_core

    // 设置栈指针
    ldr x0, =_stack_top
    mov sp, x0

    // 清零 .bss 段
    ldr x0, =_bss_start
    ldr x1, =_bss_end
.Lclear_bss:
    cmp x0, x1
    b.ge .Ljump_rust
    str xzr, [x0], #8
    b .Lclear_bss

.Ljump_rust:
    bl rust_main

.Lpark_core:
    wfe
    b .Lpark_core
    "#
);

const PL011_BASE: usize = 0x0900_0000;

struct Pl011Uart {
    base: usize,
}

impl Pl011Uart {
    const fn new(base: usize) -> Self {
        Self { base }
    }

    fn write_byte(&self, byte: u8) {
        let dr = self.base as *mut u32;
        let fr = (self.base + 0x18) as *const u32;
        unsafe {
            // 等待发送 FIFO 非满 (TXFF = bit 5)
            while (fr.read_volatile() & (1 << 5)) != 0 {}
            dr.write_volatile(byte as u32);
        }
    }
}

impl Write for Pl011Uart {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
        Ok(())
    }
}

struct SpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    const fn new(data: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(data),
        }
    }

    fn lock<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        let result = unsafe { f(&mut *self.data.get()) };
        self.locked.store(false, Ordering::Release);
        result
    }
}

static UART: SpinLock<Pl011Uart> = SpinLock::new(Pl011Uart::new(PL011_BASE));

#[macro_export]
macro_rules! kprintln {
    ($($arg:tt)*) => {{
        UART.lock(|uart| {
            let _ = writeln!(uart, $($arg)*);
        });
    }};
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_main() -> ! {
    kprintln!("LajiOS AArch64 booted at EL1.");
    loop {
        unsafe { core::arch::asm!("wfe") };
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln!("KERNEL PANIC: {}", info);
    loop {
        unsafe { core::arch::asm!("wfe") };
    }
}