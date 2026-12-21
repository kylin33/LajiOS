use core::arch::{asm, global_asm};

/// PSCI 0.2+ 64-bit CPU_ON 功能号
const PSCI_CPU_ON_64: u64 = 0xC400_0003;

/// 传递给刚唤醒从核的物理启动参数（与下方汇编偏移严格对应）
#[repr(C)]
pub struct SecondaryBootInfo {
    pub cpu_id: u64,    // +0
    pub stack_top: u64, // +8
    pub l0_pa: u64,     // +16
    pub entry: u64,     // +24
}

global_asm!(
    r#"
    .section .text
    .global psci_secondary_entry
psci_secondary_entry:
    // 刚唤醒时处于 EL1、MMU 关闭状态，x0 = &SecondaryBootInfo
    msr daifset, #0xf

    // 启用 FP/SIMD，防止 Rust 生成的 NEON 指令触发异常
    mov x1, #(3 << 20)
    msr cpacr_el1, x1
    isb

    // 加载本核专属内核栈并跳转到 Rust 入口（x0 保持为 info 指针）
    ldr x1, [x0, #8]
    mov sp, x1
    ldr x2, [x0, #24]
    br x2
    "#
);

unsafe extern "C" {
    fn psci_secondary_entry();
}

/// 返回从核汇编入口的物理地址
pub fn secondary_entry_pa() -> usize {
    psci_secondary_entry as *const () as usize
}

/// 通过 PSCI CPU_ON 唤醒指定核（target_cpu = MPIDR Aff0）
pub fn cpu_on(target_cpu: usize, entry_pa: usize, context_id: usize) -> Result<(), i64> {
    let ret: i64;
    unsafe {
        asm!(
            "hvc #0",
            inlateout("x0") PSCI_CPU_ON_64 => ret,
            in("x1") target_cpu as u64,
            in("x2") entry_pa as u64,
            in("x3") context_id as u64,
            options(nostack)
        );
    }
    if ret == 0 { Ok(()) } else { Err(ret) }
}