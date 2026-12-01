use core::arch::asm;

use crate::mm::addr::{PAGE_SIZE, PhysAddr, VirtAddr};
use crate::mm::frame::alloc_frame;

// 页表项位标志定义 (AArch64 VMSAv8-64, 4 KiB Granule)
const PTE_VALID: u64 = 1 << 0;
const PTE_TABLE_OR_PAGE: u64 = 1 << 1;
const PTE_ATTR_DEVICE: u64 = 0 << 2; // MAIR Attr0: Device-nGnRnE
const PTE_ATTR_NORMAL: u64 = 1 << 2; // MAIR Attr1: Normal Write-Back
const PTE_AP_RW_EL1: u64 = 0b00 << 6;
const PTE_AP_RO_EL1: u64 = 0b10 << 6;
const PTE_AP_RW_ALL: u64 = 0b01 << 6; // EL1 RW, EL0 RW
const PTE_AP_RO_ALL: u64 = 0b11 << 6; // EL1 RO, EL0 RO
const PTE_SH_NONE: u64 = 0b00 << 8;
const PTE_SH_INNER: u64 = 0b11 << 8;
const PTE_AF: u64 = 1 << 10; // Access Flag，必须置 1
const PTE_PXN: u64 = 1 << 53; // 特权级不可执行
const PTE_UXN: u64 = 1 << 54; // 用户态不可执行

pub const FLAGS_KERNEL_CODE: u64 =
    PTE_VALID | PTE_TABLE_OR_PAGE | PTE_ATTR_NORMAL | PTE_AP_RO_EL1 | PTE_SH_INNER | PTE_AF | PTE_UXN;
pub const FLAGS_KERNEL_RODATA: u64 = FLAGS_KERNEL_CODE | PTE_PXN;
pub const FLAGS_KERNEL_DATA: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE
    | PTE_ATTR_NORMAL
    | PTE_AP_RW_EL1
    | PTE_SH_INNER
    | PTE_AF
    | PTE_PXN
    | PTE_UXN;
pub const FLAGS_DEVICE: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE
    | PTE_ATTR_DEVICE
    | PTE_AP_RW_EL1
    | PTE_SH_NONE
    | PTE_AF
    | PTE_PXN
    | PTE_UXN;
pub const FLAGS_USER_CODE: u64 =
    PTE_VALID | PTE_TABLE_OR_PAGE | PTE_ATTR_NORMAL | PTE_AP_RO_ALL | PTE_SH_INNER | PTE_AF | PTE_PXN;
pub const FLAGS_USER_DATA: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE
    | PTE_ATTR_NORMAL
    | PTE_AP_RW_ALL
    | PTE_SH_INNER
    | PTE_AF
    | PTE_PXN
    | PTE_UXN;

#[derive(Copy, Clone)]
#[repr(transparent)]
pub struct PageTableEntry(u64);

impl PageTableEntry {
    fn new_table(next_table_pa: PhysAddr) -> Self {
        Self((next_table_pa.as_usize() as u64) | PTE_VALID | PTE_TABLE_OR_PAGE)
    }

    fn new_page(pa: PhysAddr, flags: u64) -> Self {
        Self((pa.as_usize() as u64) | flags)
    }

    fn next_table(self) -> Option<PhysAddr> {
        if (self.0 & 0b11) == 0b11 {
            Some(PhysAddr::new((self.0 & 0x0000_FFFF_FFFF_F000) as usize))
        } else {
            None
        }
    }
}

#[repr(C, align(4096))]
pub struct PageTable {
    entries: [PageTableEntry; 512],
}

/// 将单个 4 KiB 虚拟页映射到物理页，按需自动分配中间级页表
pub fn map_4k(root: &mut PageTable, va: VirtAddr, pa: PhysAddr, flags: u64) {
    let mut table = root as *mut PageTable;
    for level in 0..3 {
        let idx = va.table_index(level);
        let entry = unsafe { &mut (*table).entries[idx] };
        let next_pa = if let Some(addr) = entry.next_table() {
            addr
        } else {
            let new_frame = alloc_frame().expect("OOM allocating intermediate page table");
            *entry = PageTableEntry::new_table(new_frame);
            new_frame
        };
        table = next_pa.as_usize() as *mut PageTable;
    }

    let l3_idx = va.table_index(3);
    unsafe {
        (*table).entries[l3_idx] = PageTableEntry::new_page(pa, flags);
    }
}

/// 恒等映射一段物理区间 [start, end)
pub fn identity_map_range(root: &mut PageTable, start: usize, end: usize, flags: u64) {
    let mut addr = start & !(PAGE_SIZE - 1);
    while addr < end {
        map_4k(root, VirtAddr::new(addr), PhysAddr::new(addr), flags);
        addr += PAGE_SIZE;
    }
}

/// 配置系统寄存器并开启 MMU、数据缓存与指令缓存
pub fn enable(l0_pa: PhysAddr) {
    // Attr0 = 0x00 (Device-nGnRnE), Attr1 = 0xFF (Normal Write-Back Cacheable)
    let mair: u64 = (0xFF << 8) | 0x00;

    let mmfr0: u64;
    unsafe {
        asm!("mrs {}, id_aa64mmfr0_el1", out(reg) mmfr0, options(nomem, nostack));
    }
    let ips = (mmfr0 & 0x7).min(5);

    // T0SZ=16 (48-bit VA), 4KiB granule, Inner Shareable WB, EPD1=1 (暂禁用 TTBR1)
    let tcr: u64 = 16
        | (0b01 << 8)
        | (0b01 << 10)
        | (0b11 << 12)
        | (0b00 << 14)
        | (16 << 16)
        | (1 << 23)
        | (0b10 << 30)
        | (ips << 32);

    unsafe {
        asm!(
            "msr mair_el1, {mair}",
            "msr tcr_el1, {tcr}",
            "msr ttbr0_el1, {ttbr0}",
            "dsb ish",
            "tlbi vmalle1",
            "dsb ish",
            "isb",
            "mrs {sctlr}, sctlr_el1",
            "orr {sctlr}, {sctlr}, #(1 << 0)",   // M: 开启 MMU
            "orr {sctlr}, {sctlr}, #(1 << 2)",   // C: 开启数据缓存
            "orr {sctlr}, {sctlr}, #(1 << 12)",  // I: 开启指令缓存
            "msr sctlr_el1, {sctlr}",
            "isb",
            mair = in(reg) mair,
            tcr = in(reg) tcr,
            ttbr0 = in(reg) l0_pa.as_usize() as u64,
            sctlr = out(reg) _,
        );
    }
}

/// 动态修改页表后刷新全核 TLB，确保新映射立即生效
pub fn flush_tlb() {
    unsafe {
        asm!("dsb ish", "tlbi vmalle1", "dsb ish", "isb", options(nomem, nostack));
    }
}