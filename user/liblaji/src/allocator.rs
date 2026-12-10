use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::mem::{align_of, size_of};
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

const PAGE_SIZE: usize = 4096;
const MIN_GROW_SIZE: usize = 64 * 1024; // 每次向内核批量申请 64 KiB，减少 syscall 次数

#[repr(C)]
struct FreeBlock {
    size: usize,
    next: *mut FreeBlock,
}

const MIN_BLOCK_SIZE: usize = size_of::<FreeBlock>();
const MIN_ALIGN: usize = align_of::<FreeBlock>();

fn align_up(addr: usize, align: usize) -> usize {
    (addr + align - 1) & !(align - 1)
}

struct FreeListHeap {
    head: *mut FreeBlock,
}

impl FreeListHeap {
    const fn new() -> Self {
        Self { head: null_mut() }
    }

    /// 按地址有序插入空闲块，并与相邻块合并
    unsafe fn add_free_region(&mut self, addr: usize, size: usize) {
        if size < MIN_BLOCK_SIZE {
            return;
        }
        let new_node = addr as *mut FreeBlock;
        let mut prev: *mut FreeBlock = null_mut();
        let mut curr = self.head;

        while !curr.is_null() && (curr as usize) < addr {
            prev = curr;
            curr = unsafe { (*curr).next };
        }

        unsafe {
             (*new_node).size = size;
            (*new_node).next = curr;
        }

        if prev.is_null() {
            self.head = new_node;
        } else {
            unsafe { (*prev).next = new_node };
        }

        // 与后继块合并
        if !curr.is_null() && addr + size == curr as usize {
            unsafe {
                (*new_node).size += (*curr).size;
                (*new_node).next = (*curr).next;
            }
        }

        // 与前驱块合并
        if !prev.is_null() {
            let prev_end = prev as usize + unsafe { (*prev).size };
            if prev_end == addr {
                unsafe {
                    (*prev).size += (*new_node).size;
                    (*prev).next = (*new_node).next;
                }
            }
        }
    }

    unsafe fn alloc_from_list(&mut self, req_size: usize, req_align: usize) -> *mut u8 {
        let mut prev: *mut FreeBlock = null_mut();
        let mut curr = self.head;

        while !curr.is_null() {
            let block_start = curr as usize;
            let block_size = unsafe { (*curr).size };
            let block_end = block_start + block_size;
            let next = unsafe { (*curr).next };

            let mut alloc_start = align_up(block_start, req_align);
            if alloc_start > block_start && alloc_start - block_start < MIN_BLOCK_SIZE {
                alloc_start = align_up(block_start + MIN_BLOCK_SIZE, req_align);
            }

            if let Some(alloc_end) = alloc_start.checked_add(req_size) {
                if alloc_end <= block_end {
                    // 先从链表摘下当前块
                    if prev.is_null() {
                        self.head = next;
                    } else {
                        unsafe { (*prev).next = next };
                    }

                    // 归还前端对齐产生的剩余空隙
                    let front_pad = alloc_start - block_start;
                    if front_pad >= MIN_BLOCK_SIZE {
                        unsafe { self.add_free_region(block_start, front_pad) };
                    }

                    // 归还尾部剩余空间
                    let back_rem = block_end - alloc_end;
                    if back_rem >= MIN_BLOCK_SIZE {
                        unsafe { self.add_free_region(alloc_end, back_rem) };
                    }

                    return alloc_start as *mut u8;
                }
            }

            prev = curr;
            curr = next;
        }

        null_mut()
    }

    unsafe fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let req_size = align_up(layout.size().max(MIN_BLOCK_SIZE), MIN_ALIGN);
        let req_align = layout.align().max(MIN_ALIGN);

        let ptr = unsafe { self.alloc_from_list(req_size, req_align) };
        if !ptr.is_null() {
            return ptr;
        }

        // 空闲链表不足，通过 SYS_MMAP 向内核扩容
        let grow_need = req_size
            .saturating_add(req_align)
            .saturating_add(MIN_BLOCK_SIZE)
            .max(MIN_GROW_SIZE);
        let grow_bytes = align_up(grow_need, PAGE_SIZE);

        let Ok(va) = crate::mmap(grow_bytes) else {
            return null_mut();
        };

        unsafe {
            self.add_free_region(va as usize, grow_bytes);
            self.alloc_from_list(req_size, req_align)
        }
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8, layout: Layout) {
        let req_size = align_up(layout.size().max(MIN_BLOCK_SIZE), MIN_ALIGN);
        unsafe { self.add_free_region(ptr as usize, req_size) };
    }
}

pub struct UserAllocator {
    lock: AtomicBool,
    heap: UnsafeCell<FreeListHeap>,
}

unsafe impl Sync for UserAllocator {}

impl UserAllocator {
    pub const fn new() -> Self {
        Self {
            lock: AtomicBool::new(false),
            heap: UnsafeCell::new(FreeListHeap::new()),
        }
    }

    fn with_lock<R>(&self, f: impl FnOnce(&mut FreeListHeap) -> R) -> R {
        while self
            .lock
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        let res = f(unsafe { &mut *self.heap.get() });
        self.lock.store(false, Ordering::Release);
        res
    }
}

unsafe impl GlobalAlloc for UserAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.with_lock(|heap| unsafe { heap.alloc(layout) })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.with_lock(|heap| unsafe { heap.dealloc(ptr, layout) });
    }
}

#[global_allocator]
static ALLOCATOR: UserAllocator = UserAllocator::new();