#![no_std]
#![no_main]

use liblaji::{INHERIT_HANDLE, args, entry, get_cpu, spawn_with_io, uprintln, wait};

entry!(main);

fn main() -> i32 {
    let arg = args().trim();
    if !arg.is_empty() {
        let start_cpu = get_cpu();
        let mut acc: u64 = 0;
        for i in 0..8_000_000u64 {
            acc = acc.wrapping_add(i ^ 0x5A5A);
        }
        let end_cpu = get_cpu();
        uprintln!(
            "[worker {}] ran on cpu{} -> cpu{} (acc={:#x})",
            arg,
            start_cpu,
            end_cpu,
            acc
        );
        return 0;
    }

    uprintln!("[smp_test] Spawning 4 concurrent EL0 workers from cpu{}...", get_cpu());
    let names = ["w1", "w2", "w3", "w4"];
    let mut pids = [0u64; 4];

    for (i, &w) in names.iter().enumerate() {
        match spawn_with_io("smp_test", w, INHERIT_HANDLE, INHERIT_HANDLE) {
            Ok(pid) => pids[i] = pid,
            Err(e) => {
                uprintln!("[smp_test] spawn {} failed: {:?}", w, e);
                return -1;
            }
        }
    }

    for (i, &pid) in pids.iter().enumerate() {
        let code = wait(pid).unwrap_or(-1);
        uprintln!("[smp_test] worker {} (pid={}) exited with {}", names[i], pid, code);
    }
    0
}