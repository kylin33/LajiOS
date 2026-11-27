use core::fmt::{self, Write};

pub const PL011_BASE: usize = 0x0900_0000;

pub struct Pl011Uart {
    base: usize,
}

impl Pl011Uart {
    pub const fn new(base: usize) -> Self {
        Self { base }
    }

    pub fn write_byte(&self, byte: u8) {
        let dr = self.base as *mut u32;
        let fr = (self.base + 0x18) as *const u32;
        unsafe {
            while (fr.read_volatile() & (1 << 5)) != 0 {}
            dr.write_volatile(byte as u32);
        }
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