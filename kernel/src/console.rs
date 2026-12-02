use core::fmt::{self, Write};
use hal_aarch64::sync::SpinLock;
use lajios_drivers::pl011::{PL011_BASE, Pl011Uart};

static UART: SpinLock<Pl011Uart> = SpinLock::new(Pl011Uart::new(PL011_BASE));

pub fn print_args(args: fmt::Arguments) {
    let mut uart = UART.lock();
    let _ = uart.write_fmt(args);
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