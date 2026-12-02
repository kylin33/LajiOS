use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::task::Wake;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use hal_aarch64::cpu;
use hal_aarch64::sync::SpinLock;
use hal_aarch64::mmu::*;
use hal_aarch64::trap::TrapFrame;
use hal_aarch64::timer;

struct TaskWaker {
    task_id: usize,
    ready_queue: Arc<SpinLock<VecDeque<usize>>>,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let mut queue = self.ready_queue.lock();
        if !queue.contains(&self.task_id) {
            queue.push_back(self.task_id);
        }
    }
}

pub struct Executor {
    next_id: usize,
    tasks: BTreeMap<usize, Pin<Box<dyn Future<Output = ()> + Send + 'static>>>,
    waker_cache: BTreeMap<usize, Waker>,
    ready_queue: Arc<SpinLock<VecDeque<usize>>>,
}

impl Executor {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            tasks: BTreeMap::new(),
            waker_cache: BTreeMap::new(),
            ready_queue: Arc::new(SpinLock::new(VecDeque::new())),
        }
    }

    pub fn spawn(&mut self, future: impl Future<Output = ()> + Send + 'static) {
        let id = self.next_id;
        self.next_id += 1;
        self.tasks.insert(id, Box::pin(future));
        self.ready_queue.lock().push_back(id);
    }

    pub fn run(&mut self) -> ! {
        loop {
            while let Some(task_id) = self.ready_queue.lock().pop_front() {
                let Some(mut task) = self.tasks.remove(&task_id) else {
                    continue;
                };

                let waker = self.waker_cache.entry(task_id).or_insert_with(|| {
                    Waker::from(Arc::new(TaskWaker {
                        task_id,
                        ready_queue: Arc::clone(&self.ready_queue),
                    }))
                });

                let mut cx = Context::from_waker(waker);
                match task.as_mut().poll(&mut cx) {
                    Poll::Ready(()) => {
                        self.waker_cache.remove(&task_id);
                    }
                    Poll::Pending => {
                        self.tasks.insert(task_id, task);
                    }
                }
            }

            // 没有就绪协程时用 wfi 低功耗休眠，等待按键中断或时钟中断唤醒
            cpu::wait_for_interrupt();
        }
    }
}