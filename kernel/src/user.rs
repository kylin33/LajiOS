use alloc::vec::Vec;
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicUsize, Ordering};

use hal_aarch64::cpu;
use hal_aarch64::mmu::{FLAGS_USER_CODE, FLAGS_USER_DATA, PAGE_SIZE, VirtAddr};
use hal_aarch64::sync::SpinLock;
use hal_aarch64::timer;
use hal_aarch64::trap::TrapFrame;
use lajios_abi::{Rights, SysError, SyscallId, encode_result};
use crate::cap::{HandleTable, KernelObject, OpenFile};
use crate::vfs;

use crate::elf;
use crate::mm::address_space::AddressSpace;
use crate::{kprint, kprintln};

const USER_STACK_BASE: usize = 0x8010_0000;
const USER_STACK_PAGES: usize = 4; // 16 KiB 用户栈
const USER_STACK_TOP: usize = USER_STACK_BASE + USER_STACK_PAGES * PAGE_SIZE;

const FAULT_CODE_VA: usize = 0x8008_0000;

/// 嵌入独立编译的 Rust EL0 ELF64 二进制
static USER_HELLO_ELF: &[u8] = include_bytes!(env!("USER_HELLO_ELF"));

#[repr(C)]
#[derive(Default)]
struct KernelReturnCtx {
    x19: u64,
    x20: u64,
    x21: u64,
    x22: u64,
    x23: u64,
    x24: u64,
    x25: u64,
    x26: u64,
    x27: u64,
    x28: u64,
    x29: u64,
    x30: u64,
    sp: u64,
}

static ACTIVE_RETURN_CTX: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_USER_RANGES: SpinLock<Vec<(usize, usize)>> = SpinLock::new(Vec::new());
static ACTIVE_HANDLES: SpinLock<Option<HandleTable>> = SpinLock::new(None);

