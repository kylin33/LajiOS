use core::arch::asm;

const GICD_BASE: usize = 0x0800_0000;
const GICR_RD_BASE: usize = 0x080A_0000;
const GICR_SGI_BASE: usize = GICR_RD_BASE + 0x10000;

// GICD 寄存器偏移
const GICD_CTLR: usize = 0x0000;

// GICR 寄存器偏移
const GICR_WAKER: usize = 0x0014;
const GICR_IGROUPR0: usize = 0x0080;
const GICR_ISENABLER0: usize = 0x0100;
const GICR_IPRIORITYR: usize = 0x0400;
const GICR_IGRPMODR0: usize = 0x0D00;

/// 非安全 EL1 物理定时器对应的私有外设中断号 (PPI 30)
pub const TIMER_IRQ_ID: u32 = 30;
const SPURIOUS_IRQ_ID: u32 = 1023;

#[inline]
unsafe fn mmio_read(addr: usize) -> u32 {
    unsafe { (addr as *const u32).read_volatile() }
}

#[inline]
unsafe fn mmio_write(addr: usize, val: u32) {
    unsafe { (addr as *mut u32).write_volatile(val) }
}

pub fn init() {
    unsafe {
        // 1. 初始化 Distributor：开启亲和路由 (ARE_NS) 与 Group 1 中断
        mmio_write(GICD_BASE + GICD_CTLR, 0x13);
        while (mmio_read(GICD_BASE + GICD_CTLR) & (1 << 31)) != 0 {}

        // 2. 唤醒 Core 0 的 Redistributor
        let waker = mmio_read(GICR_RD_BASE + GICR_WAKER);
        mmio_write(GICR_RD_BASE + GICR_WAKER, waker & !(1 << 1)); // 清 ProcessorSleep
        while (mmio_read(GICR_RD_BASE + GICR_WAKER) & (1 << 2)) != 0 {} // 等 ChildrenAsleep 清零

        // 3. 初始化 CPU Interface（通过系统寄存器）
        let mut sre: u64;
        asm!("mrs {}, S3_0_C12_C12_5", out(reg) sre, options(nomem, nostack)); // ICC_SRE_EL1
        asm!("msr S3_0_C12_C12_5, {}", in(reg) sre | 1, options(nomem, nostack));
        asm!("isb", options(nomem, nostack));

        // 优先级掩码设为 0xFF（允许所有优先级中断通过）
        asm!("msr S3_0_C4_C6_0, {}", in(reg) 0xFFu64, options(nomem, nostack)); // ICC_PMR_EL1
        // 开启 Group 1 中断接收
        asm!("msr S3_0_C12_C12_7, {}", in(reg) 1u64, options(nomem, nostack)); // ICC_IGRPEN1_EL1
        asm!("isb", options(nomem, nostack));
    }

    // 4. 使能定时器 PPI 30
    enable_ppi(TIMER_IRQ_ID);
}

/// 使能当前核心的私有外设中断 (INTID 0..31)
pub fn enable_ppi(intid: u32) {
    assert!(intid < 32);
    let bit = 1u32 << intid;
    unsafe {
        // 配置为 Non-Secure Group 1 (IGROUPR=1, IGRPMODR=0)
        let group = mmio_read(GICR_SGI_BASE + GICR_IGROUPR0);
        mmio_write(GICR_SGI_BASE + GICR_IGROUPR0, group | bit);

        let grpmod = mmio_read(GICR_SGI_BASE + GICR_IGRPMODR0);
        mmio_write(GICR_SGI_BASE + GICR_IGRPMODR0, grpmod & !bit);

        // 设置中断优先级为 0x80（按 32 位对齐读写，每 8 位对应一个中断）
        let prio_reg = GICR_SGI_BASE + GICR_IPRIORITYR + ((intid as usize) & !3);
        let shift = (intid & 3) * 8;
        let prio = mmio_read(prio_reg) & !(0xFF << shift);
        mmio_write(prio_reg, prio | (0x80 << shift));

        // 开启该中断使能位
        mmio_write(GICR_SGI_BASE + GICR_ISENABLER0, bit);
    }
}

/// 读取当前触发的中断号 (Acknowledge)
pub fn ack_irq() -> Option<u32> {
    let iar: u64;
    unsafe {
        asm!("mrs {}, S3_0_C12_C12_0", out(reg) iar, options(nomem, nostack)); // ICC_IAR1_EL1
    }
    let intid = (iar & 0x00FF_FFFF) as u32;
    if intid == SPURIOUS_IRQ_ID {
        None
    } else {
        Some(intid)
    }
}

/// 通知 GICv3 该中断已处理完毕 (End of Interrupt)
pub fn end_of_irq(intid: u32) {
    unsafe {
        asm!("msr S3_0_C12_C12_1, {}", in(reg) intid as u64, options(nomem, nostack)); // ICC_EOIR1_EL1
    }
}