use core::arch::asm;

pub const PAGE_SIZE: usize = 4096;

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct PhysAddr(usize);

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct VirtAddr(usize);

impl PhysAddr {
    pub const fn new(addr: usize) -> Self { Self(addr) }
    pub const fn as_usize(self) -> usize { self.0 }
    pub const fn align_up(self) -> Self { Self((self.0 + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)) }
    pub const fn add(self, offset: usize) -> Self { Self(self.0 + offset) }
}

impl VirtAddr {
    pub const fn new(addr: usize) -> Self { Self(addr) }
    pub const fn as_usize(self) -> usize { self.0 }
    pub const fn add(self, offset: usize) -> Self { Self(self.0 + offset) }
    pub const fn table_index(self, level: usize) -> usize {
        let shift = 12 + 9 * (3 - level);
        (self.0 >> shift) & 0x1FF
    }
}

const PTE_VALID: u64 = 1 << 0;
const PTE_TABLE_OR_PAGE: u64 = 1 << 1;
const PTE_ATTR_DEVICE: u64 = 0 << 2;
const PTE_ATTR_NORMAL: u64 = 1 << 2;
const PTE_AP_RW_EL1: u64 = 0b00 << 6;
const PTE_AP_RW_ALL: u64 = 0b01 << 6;
const PTE_AP_RO_EL1: u64 = 0b10 << 6;
const PTE_AP_RO_ALL: u64 = 0b11 << 6;
const PTE_SH_NONE: u64 = 0b00 << 8;
const PTE_SH_INNER: u64 = 0b11 << 8;
const PTE_AF: u64 = 1 << 10;
const PTE_PXN: u64 = 1 << 53;
const PTE_UXN: u64 = 1 << 54;

pub const FLAGS_KERNEL_CODE: u64 =
    PTE_VALID | PTE_TABLE_OR_PAGE | PTE_ATTR_NORMAL | PTE_AP_RO_EL1 | PTE_SH_INNER | PTE_AF | PTE_UXN;
pub const FLAGS_KERNEL_RODATA: u64 = FLAGS_KERNEL_CODE | PTE_PXN;
pub const FLAGS_KERNEL_DATA: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE | PTE_ATTR_NORMAL | PTE_AP_RW_EL1 | PTE_SH_INNER | PTE_AF | PTE_PXN | PTE_UXN;
pub const FLAGS_DEVICE: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE | PTE_ATTR_DEVICE | PTE_AP_RW_EL1 | PTE_SH_NONE | PTE_AF | PTE_PXN | PTE_UXN;
pub const FLAGS_USER_CODE: u64 =
    PTE_VALID | PTE_TABLE_OR_PAGE | PTE_ATTR_NORMAL | PTE_AP_RO_ALL | PTE_SH_INNER | PTE_AF | PTE_PXN;
pub const FLAGS_USER_DATA: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE | PTE_ATTR_NORMAL | PTE_AP_RW_ALL | PTE_SH_INNER | PTE_AF | PTE_PXN | PTE_UXN;
pub const FLAGS_USER_RODATA: u64 = FLAGS_USER_CODE | PTE_UXN;
pub const FLAGS_USER_NONE: u64 = PTE_VALID
    | PTE_TABLE_OR_PAGE | PTE_ATTR_NORMAL | PTE_AP_RO_EL1 | PTE_SH_INNER | PTE_AF | PTE_PXN | PTE_UXN;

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

