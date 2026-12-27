use core::fmt::{self, Write};
use hal_aarch64::sync::SpinLock;
use lajios_drivers::pl011::{self, PL011_BASE, Pl011Uart};

static UART: SpinLock<Pl011Uart> = SpinLock::new(Pl011Uart::new(PL011_BASE));

/// 开启 MMU 前设置早期串口基址（不使用 SpinLock）
pub fn init_early(uart_base: usize) {
    pl011::set_base(uart_base);
}

/// 开启 MMU 后同步带锁串口实例的基址
pub fn init_locked(uart_base: usize) {
    pl011::set_base(uart_base);
    UART.lock().set_base(uart_base);
}

/// MMU 开启前的无锁早期输出（仅主核启动阶段使用）
pub fn early_print_args(args: fmt::Arguments) {
    let mut uart = Pl011Uart::new(pl011::base());
    let _ = uart.write_fmt(args);
}

pub fn print_args(args: fmt::Arguments) {
    let mut uart = UART.lock();
    let _ = uart.write_fmt(args);
}

#[macro_export]
macro_rules! early_println {
    () => ($crate::console::early_print_args(format_args!("\n")));
    ($($arg:tt)*) => {
        $crate::console::early_print_args(format_args!("{}\n", format_args!($($arg)*)))
    };
}

#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => {
        $crate::console::print_args(format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! kprintln {
    () => ($crate::kprint!("\n"));
    ($($arg:tt)*) => {
        $crate::console::print_args(format_args!("{}\n", format_args!($($arg)*)))
    };
}