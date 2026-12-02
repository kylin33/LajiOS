use core::alloc::{GlobalAlloc, Layout};
use core::mem::{align_of, size_of};
use core::ptr::{self, NonNull};

use hal_aarch64::sync::SpinLock;

struct ListNode {
    size: usize,
    next: Option<NonNull<ListNode>>,
}

struct LinkedListAllocator {
    /// 哨兵头节点（size 恒为 0，不参与合并）
    head: ListNode,
}

// 堆分配器内部仅由 SpinLock 保护访问，满足跨核/跨中断安全发送
unsafe impl Send for LinkedListAllocator {}

impl LinkedListAllocator {
    const fn new() -> Self {
        Self {
            head: ListNode {
                size: 0,
                next: None,
            },
        }
    }

    /// 用一段已映射的连续内存 [heap_start, heap_start + heap_size) 初始化堆
    unsafe fn init(&mut self, heap_start: usize, heap_size: usize) {
        let start = align_up(heap_start, align_of::<ListNode>());
        let end = heap_start + heap_size;
        if end > start && (end - start) >= size_of::<ListNode>() {
            unsafe {
                self.add_free_region(start, end - start);
            }
        }
    }

    /// 按地址升序插入空闲块，并自动与前后相邻空闲块合并
    unsafe fn add_free_region(&mut self, addr: usize, size: usize) {
        debug_assert_eq!(align_up(addr, align_of::<ListNode>()), addr);
        debug_assert!(size >= size_of::<ListNode>());

        let mut prev = NonNull::from(&mut self.head);
        while let Some(next_ptr) = unsafe { prev.as_ref().next } {
            if next_ptr.as_ptr() as usize > addr {
                break;
            }
            prev = next_ptr;
        }

        let next = unsafe { prev.as_ref().next };

        // 将空闲块头部初始化为 ListNode 并挂入链表
        let mut new_node = NonNull::new(addr as *mut ListNode).unwrap();
        unsafe {
            new_node.as_ptr().write(ListNode { size, next });
            prev.as_mut().next = Some(new_node);
        }

        // 向后合并：new_node 紧挨着 next
        if let Some(next_ptr) = next {
            if addr + size == next_ptr.as_ptr() as usize {
                unsafe {
                    let next_node = next_ptr.as_ref();
                    new_node.as_mut().size += next_node.size;
                    new_node.as_mut().next = next_node.next;
                }
            }
        }

        // 向前合并：prev 紧挨着 new_node（跳过哨兵节点 head）
        let prev_addr = prev.as_ptr() as usize;
        let prev_size = unsafe { prev.as_ref().size };
        if prev_size > 0 && prev_addr + prev_size == addr {
            unsafe {
                let merged = new_node.as_ref();
                prev.as_mut().size += merged.size;
                prev.as_mut().next = merged.next;
            }
        }
    }

    /// 首次适配 (First-Fit) 查找并切分空闲块
    fn allocate(&mut self, layout: Layout) -> *mut u8 {
        let (size, align) = size_align(layout);
        let mut prev = NonNull::from(&mut self.head);

        while let Some(current) = unsafe { prev.as_ref().next } {
            let curr_addr = current.as_ptr() as usize;
            let curr_size = unsafe { current.as_ref().size };

            if let Some(alloc_start) = alloc_from_region(curr_addr, curr_size, size, align) {
                // 从链表摘下当前块
                let next = unsafe { current.as_ref().next };
                unsafe {
                    prev.as_mut().next = next;
                }

                // 如果头部因对齐产生了可回收空隙，归还链表
                if alloc_start > curr_addr {
                    unsafe {
                        self.add_free_region(curr_addr, alloc_start - curr_addr);
                    }
                }

                // 如果尾部有剩余空间，归还链表
                let alloc_end = alloc_start + size;
                let excess_size = (curr_addr + curr_size) - alloc_end;
                if excess_size > 0 {
                    unsafe {
                        self.add_free_region(alloc_end, excess_size);
                    }
                }

                return alloc_start as *mut u8;
            }
            prev = current;
        }

        ptr::null_mut()
    }

    fn deallocate(&mut self, ptr: *mut u8, layout: Layout) {
        let (size, _) = size_align(layout);
        unsafe {
            self.add_free_region(ptr as usize, size);
        }
    }

    /// 统计当前空闲总字节数与空闲块数量（用于观测碎片与合并效果）
    fn stats(&self) -> (usize, usize) {
        let mut free_bytes = 0;
        let mut blocks = 0;
        let mut curr = self.head.next;
        while let Some(node) = curr {
            let node_ref = unsafe { node.as_ref() };
            free_bytes += node_ref.size;
            blocks += 1;
            curr = node_ref.next;
        }
        (free_bytes, blocks)
    }
}

fn align_up(addr: usize, align: usize) -> usize {
    (addr + align - 1) & !(align - 1)
}

/// 保证每个分配块在释放时都足以容纳一个 ListNode
fn size_align(layout: Layout) -> (usize, usize) {
    let layout = layout
        .align_to(align_of::<ListNode>())
        .expect("adjusting alignment failed")
        .pad_to_align();
    let size = layout.size().max(size_of::<ListNode>());
    (size, layout.align())
}

fn alloc_from_region(
    region_start: usize,
    region_size: usize,
    size: usize,
    align: usize,
) -> Option<usize> {
    let region_end = region_start + region_size;
    let mut alloc_start = align_up(region_start, align);

    // 头部对齐空隙若放不下 ListNode，则向后再推一个对齐边界
    if alloc_start > region_start && (alloc_start - region_start) < size_of::<ListNode>() {
        alloc_start = align_up(region_start + size_of::<ListNode>(), align);
    }

    let alloc_end = alloc_start.checked_add(size)?;
    if alloc_end > region_end {
        return None;
    }

    // 尾部剩余空间若放不下 ListNode，跳过该块防止字节永久丢失
    let excess_size = region_end - alloc_end;
    if excess_size > 0 && excess_size < size_of::<ListNode>() {
        return None;
    }

    Some(alloc_start)
}

struct LockedHeap(SpinLock<LinkedListAllocator>);

#[global_allocator]
static ALLOCATOR: LockedHeap = LockedHeap(SpinLock::new(LinkedListAllocator::new()));

unsafe impl GlobalAlloc for LockedHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0.lock().allocate(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.0.lock().deallocate(ptr, layout);
    }
}

pub fn init(heap_start: usize, heap_size: usize) {
    unsafe {
        ALLOCATOR.0.lock().init(heap_start, heap_size);
    }
}

pub fn stats() -> (usize, usize) {
    ALLOCATOR.0.lock().stats()
}