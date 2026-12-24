#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use liblaji::{
    CONSOLE_HANDLE, Channel, File, INHERIT_HANDLE, Rights, chdir, create_channel, entry, get_ticks,
    getcwd, read_console, spawn_with_io, uprint, uprintln, wait, write_handle,
};

entry!(main);

struct Stage<'a> {
    app: &'a str,
    args: String,
    stdin_file: Option<&'a str>,
    stdout_file: Option<&'a str>,
}

fn parse_stage(seg: &str) -> Result<Stage<'_>, &'static str> {
    let mut tokens = seg.split_whitespace();
    let mut app: Option<&str> = None;
    let mut args = String::new();
    let mut stdin_file = None;
    let mut stdout_file = None;

    while let Some(tok) = tokens.next() {
        match tok {
            "<" => {
                let path = tokens.next().ok_or("missing file after '<'")?;
                stdin_file = Some(path);
            }
            ">" => {
                let path = tokens.next().ok_or("missing file after '>'")?;
                stdout_file = Some(path);
            }
            other => {
                if app.is_none() {
                    app = Some(other);
                } else {
                    if !args.is_empty() {
                        args.push(' ');
                    }
                    args.push_str(other);
                }
            }
        }
    }

    let app = app.ok_or("empty command stage")?;
    Ok(Stage {
        app,
        args,
        stdin_file,
        stdout_file,
    })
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

fn run_pipeline(stages: &[Stage<'_>]) {
    let n = stages.len();
    let mut channels: Vec<(Channel, Channel)> = Vec::with_capacity(n.saturating_sub(1));
    for _ in 0..n.saturating_sub(1) {
        match create_channel() {
            Ok(pair) => channels.push(pair),
            Err(e) => {
                uprintln!("[shell] create_channel failed: {:?}", e);
                return;
            }
        }
    }

    let mut pids: Vec<u64> = Vec::with_capacity(n);

    for (i, st) in stages.iter().enumerate() {
        let mut owned_in: Option<File> = None;
        let mut owned_out: Option<File> = None;

        let stdin_h = if let Some(path) = st.stdin_file {
            match File::open(path, Rights::READ | Rights::DUPLICATE, false) {
                Ok(f) => {
                    let h = f.raw();
                    owned_in = Some(f);
                    h
                }
                Err(e) => {
                    uprintln!("[shell] cannot open '{}' for input: {:?}", path, e);
                    break;
                }
            }
        } else if i > 0 {
            channels[i - 1].1.raw()
        } else {
            INHERIT_HANDLE
        };

        let stdout_h = if let Some(path) = st.stdout_file {
            match File::open(path, Rights::WRITE | Rights::DUPLICATE, true) {
                Ok(f) => {
                    let _ = f.truncate(0);
                    let h = f.raw();
                    owned_out = Some(f);
                    h
                }
                Err(e) => {
                    uprintln!("[shell] cannot open '{}' for output: {:?}", path, e);
                    break;
                }
            }
        } else if i + 1 < n {
            channels[i].0.raw()
        } else {
            INHERIT_HANDLE
        };

        match spawn_with_io(st.app, &st.args, stdin_h, stdout_h) {
            Ok(pid) => pids.push(pid),
            Err(e) => {
                uprintln!("[shell] failed to spawn '{}': {:?}", st.app, e);
                drop(owned_in);
                drop(owned_out);
                break;
            }
        }
        // 父进程立即释放重定向临时文件句柄，让子进程独占生命周期
        drop(owned_in);
        drop(owned_out);
    }

    // 父进程关闭全部管道端，确保上游退出后下游收到 PeerClosed (EOF)
    drop(channels);

    for pid in pids {
        let _ = wait(pid);
    }
}

fn handle_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }

    // 仅当不含管道和重定向时匹配 Shell 内置命令
    if !trimmed.contains('|') && !trimmed.contains('<') && !trimmed.contains('>') {
        match trimmed {
            "help" => {
                uprintln!("LajiOS EL0 Shell:");
                uprintln!("  Builtins : help, pwd, cd <dir>, mem, ticks, run <app>, crash, exit");
                uprintln!("  Disk Apps: ls, cat, cp, rm, mkdir, tee, sync, echo, upper, hello, smp_test, vm_test");
                uprintln!("  Syntax   : cmd1 | cmd2 | cmd3, cmd < in > out");
                return false;
            }
            "pwd" => {
                let mut buf = [0u8; 256];
                match getcwd(&mut buf) {
                    Ok(s) => uprintln!("{}", s),
                    Err(e) => uprintln!("pwd failed: {:?}", e),
                }
                return false;
            }
            "cd" => {
                let _ = chdir("/");
                return false;
            }
            s if s.starts_with("cd ") => {
                let target = s["cd ".len()..].trim();
                if let Err(e) = chdir(target) {
                    uprintln!("cd: '{}': {:?}", target, e);
                }
                return false;
            }
            "mem" => {
                print_file("/sys/mem");
                return false;
            }
            "ticks" => {
                uprintln!("Timer ticks: {}", get_ticks());
                return false;
            }
            "exit" => return true,
            "crash" => {
                uprintln!("[shell] Intentionally reading kernel .text (0x40200000)...");
                unsafe {
                    let _ = (0x4020_0000 as *const u64).read_volatile();
                }
                return false;
            }
            s if s.starts_with("run ") => {
                let rest = s["run ".len()..].trim();
                let (app, app_args) = match rest.find(' ') {
                    Some(idx) => (&rest[..idx], rest[idx + 1..].trim()),
                    None => (rest, ""),
                };
                if !app.is_empty() {
                    match spawn_with_io(app, app_args, INHERIT_HANDLE, INHERIT_HANDLE) {
                        Ok(pid) => match wait(pid) {
                            Ok(code) => uprintln!("[shell] '{}' (pid={}) exited with code {}", app, pid, code),
                            Err(e) => uprintln!("[shell] wait failed: {:?}", e),
                        },
                        Err(e) => uprintln!("[shell] failed to spawn '{}': {:?}", app, e),
                    }
                }
                return false;
            }
            _ => {}
        }
    }

    let mut stages = Vec::new();
    for seg in trimmed.split('|') {
        match parse_stage(seg) {
            Ok(st) => stages.push(st),
            Err(msg) => {
                uprintln!("[shell] syntax error: {}", msg);
                return false;
            }
        }
    }
    run_pipeline(&stages);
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
                    let should_exit = handle_command(&line);
                    line.clear();
                    if should_exit {
                        return 0;
                    }
                    uprint!("lajios(el0)> ");
                }
                0x7F | 0x08 => {
                    if line.pop().is_some() {
                        uprint!("\x08 \x08");
                    }
                }
                b if b.is_ascii_graphic() || b == b' ' => {
                    line.push(b as char);
                    uprint!("{}", b as char);
                }
                _ => {}
            }
        }
    }
}