pub fn map_4k(
    root: &mut PageTable,
    va: VirtAddr,
    pa: PhysAddr,
    flags: u64,
    mut alloc_frame: impl FnMut() -> Option<PhysAddr>,
) {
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

/// 解除单个 4 KiB 页的映射；若原先有效则返回其物理页帧地址
pub fn unmap_4k(root: &mut PageTable, va: VirtAddr) -> Option<PhysAddr> {
    let mut table = root as *mut PageTable;
    for level in 0..3 {
        let idx = va.table_index(level);
        let next_pa = unsafe { (*table).entries[idx].next_table()? };
        table = next_pa.as_usize() as *mut PageTable;
    }
    let l3_idx = va.table_index(3);
    let entry = unsafe { &mut (*table).entries[l3_idx] };
    if (entry.0 & PTE_VALID) == 0 {
        return None;
    }
    let pa = PhysAddr::new((entry.0 & 0x0000_FFFF_FFFF_F000) as usize);
    entry.0 = 0;
    Some(pa)
}

/// 更新已映射 4 KiB 页的权限位；若尚未映射返回 false
pub fn update_flags_4k(root: &mut PageTable, va: VirtAddr, new_flags: u64) -> bool {
    let mut table = root as *mut PageTable;
    for level in 0..3 {
        let idx = va.table_index(level);
        let Some(next_pa) = (unsafe { (*table).entries[idx].next_table() }) else {
            return false;
        };
        table = next_pa.as_usize() as *mut PageTable;
    }
    let l3_idx = va.table_index(3);
    let entry = unsafe { &mut (*table).entries[l3_idx] };
    if (entry.0 & PTE_VALID) == 0 {
        return false;
    }
    let pa = PhysAddr::new((entry.0 & 0x0000_FFFF_FFFF_F000) as usize);
    *entry = PageTableEntry::new_page(pa, new_flags);
    true
}

pub fn identity_map_range(
    root: &mut PageTable,
    start: usize,
    end: usize,
    flags: u64,
    mut alloc_frame: impl FnMut() -> Option<PhysAddr>,
) {
    let mut addr = start & !(PAGE_SIZE - 1);
    while addr < end {
        map_4k(root, VirtAddr::new(addr), PhysAddr::new(addr), flags, &mut alloc_frame);
        addr += PAGE_SIZE;
    }
}

pub fn enable(l0_pa: PhysAddr) {
    let mair: u64 = (0xFF << 8) | 0x00;
    let mmfr0: u64;
    unsafe { asm!("mrs {}, id_aa64mmfr0_el1", out(reg) mmfr0, options(nomem, nostack)) };
    let ips = (mmfr0 & 0x7).min(5);
    let tcr: u64 = 16
        | (0b01 << 8) | (0b01 << 10) | (0b11 << 12) | (0b00 << 14)
        | (16 << 16) | (1 << 23) | (0b10 << 30) | (ips << 32);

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
            "orr {sctlr}, {sctlr}, #(1 << 0)",
            "orr {sctlr}, {sctlr}, #(1 << 2)",
            "orr {sctlr}, {sctlr}, #(1 << 12)",
            "msr sctlr_el1, {sctlr}",
            "isb",
            mair = in(reg) mair,
            tcr = in(reg) tcr,
            ttbr0 = in(reg) l0_pa.as_usize() as u64,
            sctlr = out(reg) _,
        );
    }
}

pub fn flush_tlb() {
    unsafe {
        asm!("dsb ish", "tlbi vmalle1is", "dsb ish", "isb", options(nomem, nostack));
    }
}

/// 初始化独立用户地址空间的根页表：共享内核 L1[0] (MMIO) 与 L1[1] (RAM)，隔离 L1[2..]
pub fn init_user_root(user_l0_pa: PhysAddr, user_l1_pa: PhysAddr, kernel_l0_pa: PhysAddr) {
    unsafe {
        let kernel_l0 = &*(kernel_l0_pa.as_usize() as *const PageTable);
        let kernel_l1_pa = kernel_l0.entries[0]
            .next_table()
            .expect("kernel L0[0] missing");
        let kernel_l1 = &*(kernel_l1_pa.as_usize() as *const PageTable);

        let user_l0 = &mut *(user_l0_pa.as_usize() as *mut PageTable);
        let user_l1 = &mut *(user_l1_pa.as_usize() as *mut PageTable);

        user_l1.entries[0] = kernel_l1.entries[0];
        user_l1.entries[1] = kernel_l1.entries[1];
        user_l1.entries[65] = kernel_l1.entries[65];
        user_l0.entries[0] = PageTableEntry::new_table(user_l1_pa);
    }
}

/// 读取当前激活的 TTBR0_EL1 物理基址
pub fn current_ttbr0() -> PhysAddr {
    let val: u64;
    unsafe { asm!("mrs {}, ttbr0_el1", out(reg) val, options(nomem, nostack)) };
    PhysAddr::new((val & 0x0000_FFFF_FFFF_F000) as usize)
}

/// 切换 TTBR0_EL1 地址空间并刷新 TLB
pub fn switch_ttbr0(l0_pa: PhysAddr) {
    unsafe {
        asm!(
            "dsb ish",
            "msr ttbr0_el1, {ttbr0}",
            "isb",
            "tlbi vmalle1",
            "dsb ish",
            "isb",
            ttbr0 = in(reg) l0_pa.as_usize() as u64,
            options(nomem, nostack)
        );
    }
}