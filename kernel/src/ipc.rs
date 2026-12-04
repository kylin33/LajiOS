use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use hal_aarch64::sync::SpinLock;
use lajios_abi::SysError;

use crate::task;

#[derive(Copy, Clone)]
enum Side {
    A,
    B,
}

struct ChannelInner {
    a_to_b: VecDeque<Vec<u8>>,
    b_to_a: VecDeque<Vec<u8>>,
    a_closed: bool,
    b_closed: bool,
}

/// 双向消息通道的一个端点；Drop 时自动标记本端关闭，唤醒/通知对端
pub struct ChannelEndpoint {
    inner: Arc<SpinLock<ChannelInner>>,
    side: Side,
}

impl ChannelEndpoint {
    pub fn send(&self, data: &[u8]) -> Result<usize, SysError> {
        let mut inner = self.inner.lock();
        let peer_closed = match self.side {
            Side::A => inner.b_closed,
            Side::B => inner.a_closed,
        };
        if peer_closed {
            return Err(SysError::PeerClosed);
        }

        let queue = match self.side {
            Side::A => &mut inner.a_to_b,
            Side::B => &mut inner.b_to_a,
        };
        queue.push_back(data.to_vec());
        Ok(data.len())
    }

    pub fn recv(&self, buf: &mut [u8]) -> Result<usize, SysError> {
        loop {
            {
                let mut guard = self.inner.lock();
                let inner: &mut ChannelInner = &mut *guard; // 只调用一次 deref_mut

                // 变成真实 &mut ChannelInner 后，编译器就能看穿结构体内部，允许字段拆借：
                let (queue, peer_closed) = match self.side {
                    Side::A => (&mut inner.b_to_a, inner.b_closed),
                    Side::B => (&mut inner.a_to_b, inner.a_closed),
                };

                if let Some(msg) = queue.pop_front() {
                    let n = msg.len().min(buf.len());
                    buf[..n].copy_from_slice(&msg[..n]);
                    return Ok(n);
                }
                if peer_closed {
                    return Err(SysError::PeerClosed);
                }
            }
            // 释放通道锁后让出 CPU，等待对端进程发送消息或关闭
            task::yield_now();
        }
    }
}

impl Drop for ChannelEndpoint {
    fn drop(&mut self) {
        let mut inner = self.inner.lock();
        match self.side {
            Side::A => inner.a_closed = true,
            Side::B => inner.b_closed = true,
        }
    }
}

/// 创建一对相连的双向 IPC 通道端点
pub fn create_pair() -> (Arc<ChannelEndpoint>, Arc<ChannelEndpoint>) {
    let inner = Arc::new(SpinLock::new(ChannelInner {
        a_to_b: VecDeque::new(),
        b_to_a: VecDeque::new(),
        a_closed: false,
        b_closed: false,
    }));

    (
        Arc::new(ChannelEndpoint {
            inner: Arc::clone(&inner),
            side: Side::A,
        }),
        Arc::new(ChannelEndpoint {
            inner,
            side: Side::B,
        }),
    )
}