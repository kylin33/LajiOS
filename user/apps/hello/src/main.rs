#![no_std]
#![no_main]

use liblaji::{entry, get_ticks, uprintln};

entry!(main);

fn main() -> i32 {
    let ticks = get_ticks();
    uprintln!("[EL0 Rust ELF] Hello from independent Rust user app!");
    uprintln!("[EL0 Rust ELF] Current kernel ticks = {}", ticks);

    // 验证用户态栈变量、循环与格式化输出全部正常
    let sum: u64 = (1..=100).sum();
    uprintln!("[EL0 Rust ELF] 1 + 2 + ... + 100 = {}", sum);
    0
}