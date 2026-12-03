use alloc::vec::Vec;

use hal_aarch64::mmu::{PAGE_SIZE, PhysAddr};
use hal_aarch64::sync::SpinLock;

struct FrameAllocator {
    next: usize,
    end: usize,
    in_use: usize,
    recycled: Vec<PhysAddr>,
}

impl FrameAllocator {
    const fn empty() -> Self {
        Self {
            next: 0,
            end: 0,
            in_use: 0,
            recycled: Vec::new(),
        }
    }

    fn init(&mut self, start: PhysAddr, end: PhysAddr) {
        self.next = start.align_up().as_usize();
        self.end = end.as_usize();
    }

    fn alloc(&mut self) -> Option<PhysAddr> {
        let addr = if let Some(pa) = self.recycled.pop() {
            pa.as_usize()
        } else {
            if self.next + PAGE_SIZE > self.end {
                return None;
            }
            let a = self.next;
            self.next += PAGE_SIZE;
            a
        };

        self.in_use += 1;
        unsafe {
            core::ptr::write_bytes(addr as *mut u8, 0, PAGE_SIZE);
        }
        Some(PhysAddr::new(addr))
    }

    fn dealloc(&mut self, pa: PhysAddr) {
        debug_assert_eq!(pa.as_usize() % PAGE_SIZE, 0);
        self.in_use -= 1;
        self.recycled.push(pa);
    }

    fn alloc_contiguous(&mut self, pages: usize) -> Option<PhysAddr> {
        let total_size = pages.checked_mul(PAGE_SIZE)?;
        if self.next.checked_add(total_size)? > self.end {
            return None;
        }
        let addr = self.next;
        self.next += total_size;
        self.in_use += pages;
        unsafe {
            core::ptr::write_bytes(addr as *mut u8, 0, total_size);
        }
        Some(PhysAddr::new(addr))
    }

    /// 返回 (当前占用页数, 回收池空闲页数, 尚未分配的剩余页数)
    fn stats(&self) -> (usize, usize, usize) {
        let remaining_bump = (self.end.saturating_sub(self.next)) / PAGE_SIZE;
        (self.in_use, self.recycled.len(), remaining_bump)
    }
}

static FRAME_ALLOCATOR: SpinLock<FrameAllocator> = SpinLock::new(FrameAllocator::empty());

pub fn init(start: PhysAddr, end: PhysAddr) {
    FRAME_ALLOCATOR.lock().init(start, end);
}

pub fn alloc_frame() -> Option<PhysAddr> {
    FRAME_ALLOCATOR.lock().alloc()
}

pub fn dealloc_frame(pa: PhysAddr) {
    FRAME_ALLOCATOR.lock().dealloc(pa);
}

pub fn alloc_contiguous(pages: usize) -> Option<PhysAddr> {
    FRAME_ALLOCATOR.lock().alloc_contiguous(pages)
}

pub fn stats() -> (usize, usize, usize) {
    FRAME_ALLOCATOR.lock().stats()
}