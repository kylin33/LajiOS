use alloc::collections::VecDeque;

use hal_aarch64::cpu;
use hal_aarch64::sync::SpinLock;

use crate::task;

/// 事件驱动阻塞等待队列（SMP 安全：先入队 + wake_pending 防跨核丢唤醒）
pub struct WaitQueue {
    waiters: SpinLock<VecDeque<u64>>,
}

impl WaitQueue {
    pub const fn new() -> Self {
        Self {
            waiters: SpinLock::new(VecDeque::new()),
        }
    }

    pub fn wait_until<T>(&self, mut check: impl FnMut() -> Option<T>) -> T {
        loop {
            let saved_daif = cpu::disable_irq_save();
            let tid = task::current_id();

            // 1. 先清除旧的 wake_pending 并登记到等待队列，再检查条件
            task::clear_wake_pending();
            {
                let mut q = self.waiters.lock();
                if !q.contains(&tid) {
                    q.push_back(tid);
                }
            }

            // 2. 条件满足则移除登记并立即返回
            if let Some(val) = check() {
                self.waiters.lock().retain(|&id| id != tid);
                cpu::restore_daif(saved_daif);
                return val;
            }

            // 3. 若步骤 1~2 间被其他核唤醒，block_current 会检测到 wake_pending 直接返回重检
            task::block_current();
            cpu::restore_daif(saved_daif);
        }
    }

    /// 唤醒队列中所有阻塞任务（无堆分配、无锁嵌套，可在 IRQ 中安全调用）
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