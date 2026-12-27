pub mod address_space;
pub mod frame;
pub mod heap;

use hal_aarch64::mmu::{
    self, FLAGS_DEVICE, FLAGS_KERNEL_CODE, FLAGS_KERNEL_DATA, FLAGS_KERNEL_RODATA, PAGE_SIZE,
    PageTable, PhysAddr, VirtAddr, identity_map_range,
};
use hal_aarch64::sync::SpinLock;

use crate::kprintln;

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

pub fn init(dtb_pa: usize) {
    let board = crate::board::current();
    let text_start = &raw const _text_start as usize;
    let text_end = &raw const _text_end as usize;
    let rodata_start = &raw const _rodata_start as usize;
    let rodata_end = &raw const _rodata_end as usize;
    let data_start = &raw const _data_start as usize;
    let kernel_end = &raw const _kernel_end as usize;

    // 若 DTB 位于内核末尾到 ram_end 之间，将页帧池上界截断在 DTB 之前防止覆盖
    let dtb_size = lajios_drivers::dtb::read_total_size(dtb_pa).unwrap_or(0);
    let mut frame_end = board.ram_end;
    if dtb_size > 0 && dtb_pa >= kernel_end && dtb_pa < frame_end {
        frame_end = dtb_pa & !(PAGE_SIZE - 1);
    }

    // 1. 初始化物理页帧分配器（MMU 开启前仅主核单线程执行）
    frame::init(PhysAddr::new(kernel_end), PhysAddr::new(frame_end));

    // 2. 分配 L0 根页表
    let l0_pa = frame::alloc_frame().expect("OOM allocating L0 page table");
    let root = unsafe { &mut *(l0_pa.as_usize() as *mut PageTable) };

    // 3. 映射 DTB 区域（若有效）
    if dtb_size > 0 {
        let dtb_start = dtb_pa & !(PAGE_SIZE - 1);
        let dtb_end = (dtb_pa + dtb_size + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        identity_map_range(root, dtb_start, dtb_end, FLAGS_KERNEL_RODATA, frame::alloc_frame);
    }

    // 4. 按 W^X 权限映射内核各段与可用物理内存
    identity_map_range(root, text_start, text_end, FLAGS_KERNEL_CODE, frame::alloc_frame);
    identity_map_range(root, rodata_start, rodata_end, FLAGS_KERNEL_RODATA, frame::alloc_frame);
    identity_map_range(root, data_start, frame_end, FLAGS_KERNEL_DATA, frame::alloc_frame);

    // 5. 映射板级外设 MMIO (Device-nGnRnE)
    for r in board.mmio_regions {
        identity_map_range(root, r.start, r.end, FLAGS_DEVICE, frame::alloc_frame);
    }

    // 6. 开启 MMU 与 Cache
    *KERNEL_L0.lock() = Some(l0_pa);
    crate::early_println!("[BOOT] Enabling MMU (L0={:#x}, RAM_END={:#x})...", l0_pa.as_usize(), frame_end);
    mmu::enable(l0_pa);
    crate::console::init_locked(board.uart_base);
    kprintln!("MMU and Caches enabled (L0={:#x})!", l0_pa.as_usize());

    // 7. 分配 4 MiB (1024 页) 连续物理内存作为内核堆
    const HEAP_PAGES: usize = 1024;
    const HEAP_SIZE: usize = HEAP_PAGES * PAGE_SIZE;
    let heap_start = frame::alloc_contiguous(HEAP_PAGES)
        .expect("OOM allocating kernel heap")
        .as_usize();
    heap::init(heap_start, HEAP_SIZE);
    kprintln!("Kernel heap initialized: {} KiB", HEAP_SIZE / 1024);
}

pub fn kernel_l0() -> PhysAddr {
    KERNEL_L0.lock().expect("MMU not initialized")
}

/// 切回纯内核地址空间（用户进程退出后、Drop AddressSpace 前必须调用）
pub fn activate_kernel_space() {
    mmu::switch_ttbr0(kernel_l0());
}