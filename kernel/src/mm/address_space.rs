use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use hal_aarch64::mmu::{
    self, FLAGS_USER_CODE, FLAGS_USER_DATA, FLAGS_USER_NONE, FLAGS_USER_RODATA, PAGE_SIZE,
    PageTable, PhysAddr, VirtAddr,
};
use lajios_abi::{ProtFlags, SysError};

use crate::mm::{self, frame};

const USER_MMAP_BASE: usize = 0x9000_0000;

#[derive(Clone, Debug)]
pub struct Vma {
    pub start: usize,
    pub end: usize,
    pub prot: ProtFlags,
    pub lazy: bool,
}

fn prot_to_mmu_flags(prot: ProtFlags) -> Result<u64, SysError> {
    // 严格执行 W^X：禁止同时可写与可执行
    if prot.contains(ProtFlags::WRITE) && prot.contains(ProtFlags::EXEC) {
        return Err(SysError::PermissionDenied);
    }
    if prot.contains(ProtFlags::WRITE) {
        Ok(FLAGS_USER_DATA)
    } else if prot.contains(ProtFlags::EXEC) {
        Ok(FLAGS_USER_CODE)
    } else if prot.contains(ProtFlags::READ) {
        Ok(FLAGS_USER_RODATA)
    } else {
        Ok(FLAGS_USER_NONE)
    }
}

