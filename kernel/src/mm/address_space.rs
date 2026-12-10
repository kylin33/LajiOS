use alloc::vec::Vec;

use hal_aarch64::mmu::{self, FLAGS_USER_DATA, PAGE_SIZE, PageTable, PhysAddr, VirtAddr};
use lajios_abi::SysError;

use crate::mm::{self, frame};

const USER_MMAP_BASE: usize = 0x9000_0000;

/// 每个用户进程独享的虚拟地址空间，离开作用域时自动回收所有私有页表与用户页帧
pub struct AddressSpace {
    l0_pa: PhysAddr,
    owned_frames: Vec<PhysAddr>,
    user_ranges: Vec<(usize, usize)>,
    next_mmap_va: usize,
}

impl AddressSpace {
    pub fn new_user() -> Self {
        let kernel_l0 = mm::kernel_l0();
        let l0_pa = frame::alloc_frame().expect("OOM allocating user L0");
        let l1_pa = frame::alloc_frame().expect("OOM allocating user L1");

        mmu::init_user_root(l0_pa, l1_pa, kernel_l0);

        Self {
            l0_pa,
            owned_frames: alloc::vec![l0_pa, l1_pa],
            user_ranges: Vec::new(),
            next_mmap_va: USER_MMAP_BASE,
        }
    }

    /// 分配一页归属本地址空间的物理页帧（Drop 时自动释放）
    pub fn alloc_frame(&mut self) -> PhysAddr {
        let pa = frame::alloc_frame().expect("OOM allocating user frame");
        self.owned_frames.push(pa);
        pa
    }

    /// 映射单个 4 KiB 用户页，并自动追踪按需创建的中间级页表 (L2/L3)
    pub fn map_page(&mut self, va: VirtAddr, pa: PhysAddr, flags: u64) {
        assert!(
            va.as_usize() >= 0x8000_0000,
            "Refusing to map user page into shared kernel region: {:#x}",
            va.as_usize()
        );
        let root = unsafe { &mut *(self.l0_pa.as_usize() as *mut PageTable) };
        let owned = &mut self.owned_frames;
        mmu::map_4k(root, va, pa, flags, || {
            let table_pa = frame::alloc_frame()?;
            owned.push(table_pa);
            Some(table_pa)
        });
    }

    pub fn add_user_range(&mut self, start: usize, end: usize) {
        self.user_ranges.push((start, end));
    }

    pub fn user_ranges(&self) -> &[(usize, usize)] {
        &self.user_ranges
    }

    pub fn owned_frame_count(&self) -> usize {
        self.owned_frames.len()
    }

    /// 切换 CPU 的 TTBR0_EL1 到本地址空间
    pub fn activate(&self) {
        mmu::switch_ttbr0(self.l0_pa);
    }

    pub fn l0_pa(&self) -> PhysAddr {
        self.l0_pa
    }

    pub fn map_anonymous(&mut self, pages: usize) -> Result<usize, SysError> {
        let size = pages.checked_mul(PAGE_SIZE).ok_or(SysError::OutOfMemory)?;
        let base_va = self.next_mmap_va;
        let end_va = base_va.checked_add(size).ok_or(SysError::OutOfMemory)?;

        let mut new_frames = Vec::with_capacity(pages);
        for _ in 0..pages {
            match frame::alloc_frame() {
                Some(pa) => new_frames.push(pa),
                None => {
                    for pa in new_frames {
                        frame::dealloc_frame(pa);
                    }
                    return Err(SysError::OutOfMemory);
                }
            }
        }

        for (i, pa) in new_frames.into_iter().enumerate() {
            self.owned_frames.push(pa);
            self.map_page(VirtAddr::new(base_va + i * PAGE_SIZE), pa, FLAGS_USER_DATA);
        }

        self.user_ranges.push((base_va, end_va));
        self.next_mmap_va = end_va;
        mmu::flush_tlb();
        Ok(base_va)
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        // 防御性断言：绝不能释放 CPU 当前正在使用的页表
        assert_ne!(
            mmu::current_ttbr0(),
            self.l0_pa,
            "Attempted to drop active AddressSpace!"
        );
        for pa in self.owned_frames.drain(..) {
            frame::dealloc_frame(pa);
        }
    }
}