use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::arch;
use crate::mm::addr::{PAGE_SIZE, PhysAddr, VirtAddr};
use crate::mm::mmu::{FLAGS_USER_CODE, FLAGS_USER_DATA};
use crate::sync::SpinLock;
use crate::trap::TrapFrame;
use crate::{kprint, kprintln};

use lajios_abi::{SysError, SyscallId, encode_result};

const USER_CODE_VA: usize = 0x8000_0000;
const USER_STACK_VA: usize = 0x8001_0000;

// const SYS_WRITE: u64 = 1;
// const SYS_GET_TICKS: u64 = 2;
// const SYS_EXIT: u64 = 3;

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

/// 缓存已分配的用户物理页，避免重复运行测试命令时重复消耗页帧
struct UserPages {
    code_pa: PhysAddr,
    stack_pa: PhysAddr,
}

static USER_PAGES: SpinLock<Option<UserPages>> = SpinLock::new(None);
static ACTIVE_RETURN_CTX: AtomicUsize = AtomicUsize::new(0);

global_asm!(
    r#"
    .section .text
    .global enter_user_mode
enter_user_mode:
    // x0 = *mut KernelReturnCtx, x1 = user_entry, x2 = user_sp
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
    // SPSR_EL1 = 0x0: EL0t 模式，且 DAIF 全 0（允许用户态响应 IRQ）
    msr spsr_el1, xzr
    eret

    .global return_to_kernel
return_to_kernel:
    // x0 = *const KernelReturnCtx, x1 = exit_code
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

    // === 用户态程序 1：合法执行 sys_write / sys_get_ticks / sys_exit ===
    .balign 4
    .global __user_hello_start
    .global __user_hello_end
__user_hello_start:
    adr x0, .Luser_msg
    mov x1, #(.Luser_msg_end - .Luser_msg)
    mov x8, #1          // SYS_WRITE
    svc #0

    mov x8, #2          // SYS_GET_TICKS -> 返回值在 x0
    svc #0

    mov x8, #3          // SYS_EXIT(ticks)
    svc #0
.Luser_msg:
    .ascii "[EL0 User] Hello from EL0 via svc #0!\n"
.Luser_msg_end:
    .balign 4
__user_hello_end:

    // === 用户态程序 2：故意越权访问内核 .text (0x4008_0000) ===
    .balign 4
    .global __user_fault_start
    .global __user_fault_end
__user_fault_start:
    movz x0, #0x4008, lsl #16
    ldr x1, [x0]        // 必然触发 EL0 Data Abort (Permission Fault)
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
    static __user_hello_start: u8;
    static __user_hello_end: u8;
    static __user_fault_start: u8;
    static __user_fault_end: u8;
}

fn ensure_user_pages() -> (PhysAddr, PhysAddr) {
    let mut guard = USER_PAGES.lock();
    if let Some(ref pages) = *guard {
        return (pages.code_pa, pages.stack_pa);
    }

    let code_pa = crate::mm::frame::alloc_frame().expect("OOM allocating user code page");
    let stack_pa = crate::mm::frame::alloc_frame().expect("OOM allocating user stack page");

    crate::mm::map_page(VirtAddr::new(USER_CODE_VA), code_pa, FLAGS_USER_CODE);
    crate::mm::map_page(VirtAddr::new(USER_STACK_VA), stack_pa, FLAGS_USER_DATA);

    *guard = Some(UserPages { code_pa, stack_pa });
    (code_pa, stack_pa)
}

fn run_binary(code: &[u8]) -> i64 {
    assert!(code.len() <= PAGE_SIZE);
    let (code_pa, _stack_pa) = ensure_user_pages();

    // 通过内核恒等映射的物理地址写入机器码（USER_CODE_VA 本身是只读页）
    unsafe {
        let dst = code_pa.as_usize() as *mut u8;
        core::ptr::write_bytes(dst, 0, PAGE_SIZE);
        core::ptr::copy_nonoverlapping(code.as_ptr(), dst, code.len());
        // 刷新指令缓存，保证 CPU 取到刚拷贝进去的新机器码
        asm!("dsb ish", "ic iallu", "dsb ish", "isb", options(nomem, nostack));
    }

    let mut ret_ctx = KernelReturnCtx::default();
    ACTIVE_RETURN_CTX.store(&mut ret_ctx as *mut KernelReturnCtx as usize, Ordering::Release);

    let exit_code = unsafe {
        enter_user_mode(&mut ret_ctx, USER_CODE_VA, USER_STACK_VA + PAGE_SIZE)
    };

    ACTIVE_RETURN_CTX.store(0, Ordering::Release);
    // 从异常路径返回内核后重新解除本地 IRQ 屏蔽
    arch::enable_irq();
    exit_code
}

pub fn run_hello_demo() -> i64 {
    let start = &raw const __user_hello_start as usize;
    let end = &raw const __user_hello_end as usize;
    let code = unsafe { core::slice::from_raw_parts(start as *const u8, end - start) };
    run_binary(code)
}

pub fn run_fault_demo() -> i64 {
    let start = &raw const __user_fault_start as usize;
    let end = &raw const __user_fault_end as usize;
    let code = unsafe { core::slice::from_raw_parts(start as *const u8, end - start) };
    run_binary(code)
}

/// 校验用户态指针区间是否完全落在合法的用户映射页内
fn is_valid_user_range(ptr: usize, len: usize) -> bool {
    let Some(end) = ptr.checked_add(len) else {
        return false;
    };
    let in_code = ptr >= USER_CODE_VA && end <= USER_CODE_VA + PAGE_SIZE;
    let in_stack = ptr >= USER_STACK_VA && end <= USER_STACK_VA + PAGE_SIZE;
    in_code || in_stack
}

fn exit_user_to_kernel(exit_code: i64) -> ! {
    let ctx_ptr = ACTIVE_RETURN_CTX.load(Ordering::Acquire) as *const KernelReturnCtx;
    assert!(!ctx_ptr.is_null(), "No active kernel return context");
    unsafe {
        return_to_kernel(ctx_ptr, exit_code);
    }
}

/// 处理来自 EL0 的同步异常（svc 系统调用与用户态非法访存）
pub fn handle_el0_sync(frame: &mut TrapFrame, esr: u64, far: u64) {
    let ec = (esr >> 26) & 0x3F;

    match ec {
        // 0x15: AArch64 SVC 系统调用（注意：与 brk 不同，硬件已将 ELR_EL1 指向下一条指令）
        0x15 => {
            let res = match SyscallId::try_from(frame.regs[8]) {
                Ok(SyscallId::Write) => {
                    let ptr = frame.regs[0] as usize;
                    let len = frame.regs[1] as usize;
                    if !is_valid_user_range(ptr, len) {
                        kprintln!("[SYSCALL] Rejected invalid user pointer {:#x} (len={})", ptr, len);
                        Err(SysError::InvalidPointer)
                    } else {
                        let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                        match core::str::from_utf8(slice) {
                            Ok(s) => {
                                kprint!("{}", s);
                                Ok(len)
                            }
                            Err(_) => Err(SysError::InvalidUtf8),
                        }
                    }
                }
                Ok(SyscallId::GetTicks) => Ok(crate::timer::ticks() as usize),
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
        // 其他任何 EL0 异常（如 0x24 Data Abort 越权访问）：隔离并强杀用户进程，内核继续运行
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