#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use liblaji::{File, Rights, SysError, entry, get_ticks, uprintln};

entry!(main);

fn main() -> i32 {
    let mut buf = [0u8; 128];

    // 1. 读取内核预置的 /etc/motd
    if let Ok(motd) = File::open("/etc/motd", Rights::READ, false) {
        if let Ok(n) = motd.read(&mut buf) {
            if let Ok(text) = core::str::from_utf8(&buf[..n]) {
                uprintln!("[EL0] /etc/motd -> {}", text.trim());
            }
        }
    }

    // 2. 创建并写入新文件 /notes.txt（离开块作用域自动 Drop 关闭句柄）
    {
        let file = File::open("/notes.txt", Rights::READ | Rights::WRITE, true)
            .expect("failed to create /notes.txt");
        let msg = b"Written by EL0 Rust app via Capability Handle!";
        file.write(msg).expect("write failed");
    }

    // 3. 以只读能力重新打开 /notes.txt，读回内容并测试越权写入被拦截
    let ro_file = File::open("/notes.txt", Rights::READ, false).expect("reopen failed");
    let n = ro_file.read(&mut buf).expect("read failed");
    let content = core::str::from_utf8(&buf[..n]).unwrap_or("<invalid utf8>");
    uprintln!("[EL0] /notes.txt -> {}", content);

    let denied = ro_file.write(b"should fail");
    uprintln!("[EL0] Write to READ-ONLY handle -> {:?}", denied);
    assert_eq!(denied, Err(SysError::PermissionDenied));

    // 4. 验证用户态动态堆 (SYS_MMAP + alloc) 以及堆指针传入系统调用
    let mut nums = Vec::new();
    for i in 1..=100u64 {
        nums.push(i);
    }
    let sum: u64 = nums.iter().sum();

    let mut kv = BTreeMap::new();
    kv.insert("os", "LajiOS");
    kv.insert("heap", "mmap-backed");

    let msg = format!(
        "[EL0 Alloc] Vec ptr={:p}, sum(1..=100)={}, map={:?}",
        nums.as_ptr(),
        sum,
        kv
    );
    uprintln!("{}", msg);

    uprintln!("[EL0] Ticks = {}, all VFS & Capability checks passed!", get_ticks());
    0
}