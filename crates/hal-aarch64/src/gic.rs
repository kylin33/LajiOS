use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

const GICR_STRIDE: usize = 0x20000;

// GICD 通用寄存器偏移（GICv2 / GICv3 共用）
const GICD_CTLR: usize = 0x0000;
const GICD_IGROUPR: usize = 0x0080;
const GICD_ISENABLER: usize = 0x0100;
const GICD_IPRIORITYR: usize = 0x0400;
const GICD_ITARGETSR: usize = 0x0800; // GICv2 SPI 目标核路由
const GICD_IGRPMODR: usize = 0x0D00;  // GICv3
const GICD_SGIR: usize = 0x0F00;      // GICv2 软件生成中断
const GICD_IROUTER: usize = 0x6000;   // GICv3 SPI 亲和路由

// GICv2 CPU Interface (GICC) 寄存器偏移
const GICC_CTLR: usize = 0x0000;
const GICC_PMR: usize = 0x0004;
const GICC_IAR: usize = 0x000C;
const GICC_EOIR: usize = 0x0010;

// GICv3 Redistributor (GICR) 寄存器偏移
const GICR_WAKER: usize = 0x0014;
const GICR_IGROUPR0: usize = 0x0080;
const GICR_ISENABLER0: usize = 0x0100;
const GICR_IPRIORITYR: usize = 0x0400;
const GICR_IGRPMODR0: usize = 0x0D00;

pub const SGI_IPI_ID: u32 = 0;
pub const TIMER_IRQ_ID: u32 = 30;
const SPURIOUS_IRQ_THRESHOLD: u32 = 1020;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GicVersion {
    V2,
    V3,
}

#[derive(Copy, Clone, Debug)]
pub struct GicConfig {
    pub version: GicVersion,
    pub gicd_base: usize,
    /// GICv2 下为 GICC 基址；GICv3 下为 GICR 基址
    pub gicc_or_gicr_base: usize,
    pub uart_irq: u32,
}

static IS_GICV3: AtomicBool = AtomicBool::new(true);
static GICD_BASE: AtomicUsize = AtomicUsize::new(0x0800_0000);
static GICC_OR_GICR_BASE: AtomicUsize = AtomicUsize::new(0x080A_0000);
static UART_IRQ_ID: AtomicU32 = AtomicU32::new(33);

#[inline]
pub fn uart_irq_id() -> u32 {
    UART_IRQ_ID.load(Ordering::Relaxed)
}

#[inline]
fn is_v3() -> bool {
    IS_GICV3.load(Ordering::Relaxed)
}

#[inline]
fn gicd_base() -> usize {
    GICD_BASE.load(Ordering::Relaxed)
}

#[inline]
fn gicc_base() -> usize {
    GICC_OR_GICR_BASE.load(Ordering::Relaxed)
}

#[inline]
fn gicr_rd_base(cpu_id: usize) -> usize {
    GICC_OR_GICR_BASE.load(Ordering::Relaxed) + cpu_id * GICR_STRIDE
}

#[inline]
fn gicr_sgi_base(cpu_id: usize) -> usize {
    gicr_rd_base(cpu_id) + 0x10000
}

#[inline]
unsafe fn mmio_read(addr: usize) -> u32 {
    unsafe { (addr as *const u32).read_volatile() }
}

#[inline]
unsafe fn mmio_write(addr: usize, val: u32) {
    unsafe { (addr as *mut u32).write_volatile(val) }
}

/// 主核 (Core 0) 调用：按板级配置初始化 GICv2 或 GICv3
pub fn init(cfg: GicConfig) {
    IS_GICV3.store(cfg.version == GicVersion::V3, Ordering::Release);
    GICD_BASE.store(cfg.gicd_base, Ordering::Release);
    GICC_OR_GICR_BASE.store(cfg.gicc_or_gicr_base, Ordering::Release);
    UART_IRQ_ID.store(cfg.uart_irq, Ordering::Release);

    if cfg.version == GicVersion::V3 {
        unsafe {
            // 开启亲和路由 (ARE_NS) 与 Group 1 中断
            mmio_write(cfg.gicd_base + GICD_CTLR, 0x13);
            while (mmio_read(cfg.gicd_base + GICD_CTLR) & (1 << 31)) != 0 {}
        }
    } else {
        unsafe {
            // GICv2 (Non-Secure EL1)：使能 Distributor
            mmio_write(cfg.gicd_base + GICD_CTLR, 0x1);
        }
    }

    init_cpu(0);
    enable_spi(cfg.uart_irq);
}