global_asm!(
    r#"
    .section .text
    .global enter_user_mode
enter_user_mode:
    stp x19, x20, [x0, #0]
    stp x21, x22, [x0, #16]
    stp x23, x24, [x0, #32]
    stp x25, x26, [x0, #48]
    stp x27, x28, [x0, #64]
    stp x29, x30, [x0, #80]
    mov x9, sp
    str x9, [x0, #96]

    msr sp_el0, x2
    msr elr_el1, x1
    msr spsr_el1, xzr
    eret

    .global return_to_kernel
return_to_kernel:
    ldp x19, x20, [x0, #0]
    ldp x21, x22, [x0, #16]
    ldp x23, x24, [x0, #32]
    ldp x25, x26, [x0, #48]
    ldp x27, x28, [x0, #64]
    ldp x29, x30, [x0, #80]
    ldr x9, [x0, #96]
    mov sp, x9
    mov x0, x1
    ret

    // 保留越权测试：故意读取内核 .text (0x4008_0000)
    .balign 4
    .global __user_fault_start
    .global __user_fault_end
__user_fault_start:
    movz x0, #0x4008, lsl #16
    ldr x1, [x0]
    mov x0, #0
    mov x8, #3
    svc #0
    .balign 4
__user_fault_end:
    "#
);

unsafe extern "C" {
    fn enter_user_mode(ctx: *mut KernelReturnCtx, entry: usize, user_sp: usize) -> i64;
    fn return_to_kernel(ctx: *const KernelReturnCtx, exit_code: i64) -> !;
    static __user_fault_start: u8;
    static __user_fault_end: u8;
}

fn map_user_stack(space: &mut AddressSpace) {
    for i in 0..USER_STACK_PAGES {
        let pa = space.alloc_frame();
        space.map_page(VirtAddr::new(USER_STACK_BASE + i * PAGE_SIZE), pa, FLAGS_USER_DATA);
    }
    space.add_user_range(USER_STACK_BASE, USER_STACK_TOP);
}

fn run_in_space(mut space: AddressSpace, entry: usize) -> i64 {
    map_user_stack(&mut space);
    let owned = space.owned_frame_count();
    *ACTIVE_USER_RANGES.lock() = space.user_ranges().to_vec();

    let mut ret_ctx = KernelReturnCtx::default();
    ACTIVE_RETURN_CTX.store(&mut ret_ctx as *mut KernelReturnCtx as usize, Ordering::Release);

    // 1. 切换到用户专属 TTBR0_EL1，再降权进入 EL0
    *ACTIVE_USER_RANGES.lock() = space.user_ranges().to_vec();
    *ACTIVE_HANDLES.lock() = Some(HandleTable::new_with_console());
    space.activate();
    let exit_code = unsafe { enter_user_mode(&mut ret_ctx, entry, USER_STACK_TOP) };
    crate::mm::activate_kernel_space();
    ACTIVE_RETURN_CTX.store(0, Ordering::Release);
    ACTIVE_USER_RANGES.lock().clear();
    *ACTIVE_HANDLES.lock() = None;

    // 2. 立刻切回内核页表，然后显式 drop 释放全部私有页表与用户页帧
    crate::mm::activate_kernel_space();
    ACTIVE_RETURN_CTX.store(0, Ordering::Release);
    ACTIVE_USER_RANGES.lock().clear();
    drop(space);
    kprintln!("[MM] Reclaimed {} user frames on process exit.", owned);

    cpu::enable_irq();
    exit_code
}

pub fn run_hello_demo() -> i64 {
    let mut space = AddressSpace::new_user();
    match elf::load(&mut space, USER_HELLO_ELF) {
        Ok(entry) => {
            kprintln!(
                "[ELF] Loaded lajios-hello ({} bytes, entry={:#x})",
                USER_HELLO_ELF.len(),
                entry
            );
            run_in_space(space, entry)
        }
        Err(e) => {
            kprintln!("[ELF] Failed to load lajios-hello: {}", e);
            -1
        }
    }
}

pub fn run_fault_demo() -> i64 {
    let start = &raw const __user_fault_start as usize;
    let end = &raw const __user_fault_end as usize;
    let code = unsafe { core::slice::from_raw_parts(start as *const u8, end - start) };

    let mut space = AddressSpace::new_user();
    let pa = space.alloc_frame();
    unsafe {
        core::ptr::copy_nonoverlapping(code.as_ptr(), pa.as_usize() as *mut u8, code.len());
        asm!("dsb ish", "ic iallu", "dsb ish", "isb", options(nomem, nostack));
    }
    space.map_page(VirtAddr::new(FAULT_CODE_VA), pa, FLAGS_USER_CODE);
    space.add_user_range(FAULT_CODE_VA, FAULT_CODE_VA + PAGE_SIZE);

    run_in_space(space, FAULT_CODE_VA)
}

fn is_valid_user_range(ptr: usize, len: usize) -> bool {
    let Some(end) = ptr.checked_add(len) else {
        return false;
    };
    ACTIVE_USER_RANGES
        .lock()
        .iter()
        .any(|&(start, stop)| ptr >= start && end <= stop)
}

fn exit_user_to_kernel(exit_code: i64) -> ! {
    let ctx_ptr = ACTIVE_RETURN_CTX.load(Ordering::Acquire) as *const KernelReturnCtx;
    assert!(!ctx_ptr.is_null(), "No active kernel return context");
    unsafe {
        return_to_kernel(ctx_ptr, exit_code);
    }
}

pub fn handle_el0_sync(frame: &mut TrapFrame, esr: u64, far: u64) {
    let ec = (esr >> 26) & 0x3F;

    match ec {
        0x15 => {
            let res = match SyscallId::try_from(frame.regs[8]) {
                Ok(SyscallId::Write) => {
                    let handle = frame.regs[0] as u32;
                    let ptr = frame.regs[1] as usize;
                    let len = frame.regs[2] as usize;
                    if !is_valid_user_range(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else {
                        let obj = ACTIVE_HANDLES
                            .lock()
                            .as_ref()
                            .ok_or(SysError::InvalidHandle)
                            .and_then(|t| t.get(handle, Rights::WRITE));
                        match obj {
                            Ok(KernelObject::File(file)) => {
                                let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                                file.write(slice)
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
                Ok(SyscallId::Read) => {
                    let handle = frame.regs[0] as u32;
                    let ptr = frame.regs[1] as usize;
                    let len = frame.regs[2] as usize;
                    if !is_valid_user_range(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else {
                        let obj = ACTIVE_HANDLES
                            .lock()
                            .as_ref()
                            .ok_or(SysError::InvalidHandle)
                            .and_then(|t| t.get(handle, Rights::READ));
                        match obj {
                            Ok(KernelObject::File(file)) => {
                                let buf = unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len) };
                                file.read(buf)
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
                Ok(SyscallId::Open) => {
                    let ptr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    let rights = Rights::from_bits(frame.regs[2] as u32);
                    let create = frame.regs[3] != 0;

                    if !is_valid_user_range(ptr, len) {
                        Err(SysError::InvalidPointer)
                    } else if create && !rights.contains(Rights::WRITE) {
                        Err(SysError::PermissionDenied)
                    } else {
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match core::str::from_utf8(slice) {
                            Ok(path) => vfs::open(path, create).map(|node| {
                                let obj = KernelObject::File(alloc::sync::Arc::new(OpenFile::new(node)));
                                let mut guard = ACTIVE_HANDLES.lock();
                                guard.as_mut().unwrap().insert(obj, rights) as usize
                            }),
                            Err(_) => Err(SysError::InvalidUtf8),
                        }
                    }
                }
                Ok(SyscallId::Close) => {
                    let handle = frame.regs[0] as u32;
                    let mut guard = ACTIVE_HANDLES.lock();
                    match guard.as_mut() {
                        Some(table) => table.close(handle).map(|()| 0),
                        None => Err(SysError::InvalidHandle),
                    }
                }
                Ok(SyscallId::GetTicks) => Ok(timer::ticks() as usize),
                Ok(SyscallId::Exit) => {
                    let code = frame.regs[0] as i64;
                    kprintln!("[KERNEL] User process exited cleanly with code {}", code);
                    exit_user_to_kernel(code);
                }
                Err(err) => {
                    kprintln!("[SYSCALL] Unknown syscall #{}", frame.regs[8]);
                    Err(err)
                }
            };
            frame.regs[0] = encode_result(res);
        }
        _ => {
            kprintln!(
                "[USER FAULT] Killed user process! EC={:#x}, ELR={:#x}, FAR={:#x}",
                ec,
                frame.elr,
                far
            );
            exit_user_to_kernel(-1);
        }
    }
}