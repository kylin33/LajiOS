#![no_std]
#![no_main]

use liblaji::{
    File, INHERIT_HANDLE, ProtFlags, Rights, SysError, args, entry, mmap, mprotect, munmap,
    spawn_with_io, uprintln, wait,
};

const PAGE_SIZE: usize = 4096;

entry!(main);

fn read_frames_in_use() -> usize {
    let Ok(f) = File::open("/sys/mem", Rights::READ, false) else {
        return 0;
    };
    let mut buf = [0u8; 256];
    let Ok(n) = f.read(&mut buf) else {
        return 0;
    };
    let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Frames: in_use=") {
            if let Some((num, _)) = rest.split_once(',') {
                return num.trim().parse().unwrap_or(0);
            }
        }
    }
    0
}

fn main() -> i32 {
    match args().trim() {
        "ro_fault" => {
            let ptr = mmap(PAGE_SIZE).expect("mmap failed");
            unsafe { ptr.write_volatile(0x42) };
            mprotect(ptr, PAGE_SIZE, ProtFlags::READ).expect("mprotect RO failed");
            // 应当触发 Permission Fault 并被内核强杀 (-1)
            unsafe { ptr.write_volatile(0x99) };
            return 0;
        }
        "unmap_fault" => {
            let ptr = mmap(PAGE_SIZE).expect("mmap failed");
            unsafe { ptr.write_volatile(0x77) };
            munmap(ptr, PAGE_SIZE).expect("munmap failed");
            // 应当触发 Translation Fault 并被内核强杀 (-1)
            let _ = unsafe { ptr.read_volatile() };
            return 0;
        }
        _ => {}
    }

    // 1. 按需分页：申请 16 页 (64 KiB)，不触页时物理页帧占用必须为 0 增长
    let f0 = read_frames_in_use();
    let base = mmap(16 * PAGE_SIZE).expect("mmap 64KiB failed");
    let f1 = read_frames_in_use();
    if f1 != f0 {
        uprintln!("[vm_test] FAIL: lazy mmap allocated frames eagerly ({} -> {})", f0, f1);
        return -1;
    }
    uprintln!("[vm_test] 1. Demand paging lazy reserve OK (frames unchanged: {})", f1);

    // 2. 写入第 0 页、第 5 页、第 15 页，验证仅按需分配被触及的页
    unsafe {
        base.add(0).write_volatile(0x11);
        base.add(5 * PAGE_SIZE).write_volatile(0x55);
        base.add(15 * PAGE_SIZE).write_volatile(0xFF);
    }
    let f2 = read_frames_in_use();
    if f2 <= f1 || f2 - f1 > 6 {
        uprintln!("[vm_test] FAIL: unexpected frame delta after touching 3 pages ({} -> {})", f1, f2);
        return -1;
    }
    uprintln!("[vm_test] 2. Demand fault-in OK (touched 3 pages, frames {} -> {})", f1, f2);

    // 3. W^X 校验：mprotect 同时请求 WRITE | EXEC 必须被拒绝
    let wx = mprotect(base, PAGE_SIZE, ProtFlags::READ | ProtFlags::WRITE | ProtFlags::EXEC);
    if wx != Err(SysError::PermissionDenied) {
        uprintln!("[vm_test] FAIL: W^X check did not reject RWX: {:?}", wx);
        return -1;
    }
    uprintln!("[vm_test] 3. W^X enforcement OK (RWX -> PermissionDenied)");

    // 4. VMA 区间拆分 + munmap 回收中间 [4..8) 页，确认已触及的第 5 页被释放且首尾页数据完好
    munmap(unsafe { base.add(4 * PAGE_SIZE) }, 4 * PAGE_SIZE).expect("middle munmap failed");
    let f3 = read_frames_in_use();
    let v0 = unsafe { base.add(0).read_volatile() };
    let v15 = unsafe { base.add(15 * PAGE_SIZE).read_volatile() };
    if f3 >= f2 || v0 != 0x11 || v15 != 0xFF {
        uprintln!(
            "[vm_test] FAIL: split munmap check failed (f2={}, f3={}, v0={:#x}, v15={:#x})",
            f2, f3, v0, v15
        );
        return -1;
    }
    uprintln!("[vm_test] 4. VMA split + munmap reclaim OK (frames {} -> {})", f2, f3);

    // 5. 子进程验证 mprotect(RO) 写入拦截 与 munmap 后访问拦截
    let p1 = spawn_with_io("vm_test", "ro_fault", INHERIT_HANDLE, INHERIT_HANDLE)
        .expect("spawn ro_fault failed");
    let c1 = wait(p1).unwrap_or(0);
    if c1 != -1 {
        uprintln!("[vm_test] FAIL: ro_fault exited with {} (expected -1)", c1);
        return -1;
    }

    let p2 = spawn_with_io("vm_test", "unmap_fault", INHERIT_HANDLE, INHERIT_HANDLE)
        .expect("spawn unmap_fault failed");
    let c2 = wait(p2).unwrap_or(0);
    if c2 != -1 {
        uprintln!("[vm_test] FAIL: unmap_fault exited with {} (expected -1)", c2);
        return -1;
    }

    uprintln!("[vm_test] 5. Fault isolation OK (ro_fault=-1, unmap_fault=-1)");
    uprintln!("[vm_test] ALL VM CHECKS PASSED!");
    0
}