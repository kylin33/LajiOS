use alloc::collections::VecDeque;
use core::fmt::{self, Write};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use core::sync::atomic::{AtomicUsize, Ordering};

use hal_aarch64::sync::SpinLock;

pub const PL011_BASE: usize = 0x0900_0000;
static UART_BASE: AtomicUsize = AtomicUsize::new(PL011_BASE);

pub fn set_base(base: usize) {
    UART_BASE.store(base, Ordering::Release);
}

#[inline]
pub fn base() -> usize {
    UART_BASE.load(Ordering::Acquire)
}

const UART_DR: usize = 0x00;
const UART_FR: usize = 0x18;
const UART_CR: usize = 0x30;
const UART_IMSC: usize = 0x38;
const UART_ICR: usize = 0x44;

const FR_RXFE: u32 = 1 << 4; // Receive FIFO empty
const FR_TXFF: u32 = 1 << 5; // Transmit FIFO full
const INT_RX_AND_RT: u32 = (1 << 4) | (1 << 6); // 接收中断 (RXIM) + 接收超时中断 (RTIM)

pub struct Pl011Uart {
    base: usize,
}

impl Pl011Uart {
    pub const fn new(base: usize) -> Self {
        Self { base }
    }

    pub fn write_byte(&self, byte: u8) {
        let dr = (self.base + UART_DR) as *mut u32;
        let fr = (self.base + UART_FR) as *const u32;
        unsafe {
            while (fr.read_volatile() & FR_TXFF) != 0 {}
            dr.write_volatile(byte as u32);
        }
    }

    pub fn set_base(&mut self, base: usize) {
        self.base = base;
    }
}

impl Write for Pl011Uart {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
        Ok(())
    }
}

struct RxState {
    buf: VecDeque<u8>,
    waker: Option<Waker>,
}

impl RxState {
    const fn new() -> Self {
        Self {
            buf: VecDeque::new(),
            waker: None,
        }
    }
}

static RX_STATE: SpinLock<RxState> = SpinLock::new(RxState::new());

pub fn init_rx_irq() {
    let base = base();
    unsafe {
        ((base + UART_CR) as *mut u32).write_volatile((1 << 0) | (1 << 8) | (1 << 9));
        ((base + UART_ICR) as *mut u32).write_volatile(INT_RX_AND_RT);
        ((base + UART_IMSC) as *mut u32).write_volatile(INT_RX_AND_RT);
    }
}

pub fn handle_irq() {
    let base = base();
    let fr = (base + UART_FR) as *const u32;
    let dr = (base + UART_DR) as *const u32;
    let icr = (base + UART_ICR) as *mut u32;

    let waker = {
        let mut rx = RX_STATE.lock();
        unsafe {
            // 先清中断标志，再检查并排空寄存器：
            // - 若在清 ICR 前有字节到达，本轮循环必会将其读出；
            // - 若在确认 FR_RXFE==1 之后有新字节到达，后续不再写 ICR，硬件会立即重新触发 IRQ。
            loop {
                icr.write_volatile(INT_RX_AND_RT);
                if (fr.read_volatile() & FR_RXFE) != 0 {
                    break;
                }
                while (fr.read_volatile() & FR_RXFE) == 0 {
                    let byte = (dr.read_volatile() & 0xFF) as u8;
                    rx.buf.push_back(byte);
                }
            }
        }
        rx.waker.take()
    };

    if let Some(w) = waker {
        w.wake();
    }
}

/// 异步读取一个字节的 Future
pub fn read_byte() -> RxByteFuture {
    RxByteFuture
}

pub struct RxByteFuture;

impl Future for RxByteFuture {
    type Output = u8;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut rx = RX_STATE.lock();
        if let Some(byte) = rx.buf.pop_front() {
            Poll::Ready(byte)
        } else {
            rx.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// 非阻塞尝试从接收缓冲区读取一个字节
pub fn try_read_byte() -> Option<u8> {
    RX_STATE.lock().buf.pop_front()
}