use core::arch::{asm, global_asm};

use crate::kprintln;

/// 与汇编栈帧严格对齐的异常上下文（总大小 272 字节，满足 16 字节栈对齐）
#[repr(C)]
pub struct TrapFrame {
    pub regs: [u64; 31], // x0 - x30 (offset 0..248)
    pub elr: u64,        // 异常返回地址 ELR_EL1 (offset 248)
    pub spsr: u64,       // 异常发生时的处理器状态 SPSR_EL1 (offset 256)
    pub _pad: u64,       // 填充对齐到 16 字节倍数 (offset 264)
}

global_asm!(
    r#"
    .section .text
    .balign 2048
    .global __exception_vectors
__exception_vectors:
    // === 组 1: Current EL with SP0 (EL1t) ===
    .balign 128
    b .Lunexpected_entry    // Sync
    .balign 128
    b .Lunexpected_entry    // IRQ
    .balign 128
    b .Lunexpected_entry    // FIQ
    .balign 128
    b .Lunexpected_entry    // SError

    // === 组 2: Current EL with SPx (EL1h，当前内核运行模式) ===
    .balign 128
    b .Lel1h_sync_entry     // Sync (+0x200)
    .balign 128
    b .Lel1h_irq_entry    // IRQ  (+0x280，第 3 步将接入 GICv3)
    .balign 128
    b .Lunexpected_entry    // FIQ
    .balign 128
    b .Lunexpected_entry    // SError

    // === 组 3: Lower EL using AArch64 (EL0_64) ===
    .balign 128
    b .Lel0_sync_entry      // Sync (+0x400): svc 系统调用或用户态越权异常
    .balign 128
    b .Lel1h_irq_entry      // IRQ  (+0x480): 用户态期间发生外部中断
    .balign 128
    b .Lunexpected_entry
    .balign 128
    b .Lunexpected_entry

    // === 组 4: Lower EL using AArch32 (EL0_32) ===
    .balign 128
    b .Lunexpected_entry
    .balign 128
    b .Lunexpected_entry
    .balign 128
    b .Lunexpected_entry
    .balign 128
    b .Lunexpected_entry

.macro SAVE_CONTEXT
    sub sp, sp, #272
    stp x0,  x1,  [sp, #0]
    stp x2,  x3,  [sp, #16]
    stp x4,  x5,  [sp, #32]
    stp x6,  x7,  [sp, #48]
    stp x8,  x9,  [sp, #64]
    stp x10, x11, [sp, #80]
    stp x12, x13, [sp, #96]
    stp x14, x15, [sp, #112]
    stp x16, x17, [sp, #128]
    stp x18, x19, [sp, #144]
    stp x20, x21, [sp, #160]
    stp x22, x23, [sp, #176]
    stp x24, x25, [sp, #192]
    stp x26, x27, [sp, #208]
    stp x28, x29, [sp, #224]
    mrs x0, elr_el1
    mrs x1, spsr_el1
    stp x30, x0,  [sp, #240]
    str x1,       [sp, #256]
.endm

.macro RESTORE_CONTEXT
    ldp x30, x0,  [sp, #240]
    ldr x1,       [sp, #256]
    msr elr_el1,  x0
    msr spsr_el1, x1
    ldp x28, x29, [sp, #224]
    ldp x26, x27, [sp, #208]
    ldp x24, x25, [sp, #192]
    ldp x22, x23, [sp, #176]
    ldp x20, x21, [sp, #160]
    ldp x18, x19, [sp, #144]
    ldp x16, x17, [sp, #128]
    ldp x14, x15, [sp, #112]
    ldp x12, x13, [sp, #96]
    ldp x10, x11, [sp, #80]
    ldp x8,  x9,  [sp, #64]
    ldp x6,  x7,  [sp, #48]
    ldp x4,  x5,  [sp, #32]
    ldp x2,  x3,  [sp, #16]
    ldp x0,  x1,  [sp, #0]
    add sp, sp, #272
.endm

.Lel1h_sync_entry:
    SAVE_CONTEXT
    mov x0, sp
    bl handle_sync_exception
    RESTORE_CONTEXT
    eret

.Lel1h_irq_entry:
    SAVE_CONTEXT
    mov x0, sp
    bl handle_irq_exception
    RESTORE_CONTEXT
    eret

.Lel0_sync_entry:
    SAVE_CONTEXT
    mov x0, sp
    bl handle_el0_sync_exception
    RESTORE_CONTEXT
    eret

.Lunexpected_entry:
    SAVE_CONTEXT
    mov x0, sp
    bl handle_unexpected_exception
1:
    wfe
    b 1b
    "#
);

unsafe extern "C" {
    static __exception_vectors: u8;
}

/// 将异常向量表地址写入 VBAR_EL1 并刷新指令流水线
pub fn init() {
    let vector_addr = &raw const __exception_vectors as u64;
    unsafe {
        asm!(
            "msr vbar_el1, {}",
            "isb",
            in(reg) vector_addr,
            options(nomem, nostack)
        );
    }
    kprintln!("Exception vectors installed at {:#x}", vector_addr);
}

fn read_esr_el1() -> u64 {
    let val: u64;
    unsafe { asm!("mrs {}, esr_el1", out(reg) val, options(nomem, nostack)) };
    val
}

fn read_far_el1() -> u64 {
    let val: u64;
    unsafe { asm!("mrs {}, far_el1", out(reg) val, options(nomem, nostack)) };
    val
}

#[unsafe(no_mangle)]
extern "C" fn handle_sync_exception(frame: &mut TrapFrame) {
    let esr = read_esr_el1();
    let far = read_far_el1();
    // ESR_EL1[31:26] 是 Exception Class (EC)，[24:0] 是具体信息 (ISS)
    let ec = (esr >> 26) & 0x3F;
    let iss = esr & 0x01FF_FFFF;

    match ec {
        // 0x3C: AArch64 BRK 软件断点指令
        0x3C => {
            kprintln!(
                "[TRAP] Caught BRK #{} at ELR={:#x} (SPSR={:#x})",
                iss & 0xFFFF,
                frame.elr,
                frame.spsr
            );
            // AArch64 指令定长 4 字节，跳过当前 brk 指令，否则 eret 后会无限重入
            frame.elr += 4;
        }
        // 0x25: 当前特权级数据访问异常 (Data Abort)
        0x25 => {
            panic!(
                "Data Abort at ELR={:#x}, FAR={:#x}, ESR={:#x} (ISS={:#x})",
                frame.elr, far, esr, iss
            );
        }
        _ => {
            panic!(
                "Unhandled Sync Exception: EC={:#x}, ISS={:#x}, ELR={:#x}, FAR={:#x}",
                ec, iss, frame.elr, far
            );
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn handle_unexpected_exception(frame: &TrapFrame) -> ! {
    panic!(
        "Unexpected exception at ELR={:#x}, SPSR={:#x}, ESR={:#x}",
        frame.elr,
        frame.spsr,
        read_esr_el1()
    );
}

#[unsafe(no_mangle)]
extern "C" fn handle_irq_exception(_frame: &mut TrapFrame) {
    let mut need_resched = false;

    if let Some(intid) = crate::gic::ack_irq() {
        match intid {
            crate::gic::TIMER_IRQ_ID => {
                crate::timer::handle_irq();
                need_resched = true;
            }
            crate::gic::UART_IRQ_ID => {
                crate::pl011::handle_irq();
            }
            _ => kprintln!("[IRQ] Unhandled interrupt ID: {}", intid),
        }
        // 必须在切换任务前通知 GIC 中断结束，否则后续时钟中断会被屏蔽
        crate::gic::end_of_irq(intid);
    }

    if need_resched {
        crate::task::schedule();
    }
}

#[unsafe(no_mangle)]
extern "C" fn handle_el0_sync_exception(frame: &mut TrapFrame) {
    let esr = read_esr_el1();
    let far = read_far_el1();
    crate::user::handle_el0_sync(frame, esr, far);
}