/// 每个用户进程独享的虚拟地址空间（VMA + 按需分页 + 自动回收）
pub struct AddressSpace {
    l0_pa: PhysAddr,
    pt_frames: Vec<PhysAddr>,
    mapped_pages: BTreeMap<usize, PhysAddr>,
    vmas: Vec<Vma>,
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
            pt_frames: alloc::vec![l0_pa, l1_pa],
            mapped_pages: BTreeMap::new(),
            vmas: Vec::new(),
            next_mmap_va: USER_MMAP_BASE,
        }
    }

    /// 分配一页物理页帧（由后续 map_page 纳入 mapped_pages 追踪）
    pub fn alloc_frame(&mut self) -> PhysAddr {
        frame::alloc_frame().expect("OOM allocating user frame")
    }

    /// 映射单个 4 KiB 用户页，并分别追踪数据页与按需创建的中间级页表 (L2/L3)
    pub fn map_page(&mut self, va: VirtAddr, pa: PhysAddr, flags: u64) {
        assert!(
            va.as_usize() >= 0x8000_0000,
            "Refusing to map user page into shared kernel region: {:#x}",
            va.as_usize()
        );
        self.mapped_pages.entry(va.as_usize()).or_insert(pa);
        let root = unsafe { &mut *(self.l0_pa.as_usize() as *mut PageTable) };
        let pt_frames = &mut self.pt_frames;
        mmu::map_4k(root, va, pa, flags, || {
            let table_pa = frame::alloc_frame()?;
            pt_frames.push(table_pa);
            Some(table_pa)
        });
    }

    /// 兼容 ELF/栈预映射区域登记（非 lazy）
    pub fn add_user_range(&mut self, start: usize, end: usize) {
        self.vmas.push(Vma {
            start,
            end,
            prot: ProtFlags::READ | ProtFlags::WRITE,
            lazy: false,
        });
    }

    pub fn l0_pa(&self) -> PhysAddr {
        self.l0_pa
    }

    /// 匿名按需映射：仅保留虚拟地址区间并记录 VMA，不立即分配物理页帧
    pub fn map_anonymous(&mut self, pages: usize) -> Result<usize, SysError> {
        let size = pages.checked_mul(PAGE_SIZE).ok_or(SysError::OutOfMemory)?;
        let base_va = self.next_mmap_va;
        let end_va = base_va.checked_add(size).ok_or(SysError::OutOfMemory)?;

        self.vmas.push(Vma {
            start: base_va,
            end: end_va,
            prot: ProtFlags::READ | ProtFlags::WRITE,
            lazy: true,
        });
        self.next_mmap_va = end_va;
        Ok(base_va)
    }

    /// 为单个 lazy VMA 页按需分配物理页并建立映射
    fn fault_in_page(&mut self, page_va: usize, prot: ProtFlags) -> Result<(), SysError> {
        if self.mapped_pages.contains_key(&page_va) {
            return Ok(());
        }
        let flags = prot_to_mmu_flags(prot)?;
        let pa = frame::alloc_frame().ok_or(SysError::OutOfMemory)?;
        self.map_page(VirtAddr::new(page_va), pa, flags);
        mmu::flush_tlb();
        Ok(())
    }

    /// 处理 EL0 缺页异常：合法的 lazy VMA 触发按需分配并返回 true；越权/越界返回 false
    pub fn handle_page_fault(&mut self, far: usize, is_write: bool, is_exec: bool) -> bool {
        let page_va = far & !(PAGE_SIZE - 1);
        let Some(vma) = self.vmas.iter().find(|v| far >= v.start && far < v.end).cloned() else {
            return false;
        };

        if !vma.lazy {
            return false;
        }
        if is_write && !vma.prot.contains(ProtFlags::WRITE) {
            return false;
        }
        if is_exec && !vma.prot.contains(ProtFlags::EXEC) {
            return false;
        }
        if !is_write && !is_exec && !vma.prot.contains(ProtFlags::READ) {
            return false;
        }

        self.fault_in_page(page_va, vma.prot).is_ok()
    }

    /// 校验用户态缓冲区是否完全落在合法 VMA 内且满足权限；若是 lazy 页则预先分配映射
    pub fn ensure_user_range(&mut self, ptr: usize, len: usize, need_write: bool) -> bool {
        if len == 0 {
            return true;
        }
        let Some(end) = ptr.checked_add(len) else {
            return false;
        };

        let mut cur = ptr & !(PAGE_SIZE - 1);
        let end_page = (end + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        let req_prot = if need_write {
            ProtFlags::WRITE
        } else {
            ProtFlags::READ
        };

        while cur < end_page {
            let Some(vma) = self.vmas.iter().find(|v| cur >= v.start && cur < v.end).cloned() else {
                return false;
            };
            if !vma.prot.contains(req_prot) {
                return false;
            }
            if vma.lazy && !self.mapped_pages.contains_key(&cur) {
                if self.fault_in_page(cur, vma.prot).is_err() {
                    return false;
                }
            }
            cur += PAGE_SIZE;
        }
        true
    }

    /// 解除 [addr, addr + len) 区间映射（支持 VMA 拆分），立即回收物理页并跨核刷 TLB
    pub fn munmap(&mut self, addr: usize, len: usize) -> Result<(), SysError> {
        if (addr & (PAGE_SIZE - 1)) != 0 || len == 0 {
            return Err(SysError::InvalidArg);
        }
        let aligned_len = (len + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        let req_end = addr.checked_add(aligned_len).ok_or(SysError::InvalidArg)?;

        let mut new_vmas = Vec::with_capacity(self.vmas.len() + 1);
        let mut unmapped_any = false;
        let mut pages_to_unmap = Vec::new();

        for vma in self.vmas.drain(..) {
            if vma.end <= addr || vma.start >= req_end {
                new_vmas.push(vma);
                continue;
            }
            // 不允许解除核心 ELF/栈以外的非 lazy 区域，或按需放行全部用户区间
            unmapped_any = true;
            if vma.start < addr {
                new_vmas.push(Vma {
                    start: vma.start,
                    end: addr,
                    prot: vma.prot,
                    lazy: vma.lazy,
                });
            }
            let cut_start = vma.start.max(addr);
            let cut_end = vma.end.min(req_end);
            let mut p = cut_start;
            while p < cut_end {
                pages_to_unmap.push(p);
                p += PAGE_SIZE;
            }
            if vma.end > req_end {
                new_vmas.push(Vma {
                    start: req_end,
                    end: vma.end,
                    prot: vma.prot,
                    lazy: vma.lazy,
                });
            }
        }
        self.vmas = new_vmas;

        if !unmapped_any {
            return Err(SysError::NotFound);
        }

        let root = unsafe { &mut *(self.l0_pa.as_usize() as *mut PageTable) };
        for page_va in pages_to_unmap {
            if let Some(pa) = mmu::unmap_4k(root, VirtAddr::new(page_va)) {
                self.mapped_pages.remove(&page_va);
                frame::dealloc_frame(pa);
            }
        }
        mmu::flush_tlb();
        Ok(())
    }

    /// 修改 [addr, addr + len) 区间权限（支持 VMA 拆分与 W^X 强制检查）并跨核刷 TLB
    pub fn mprotect(&mut self, addr: usize, len: usize, new_prot: ProtFlags) -> Result<(), SysError> {
        if (addr & (PAGE_SIZE - 1)) != 0 || len == 0 {
            return Err(SysError::InvalidArg);
        }
        let mmu_flags = prot_to_mmu_flags(new_prot)?;
        let aligned_len = (len + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        let req_end = addr.checked_add(aligned_len).ok_or(SysError::InvalidArg)?;

        let mut new_vmas = Vec::with_capacity(self.vmas.len() + 2);
        let mut modified_any = false;
        let mut pages_to_update = Vec::new();

        for vma in self.vmas.drain(..) {
            if vma.end <= addr || vma.start >= req_end {
                new_vmas.push(vma);
                continue;
            }
            modified_any = true;
            if vma.start < addr {
                new_vmas.push(Vma {
                    start: vma.start,
                    end: addr,
                    prot: vma.prot,
                    lazy: vma.lazy,
                });
            }
            let mid_start = vma.start.max(addr);
            let mid_end = vma.end.min(req_end);
            new_vmas.push(Vma {
                start: mid_start,
                end: mid_end,
                prot: new_prot,
                lazy: vma.lazy,
            });
            let mut p = mid_start;
            while p < mid_end {
                pages_to_update.push(p);
                p += PAGE_SIZE;
            }
            if vma.end > req_end {
                new_vmas.push(Vma {
                    start: req_end,
                    end: vma.end,
                    prot: vma.prot,
                    lazy: vma.lazy,
                });
            }
        }
        self.vmas = new_vmas;

        if !modified_any {
            return Err(SysError::NotFound);
        }

        let root = unsafe { &mut *(self.l0_pa.as_usize() as *mut PageTable) };
        for page_va in pages_to_update {
            mmu::update_flags_4k(root, VirtAddr::new(page_va), mmu_flags);
        }
        mmu::flush_tlb();
        Ok(())
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        assert_ne!(
            mmu::current_ttbr0(),
            self.l0_pa,
            "Attempted to drop active AddressSpace!"
        );
        for (_, pa) in core::mem::take(&mut self.mapped_pages) {
            frame::dealloc_frame(pa);
        }
        for pa in self.pt_frames.drain(..) {
            frame::dealloc_frame(pa);
        }
    }
}