use core::arch::{asm, global_asm};

#[repr(C)]
pub struct TrapFrame {
    pub regs: [u64; 31],
    pub elr: u64,
    pub spsr: u64,
    pub sp_el0: u64,
}

global_asm!(
    r#"
    .section .text
    .balign 2048
    .global __exception_vectors
__exception_vectors:
    .balign 128
    b .Lunexpected_entry
    .balign 128
    b .Lunexpected_entry
    .balign 128
    b .Lunexpected_entry
    .balign 128
    b .Lunexpected_entry

    .balign 128
    b .Lel1h_sync_entry
    .balign 128
    b .Lel1h_irq_entry
    .balign 128
    b .Lunexpected_entry
    .balign 128
    b .Lunexpected_entry

    .balign 128
    b .Lel0_sync_entry
    .balign 128
    b .Lel1h_irq_entry
    .balign 128
    b .Lunexpected_entry
    .balign 128
    b .Lunexpected_entry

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
    mrs x2, sp_el0
    stp x30, x0,  [sp, #240]
    stp x1,  x2,  [sp, #256]
.endm

.macro RESTORE_CONTEXT
    ldp x30, x0,  [sp, #240]
    ldp x1,  x2,  [sp, #256]
    msr elr_el1,  x0
    msr spsr_el1, x1
    msr sp_el0,   x2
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

/// 安装异常向量表，返回向量表基址
pub fn init() -> usize {
    let vector_addr = &raw const __exception_vectors as usize;
    unsafe {
        asm!("msr vbar_el1, {}", "isb", in(reg) vector_addr as u64, options(nomem, nostack));
    }
    vector_addr
}

pub fn read_esr_el1() -> u64 {
    let val: u64;
    unsafe { asm!("mrs {}, esr_el1", out(reg) val, options(nomem, nostack)) };
    val
}

pub fn read_far_el1() -> u64 {
    let val: u64;
    unsafe { asm!("mrs {}, far_el1", out(reg) val, options(nomem, nostack)) };
    val
}