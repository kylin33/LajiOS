#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use liblaji::{
    CONSOLE_HANDLE, File, Rights, entry, get_ticks, read_console, spawn, uprint, uprintln, wait,
    write_handle,
};

entry!(main);

fn print_file(path: &str) {
    match File::open(path, Rights::READ, false) {
        Ok(file) => {
            let mut buf = [0u8; 256];
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let _ = write_handle(CONSOLE_HANDLE, &buf[..n]);
                    }
                    Err(e) => {
                        uprintln!("read error: {:?}", e);
                        break;
                    }
                }
            }
        }
        Err(e) => uprintln!("cannot open '{}': {:?}", path, e),
    }
}

fn handle_command(cmd: &str) -> bool {
    match cmd {
        "" => {}
        "help" => {
            uprintln!("LajiOS EL0 Shell Commands:");
            uprintln!("  help        - Show this help");
            uprintln!("  ls          - List VFS & disk files (/sys/files)");
            uprintln!("  cat <path>  - Print file contents (e.g. cat /etc/motd)");
            uprintln!("  mem         - Show kernel heap & frame stats (/sys/mem)");
            uprintln!("  ticks       - Show timer ticks");
            uprintln!("  run <app>   - Spawn & wait for /disk/<app> (e.g. run hello)");
            uprintln!("  crash       - Trigger EL0 illegal memory access (tests init respawn)");
            uprintln!("  exit        - Exit shell cleanly (tests init respawn)");
        }
        "ls" => print_file("/sys/files"),
        "mem" => print_file("/sys/mem"),
        "ticks" => uprintln!("Timer ticks: {}", get_ticks()),
        "exit" => return true,
        "crash" => {
            uprintln!("[shell] Intentionally reading kernel .text (0x40200000)...");
            unsafe {
                let _ = (0x4020_0000 as *const u64).read_volatile();
            }
        }
        s if s.starts_with("cat ") => {
            let path = s["cat ".len()..].trim();
            if !path.is_empty() {
                print_file(path);
            }
        }
        s if s.starts_with("run ") => {
            let app = s["run ".len()..].trim();
            if !app.is_empty() {
                match spawn(app) {
                    Ok(pid) => match wait(pid) {
                        Ok(code) => uprintln!("[shell] '{}' (pid={}) exited with code {}", app, pid, code),
                        Err(e) => uprintln!("[shell] wait failed: {:?}", e),
                    },
                    Err(e) => uprintln!("[shell] failed to spawn '{}': {:?}", app, e),
                }
            }
        }
        _ => uprintln!("Unknown command: '{}' (type 'help')", cmd),
    }
    false
}

fn main() -> i32 {
    uprintln!("\n=== LajiOS Userspace Shell (EL0) ===");
    uprintln!("Type 'help' for commands.");
    uprint!("lajios(el0)> ");

    let mut line = String::new();
    let mut rx = [0u8; 32];

    loop {
        let Ok(n) = read_console(&mut rx) else {
            continue;
        };

        for &b in &rx[..n] {
            match b {
                b'\r' | b'\n' => {
                    uprintln!();
                    let cmd = line.trim();
                    let should_exit = handle_command(cmd);
                    line.clear();
                    uprint!("lajios(el0)> ");
                }
                0x7F | 0x08 => {
                    if line.pop().is_some() {uprint!("\x08 \x08");}
                }
                b if b.is_ascii_graphic() || b == b' ' => { line.push(b as char); uprint!("{}", b as char); }
                _ => {}
            }
        }
    }
}