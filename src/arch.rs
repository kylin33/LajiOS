use core::arch::{asm, global_asm};

global_asm!(
    r#"
    .section .text.boot
    .global _start
_start:
    mrs x0, mpidr_el1
    and x0, x0, #0xFF
    cbnz x0, .Lpark_core

    ldr x0, =_stack_top
    mov sp, x0

    ldr x0, =_bss_start
    ldr x1, =_bss_end
.Lclear_bss:
    cmp x0, x1
    b.ge .Ljump_rust
    str xzr, [x0], #8
    b .Lclear_bss

.Ljump_rust:
    bl rust_main

.Lpark_core:
    wfe
    b .Lpark_core
    "#
);

/// 读取当前 DAIF 状态，用于验证中断是否已屏蔽
pub fn read_daif() -> u64 {
    let daif: u64;
    unsafe {
        asm!("mrs {}, daif", out(reg) daif, options(nomem, nostack));
    }
    daif
}

/// 屏蔽本地 IRQ，并返回屏蔽前的 DAIF 值
pub fn disable_irq_save() -> u64 {
    let daif = read_daif();
    unsafe {
        // #2 对应 DAIFSet 的 I 位 (IRQ)
        asm!("msr daifset, #2", options(nomem, nostack));
    }
    daif
}

/// 恢复之前保存的 DAIF 状态
pub fn restore_daif(daif: u64) {
    unsafe {
        asm!("msr daif, {}", in(reg) daif, options(nomem, nostack));
    }
}

pub fn wait_for_event() {
    unsafe {
        asm!("wfe", options(nomem, nostack));
    }
}

/// 解除本地 IRQ 屏蔽，开始响应外部中断
pub fn enable_irq() {
    unsafe {
        asm!("msr daifclr, #2", options(nomem, nostack));
    }
}

/// 挂起 CPU 等待中断（比忙等更省电，且 IRQ 会精准唤醒）
pub fn wait_for_interrupt() {
    unsafe {
        asm!("wfi", options(nomem, nostack));
    }
}