use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use hal_aarch64::sync::SpinLock;
use lajios_abi::SysError;

use crate::wait_queue::WaitQueue;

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

pub struct ChannelEndpoint {
    inner: Arc<SpinLock<ChannelInner>>,
    waiters: Arc<WaitQueue>,
    side: Side,
}

impl ChannelEndpoint {
    pub fn send(&self, data: &[u8]) -> Result<usize, SysError> {
        {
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
        }
        self.waiters.wake_all();
        Ok(data.len())
    }

    pub fn recv(&self, buf: &mut [u8]) -> Result<usize, SysError> {
        self.waiters.wait_until(|| {
            let mut guard = self.inner.lock();
            let inner = &mut *guard;
            let (queue, peer_closed) = match self.side {
                Side::A => (&mut inner.b_to_a, inner.b_closed),
                Side::B => (&mut inner.a_to_b, inner.a_closed),
            };

            if let Some(mut msg) = queue.pop_front() {
                if msg.len() <= buf.len() {
                    let n = msg.len();
                    buf[..n].copy_from_slice(&msg);
                    Some(Ok(n))
                } else {
                    let n = buf.len();
                    buf.copy_from_slice(&msg[..n]);
                    msg.drain(..n);
                    queue.push_front(msg);
                    Some(Ok(n))
                }
            } else if peer_closed {
                Some(Err(SysError::PeerClosed))
            } else {
                None
            }
        })
    }
}

impl Drop for ChannelEndpoint {
    fn drop(&mut self) {
        {
            let mut inner = self.inner.lock();
            match self.side {
                Side::A => inner.a_closed = true,
                Side::B => inner.b_closed = true,
            }
        }
        self.waiters.wake_all();
    }
}

pub fn create_pair() -> (Arc<ChannelEndpoint>, Arc<ChannelEndpoint>) {
    let inner = Arc::new(SpinLock::new(ChannelInner {
        a_to_b: VecDeque::new(),
        b_to_a: VecDeque::new(),
        a_closed: false,
        b_closed: false,
    }));
    let waiters = Arc::new(WaitQueue::new());

    (
        Arc::new(ChannelEndpoint {
            inner: Arc::clone(&inner),
            waiters: Arc::clone(&waiters),
            side: Side::A,
        }),
        Arc::new(ChannelEndpoint {
            inner,
            waiters,
            side: Side::B,
        }),
    )
}