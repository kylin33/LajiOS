#![no_std]
#![no_main]

extern crate alloc;

mod async_rt;
mod console;
mod elf;
mod mm;
mod task;
mod trap;
mod user;
mod cap;
mod vfs;
mod ipc;
mod blk;
mod fs;

use alloc::string::String;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU64, Ordering};

use hal_aarch64::{cpu, gic, timer};
use lajios_drivers::pl011;

static BG_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 5A 后台有栈线程：静默计数，验证抢占调度与异步 Shell 并存
fn background_worker() {
    loop {
        BG_COUNTER.fetch_add(1, Ordering::Relaxed);
        task::yield_now();
    }
}

/// 5B 异步协程：基于 UART RX 中断的极简内核 Shell
async fn shell_task() {
    kprintln!("\nWelcome to LajiOS Async Shell! Type 'help' for commands.");
    let mut line = String::new();
    kprint!("lajios> ");

    loop {
        let byte = pl011::read_byte().await;
        match byte {
            b'\r' | b'\n' => {
                kprintln!();
                let cmd = line.trim();
                match cmd {
                    "" => {}
                    "help" => kprintln!(
                        "Commands: help, ticks, heap, frames, ls, bg, exec <name>, user, fault, ipc"
                    ),
                    cmd if cmd.starts_with("exec ") => {
                        let name = cmd["exec ".len()..].trim();
                        if !name.is_empty() {
                            user::exec(name);
                        }
                    }
                    "user" => user::spawn_hello_demo(),
                    "fault" => user::spawn_fault_demo(),
                    "ipc" => user::spawn_ipc_demo(),
                    "ls" => {
                        for (path, size) in vfs::list_files() {
                            kprintln!("  {} ({} bytes)", path, size);
                        }
                    }
                    "ticks" => kprintln!("Timer ticks: {}", timer::ticks()),
                    "heap" => {
                        let (free, blocks) = mm::heap::stats();
                        kprintln!("Heap free: {} bytes across {} block(s)", free, blocks);
                    }
                    "bg" => kprintln!(
                        "Background preemptive thread counter: {}",
                        BG_COUNTER.load(Ordering::Relaxed)
                    ),
                    "frames" => {
                        let (in_use, recycled, remaining) = mm::frame::stats();
                        kprintln!(
                            "Frames: in_use={}, recycled={}, remaining_bump={}",
                            in_use,
                            recycled,
                            remaining
                        );
                    }
                    _ => kprintln!("Unknown command: '{}'", cmd),
                }
                line.clear();
                kprint!("lajios> ");
            }
            0x7F | 0x08 => {
                // 处理退格键 (Backspace / DEL)
                if line.pop().is_some() {
                    kprint!("\x08 \x08");
                }
            }
            b if b.is_ascii_graphic() || b == b' ' => {
                line.push(b as char);
                kprint!("{}", b as char);
            }
            _ => {}
        }
    }
}

fn async_runtime_thread() {
    let mut executor = async_rt::Executor::new();
    executor.spawn(shell_task());
    executor.run();
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_main() -> ! {
    kprintln!("LajiOS AArch64 booted.");
    trap::init();
    mm::init();
    vfs::init();
    blk::init();
    fs::init();
    task::init();

    task::spawn("bg-worker", background_worker);
    task::spawn("async-rt", async_runtime_thread);

    gic::init();
    pl011::init_rx_irq();
    let freq = timer::init();
    kprintln!("ARM Generic Timer initialized (freq={} Hz, timeslice=500ms)", freq);

    cpu::enable_irq();

    loop {
        cpu::wait_for_interrupt();
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln!("KERNEL PANIC: {}", info);
    loop {
        cpu::wait_for_interrupt();
    }
}