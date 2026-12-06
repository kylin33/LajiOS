#![no_std]
#![no_main]

use liblaji::{entry, spawn, uprintln, wait};

entry!(main);

fn main() -> i32 {
    uprintln!("[init] LajiOS PID 1 init service started.");

    loop {
        match spawn("shell") {
            Ok(pid) => match wait(pid) {
                Ok(code) => {
                    uprintln!(
                        "[init] Shell (pid={}) exited with code {}. Respawning...",
                        pid,
                        code
                    );
                }
                Err(e) => {
                    uprintln!("[init] wait(shell) failed: {:?}", e);
                }
            },
            Err(e) => {
                uprintln!("[init] Failed to spawn '/disk/shell': {:?}.", e);
                return -1;
            }
        }
    }
}