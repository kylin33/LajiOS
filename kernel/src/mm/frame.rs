use hal_aarch64::mmu::{PAGE_SIZE, PhysAddr};
use hal_aarch64::sync::SpinLock;

struct BumpFrameAllocator {
    next: usize,
    end: usize,
}

impl BumpFrameAllocator {
    const fn empty() -> Self {
        Self { next: 0, end: 0 }
    }

    fn init(&mut self, start: PhysAddr, end: PhysAddr) {
        self.next = start.align_up().as_usize();
        self.end = end.as_usize();
    }

    fn alloc(&mut self) -> Option<PhysAddr> {
        if self.next + PAGE_SIZE > self.end {
            return None;
        }
        let addr = self.next;
        self.next += PAGE_SIZE;

        // 分配出的页帧必须清零，防止残留垃圾数据被 MMU 当作有效页表项
        unsafe {
            core::ptr::write_bytes(addr as *mut u8, 0, PAGE_SIZE);
        }
        Some(PhysAddr::new(addr))
    }

    fn alloc_contiguous(&mut self, pages: usize) -> Option<PhysAddr> {
        let total_size = pages.checked_mul(PAGE_SIZE)?;
        if self.next.checked_add(total_size)? > self.end {
            return None;
        }
        let addr = self.next;
        self.next += total_size;
        unsafe {
            core::ptr::write_bytes(addr as *mut u8, 0, total_size);
        }
        Some(PhysAddr::new(addr))
    }
}

static FRAME_ALLOCATOR: SpinLock<BumpFrameAllocator> =
    SpinLock::new(BumpFrameAllocator::empty());

pub fn init(start: PhysAddr, end: PhysAddr) {
    FRAME_ALLOCATOR.lock().init(start, end);
}

pub fn alloc_frame() -> Option<PhysAddr> {
    FRAME_ALLOCATOR.lock().alloc()
}

pub fn alloc_contiguous(pages: usize) -> Option<PhysAddr> {
    FRAME_ALLOCATOR.lock().alloc_contiguous(pages)
}