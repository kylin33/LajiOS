#![no_std]

use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

pub use lajios_abi::{SysError, SyscallId};
use lajios_abi::decode_result;

/// 定义用户态程序入口，自动在返回后调用 SYS_EXIT
#[macro_export]
macro_rules! entry {
    ($main_fn:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text._start")]
        pub extern "C" fn _start() -> ! {
            let f: fn() -> i32 = $main_fn;
            let code = f();
            $crate::exit(code);
        }
    };
}

pub fn write(s: &str) -> Result<usize, SysError> {
    let raw: u64;
    unsafe {
        // 注意：不加 nomem，确保编译器在 svc 前把字符串缓冲区的写入刷到内存
        asm!(
            "svc #0",
            in("x8") SyscallId::Write as u64,
            inlateout("x0") s.as_ptr() as u64 => raw,
            in("x1") s.len() as u64,
            options(nostack)
        );
    }
    decode_result(raw)
}

pub fn get_ticks() -> u64 {
    let raw: u64;
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::GetTicks as u64,
            lateout("x0") raw,
            options(nomem, nostack)
        );
    }
    raw
}

pub fn exit(code: i32) -> ! {
    unsafe {
        asm!(
            "svc #0",
            in("x8") SyscallId::Exit as u64,
            in("x0") code as i64 as u64,
            options(noreturn, nostack)
        );
    }
}

struct UserConsole;

impl Write for UserConsole {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        write(s).map(|_| ()).map_err(|_| fmt::Error)
    }
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    let _ = UserConsole.write_fmt(args);
}

#[macro_export]
macro_rules! uprint {
    ($($arg:tt)*) => {
        $crate::_print(format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! uprintln {
    () => ($crate::uprint!("\n"));
    ($($arg:tt)*) => {
        $crate::_print(format_args!("{}\n", format_args!($($arg)*)))
    };
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    uprintln!("[EL0 PANIC] {}", info);
    exit(-1);
}