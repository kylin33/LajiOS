#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use liblaji::{
    INHERIT_HANDLE, CONSOLE_HANDLE, File, Rights, entry, get_ticks, read_console, spawn, uprint, uprintln, wait,
    write_handle, create_channel, spawn_with_io,
};

entry!(main);

fn split_cmd(input: &str) -> (&str, &str) {
    let trimmed = input.trim();
    match trimmed.find(' ') {
        Some(idx) => (&trimmed[..idx], trimmed[idx + 1..].trim()),
        None => (trimmed, ""),
    }
}

fn run_pipeline(left: &str, right: &str) {
    let (l_app, l_args) = split_cmd(left);
    let (r_app, r_args) = split_cmd(right);
    if l_app.is_empty() || r_app.is_empty() {
        uprintln!("[shell] invalid pipeline syntax");
        return;
    }

    let (ch_a, ch_b) = match create_channel() {
        Ok(pair) => pair,
        Err(e) => {
            uprintln!("[shell] create_channel failed: {:?}", e);
            return;
        }
    };

    let pid1 = match spawn_with_io(l_app, l_args, INHERIT_HANDLE, ch_a.raw()) {
        Ok(pid) => pid,
        Err(e) => {
            uprintln!("[shell] failed to spawn '{}': {:?}", l_app, e);
            return;
        }
    };
    let pid2 = match spawn_with_io(r_app, r_args, ch_b.raw(), INHERIT_HANDLE) {
        Ok(pid) => pid,
        Err(e) => {
            uprintln!("[shell] failed to spawn '{}': {:?}", r_app, e);
            drop(ch_a);
            drop(ch_b);
            let _ = wait(pid1);
            return;
        }
    };

    // 关键：父进程必须立即关闭自己持有的两端，上游退出后下游才能收到 PeerClosed (EOF)
    drop(ch_a);
    drop(ch_b);

    let _ = wait(pid1);
    let _ = wait(pid2);
}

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
    if let Some((left, right)) = cmd.split_once('|') {
        run_pipeline(left, right);
        return false;
    }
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
            let (app, app_args) = split_cmd(&s["run ".len()..]);
            if !app.is_empty() {
                match spawn_with_io(app, app_args, INHERIT_HANDLE, INHERIT_HANDLE) {
                    Ok(pid) => match wait(pid) {
                        Ok(code) => uprintln!("[shell] '{}' (pid={}) exited with code {}", app, pid, code),
                        Err(e) => uprintln!("[shell] wait failed: {:?}", e),
                    },
                    Err(e) => uprintln!("[shell] failed to spawn '{}': {:?}", app, e),
                }
            }
        }
        other => {
            let (app, app_args) = split_cmd(other);
            match spawn_with_io(app, app_args, INHERIT_HANDLE, INHERIT_HANDLE) {
                Ok(pid) => {
                    let _ = wait(pid);
                }
                Err(_) => uprintln!("Unknown command: '{}' (type 'help')", cmd),
            }
        }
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