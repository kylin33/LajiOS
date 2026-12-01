pub mod addr;
pub mod frame;
pub mod heap;
pub mod mmu;

use crate::kprintln;
use crate::sync::SpinLock;
use addr::VirtAddr;
use addr::PhysAddr;
use mmu::{
    FLAGS_DEVICE, FLAGS_KERNEL_CODE, FLAGS_KERNEL_DATA, FLAGS_KERNEL_RODATA, PageTable,
    identity_map_range,
};

/// QEMU virt 物理内存上界（先使用前 64 MiB）
const RAM_END: usize = 0x4400_0000;
static KERNEL_L0: SpinLock<Option<PhysAddr>> = SpinLock::new(None);

unsafe extern "C" {
    static _text_start: u8;
    static _text_end: u8;
    static _rodata_start: u8;
    static _rodata_end: u8;
    static _data_start: u8;
    static _kernel_end: u8;
}

pub fn init() {
    let text_start = &raw const _text_start as usize;
    let text_end = &raw const _text_end as usize;
    let rodata_start = &raw const _rodata_start as usize;
    let rodata_end = &raw const _rodata_end as usize;
    let data_start = &raw const _data_start as usize;
    let kernel_end = &raw const _kernel_end as usize;

    // 1. 初始化物理页帧分配器：[_kernel_end, RAM_END)
    frame::init(PhysAddr::new(kernel_end), PhysAddr::new(RAM_END));

    // 2. 分配 L0 根页表
    let l0_pa = frame::alloc_frame().expect("OOM allocating L0 page table");
    let root = unsafe { &mut *(l0_pa.as_usize() as *mut PageTable) };

    // 3. 按 W^X 权限映射内核各段与剩余物理内存
    identity_map_range(root, text_start, text_end, FLAGS_KERNEL_CODE);
    identity_map_range(root, rodata_start, rodata_end, FLAGS_KERNEL_RODATA);
    identity_map_range(root, data_start, RAM_END, FLAGS_KERNEL_DATA);

    // 4. 映射外设 MMIO (Device-nGnRnE)：GICD / GICR(Core 0) / PL011 UART
    identity_map_range(root, 0x0800_0000, 0x0801_0000, FLAGS_DEVICE);
    identity_map_range(root, 0x080A_0000, 0x080C_0000, FLAGS_DEVICE);
    identity_map_range(root, 0x0900_0000, 0x0900_1000, FLAGS_DEVICE);

    kprintln!(
        "Page tables ready (L0={:#x}): .text=[{:#x}..{:#x}], .rodata=[{:#x}..{:#x}], .data..RAM=[{:#x}..{:#x}]",
        l0_pa.as_usize(),
        text_start,
        text_end,
        rodata_start,
        rodata_end,
        data_start,
        RAM_END
    );

    // 5. 开启 MMU 与 Cache
    *KERNEL_L0.lock() = Some(l0_pa);
    mmu::enable(l0_pa);
    kprintln!("MMU and Caches enabled!");

    // 6. 分配 1 MiB (256 页) 连续物理内存作为内核堆
    const HEAP_PAGES: usize = 256;
    const HEAP_SIZE: usize = HEAP_PAGES * addr::PAGE_SIZE;
    let heap_start = frame::alloc_contiguous(HEAP_PAGES)
        .expect("OOM allocating kernel heap")
        .as_usize();
    heap::init(heap_start, HEAP_SIZE);
    kprintln!(
        "Kernel heap initialized: [{:#x}..{:#x}) ({} KiB)",
        heap_start,
        heap_start + HEAP_SIZE,
        HEAP_SIZE / 1024
    );
}

pub fn map_page(va: VirtAddr, pa: PhysAddr, flags: u64) {
    let l0_pa = KERNEL_L0
        .lock()
        .expect("MMU not initialized before map_page");
    let root = unsafe { &mut *(l0_pa.as_usize() as *mut PageTable) };
    mmu::map_4k(root, va, pa, flags);
    mmu::flush_tlb();
}