/// 每个核心（主核与从核）各调用一次：初始化本核接口与私有中断 (PPI 30 / SGI 0)
pub fn init_cpu(cpu_id: usize) {
    if is_v3() {
        let rd_base = gicr_rd_base(cpu_id);
        unsafe {
            let waker = mmio_read(rd_base + GICR_WAKER);
            mmio_write(rd_base + GICR_WAKER, waker & !(1 << 1));
            while (mmio_read(rd_base + GICR_WAKER) & (1 << 2)) != 0 {}

            let mut sre: u64;
            asm!("mrs {}, S3_0_C12_C12_5", out(reg) sre, options(nomem, nostack));
            asm!("msr S3_0_C12_C12_5, {}", in(reg) sre | 1, options(nomem, nostack));
            asm!("isb", options(nomem, nostack));

            asm!("msr S3_0_C4_C6_0, {}", in(reg) 0xFFu64, options(nomem, nostack));
            asm!("msr S3_0_C12_C12_7, {}", in(reg) 1u64, options(nomem, nostack));
            asm!("isb", options(nomem, nostack));
        }
    } else {
        let gicc = gicc_base();
        unsafe {
            // GICv2：允许全部优先级并开启本核 CPU Interface
            mmio_write(gicc + GICC_PMR, 0xFF);
            mmio_write(gicc + GICC_CTLR, 0x1);
        }
    }

    enable_ppi(cpu_id, TIMER_IRQ_ID);
    enable_ppi(cpu_id, SGI_IPI_ID);
}

pub fn enable_ppi(cpu_id: usize, intid: u32) {
    assert!(intid < 32);
    let bit = 1u32 << intid;

    if is_v3() {
        let sgi_base = gicr_sgi_base(cpu_id);
        unsafe {
            let group = mmio_read(sgi_base + GICR_IGROUPR0);
            mmio_write(sgi_base + GICR_IGROUPR0, group | bit);

            let grpmod = mmio_read(sgi_base + GICR_IGRPMODR0);
            mmio_write(sgi_base + GICR_IGRPMODR0, grpmod & !bit);

            let prio_reg = sgi_base + GICR_IPRIORITYR + ((intid as usize) & !3);
            let shift = (intid & 3) * 8;
            let prio = mmio_read(prio_reg) & !(0xFF << shift);
            mmio_write(prio_reg, prio | (0x80 << shift));

            mmio_write(sgi_base + GICR_ISENABLER0, bit);
        }
    } else {
        // GICv2 下前 32 个中断的寄存器在 GICD 内按核 banked
        let gicd = gicd_base();
        unsafe {
            let prio_reg = gicd + GICD_IPRIORITYR + ((intid as usize) & !3);
            let shift = (intid & 3) * 8;
            let prio = mmio_read(prio_reg) & !(0xFF << shift);
            mmio_write(prio_reg, prio | (0x80 << shift));

            mmio_write(gicd + GICD_ISENABLER, bit);
        }
    }
}

pub fn enable_spi(intid: u32) {
    assert!(intid >= 32);
    let gicd = gicd_base();
    let reg_idx = (intid / 32) as usize;
    let bit = 1u32 << (intid % 32);

    unsafe {
        if is_v3() {
            let grp_addr = gicd + GICD_IGROUPR + reg_idx * 4;
            mmio_write(grp_addr, mmio_read(grp_addr) | bit);

            let mod_addr = gicd + GICD_IGRPMODR + reg_idx * 4;
            mmio_write(mod_addr, mmio_read(mod_addr) & !bit);

            let router_addr = gicd + GICD_IROUTER + (intid as usize) * 8;
            (router_addr as *mut u64).write_volatile(0);
        } else {
            // GICv2：将 SPI 路由到 CPU 0 (target mask = 0x01)
            let target_addr = gicd + GICD_ITARGETSR + ((intid as usize) & !3);
            let shift = (intid & 3) * 8;
            let val = mmio_read(target_addr) & !(0xFF << shift);
            mmio_write(target_addr, val | (0x01 << shift));
        }

        let prio_addr = gicd + GICD_IPRIORITYR + ((intid as usize) & !3);
        let shift = (intid & 3) * 8;
        let prio = mmio_read(prio_addr) & !(0xFF << shift);
        mmio_write(prio_addr, prio | (0x80 << shift));

        mmio_write(gicd + GICD_ISENABLER + reg_idx * 4, bit);
    }
}

pub fn ack_irq() -> Option<u32> {
    let intid = if is_v3() {
        let iar: u64;
        unsafe {
            asm!("mrs {}, S3_0_C12_C12_0", out(reg) iar, options(nomem, nostack));
        }
        (iar & 0x00FF_FFFF) as u32
    } else {
        let iar = unsafe { mmio_read(gicc_base() + GICC_IAR) };
        iar & 0x3FF
    };

    if intid >= SPURIOUS_IRQ_THRESHOLD {
        None
    } else {
        Some(intid)
    }
}

pub fn end_of_irq(intid: u32) {
    if is_v3() {
        unsafe {
            asm!("msr S3_0_C12_C12_1, {}", in(reg) intid as u64, options(nomem, nostack));
        }
    } else {
        unsafe {
            mmio_write(gicc_base() + GICC_EOIR, intid);
        }
    }
}

pub fn send_sgi(target_cpu: usize, intid: u32) {
    assert!(target_cpu < 16 && intid < 16);
    if is_v3() {
        let val: u64 = ((intid as u64 & 0xF) << 24) | (1u64 << target_cpu);
        unsafe {
            asm!(
                "dsb ishst",
                "msr icc_sgi1r_el1, {val}",
                "isb",
                val = in(reg) val,
                options(nostack)
            );
        }
    } else {
        let val: u32 = ((1u32 << target_cpu) << 16) | (intid & 0xF);
        unsafe {
            asm!("dsb ishst", options(nostack));
            mmio_write(gicd_base() + GICD_SGIR, val);
        }
    }
}