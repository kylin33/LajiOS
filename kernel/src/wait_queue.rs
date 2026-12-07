use alloc::collections::VecDeque;

use hal_aarch64::cpu;
use hal_aarch64::sync::SpinLock;

use crate::task;

/// 事件驱动阻塞等待队列（支持中断上下文安全唤醒）
pub struct WaitQueue {
    waiters: SpinLock<VecDeque<u64>>,
}

impl WaitQueue {
    pub const fn new() -> Self {
        Self {
            waiters: SpinLock::new(VecDeque::new()),
        }
    }

    /// 在关中断保护下检查条件；未满足则原地表决进入阻塞态，避免 Lost Wakeup
    pub fn wait_until<T>(&self, mut check: impl FnMut() -> Option<T>) -> T {
        loop {
            let saved_daif = cpu::disable_irq_save();
            if let Some(val) = check() {
                cpu::restore_daif(saved_daif);
                return val;
            }

            let tid = task::current_id();
            {
                let mut q = self.waiters.lock();
                if !q.contains(&tid) {
                    q.push_back(tid);
                }
            }

            // 此时本地中断仍处于关闭状态，直到切换到下一个任务后由目标任务恢复 DAIF
            task::block_current();
            cpu::restore_daif(saved_daif);
        }
    }

    /// 唤醒队列中所有阻塞任务（无堆分配、无锁嵌套，可在 IRQ 中直接调用）
    pub fn wake_all(&self) {
        loop {
            let next_tid = self.waiters.lock().pop_front();
            match next_tid {
                Some(tid) => task::wake_task(tid),
                None => break,
            }
        }
    }
}