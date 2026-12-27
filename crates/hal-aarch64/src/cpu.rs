use core::arch::{asm, global_asm};

global_asm!(
    r#"
    .section .text.boot
    .global _start
_start:
    // 保存固件传入的 DTB 物理地址
    mov x19, x0

    // 非 0 号核先停放
    mrs x1, mpidr_el1
    and x1, x1, #0xFF
    cbnz x1, .Lpark_core

    // 记录启动时的异常级别 CurrentEL[3:2]
    mrs x20, CurrentEL
    lsr x20, x20, #2
    and x20, x20, #3

    // 若从 EL2 启动（树莓派 4B 固件 / U-Boot 默认），降权到 EL1h
    cmp x20, #2
    b.ne .Lel1_entry

    // 允许 EL1/EL0 访问物理定时器与计数器
    mrs x1, cnthctl_el2
    orr x1, x1, #3
    msr cnthctl_el2, x1
    msr cntvoff_el2, xzr

    // 设置 EL1 为 AArch64 (HCR_EL2.RW = 1)
    mov x1, #(1 << 31)
    msr hcr_el2, x1

    // SPSR_EL2: 屏蔽 DAIF + EL1h (0b0101) = 0x3c5
    mov x1, #0x3c5
    msr spsr_el2, x1

    adr x1, .Lel1_entry
    msr elr_el2, x1
    eret

.Lel1_entry:
    // 屏蔽异常并启用 FP/SIMD，避免 Rust 生成的 NEON 指令在真机触发异常
    msr daifset, #0xf
    mov x1, #(3 << 20)
    msr cpacr_el1, x1
    isb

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
    mov x0, x19
    mov x1, x20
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

/// 读取当前物理核编号 (MPIDR_EL1.Aff0)
#[inline]
pub fn cpu_id() -> usize {
    let mpidr: u64;
    unsafe { asm!("mrs {}, mpidr_el1", out(reg) mpidr, options(nomem, nostack)) };
    (mpidr & 0xFF) as usize
}

/// 将本核 PerCpu 结构体指针写入 TPIDR_EL1
#[inline]
pub fn set_tpidr_el1(val: usize) {
    unsafe { asm!("msr tpidr_el1, {}", in(reg) val as u64, options(nomem, nostack)) };
}

/// 读取当前核的 TPIDR_EL1
#[inline]
pub fn get_tpidr_el1() -> usize {
    let val: u64;
    unsafe { asm!("mrs {}, tpidr_el1", out(reg) val, options(nomem, nostack)) };
    val as usize
}

/// 将指定内存区间的数据缓存清理至一致性点 (PoC)，供关闭 MMU 的从核安全读取
pub fn clean_dcache_range(addr: usize, len: usize) {
    const CACHE_LINE: usize = 64;
    let mut cur = addr & !(CACHE_LINE - 1);
    let end = addr + len;
    unsafe {
        while cur < end {
            asm!("dc cvac, {}", in(reg) cur, options(nostack));
            cur += CACHE_LINE;
        }
        asm!("dsb sy", options(nostack));
    }
}