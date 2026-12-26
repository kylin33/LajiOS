use crate::virtio_blk::{BlockDevice, SECTOR_SIZE};

/// 基于内存切片的可写块设备（用于无 VirtIO / 早期真机启动）
pub struct RamDisk {
    buf: &'static mut [u8],
}

impl RamDisk {
    /// # Safety
    /// `base..base + len` 必须是内核可写、生命周期为 `'static` 的独占内存区间，
    /// 且 `len` 为 `SECTOR_SIZE` (512) 的整数倍。
    pub unsafe fn from_raw_parts(base: usize, len: usize) -> Option<Self> {
        if len == 0 || (len % SECTOR_SIZE) != 0 {
            return None;
        }
        let buf = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, len) };
        Some(Self { buf })
    }

    pub fn base_addr(&self) -> usize {
        self.buf.as_ptr() as usize
    }

    fn checked_range(&self, start_sector: u64, len: usize) -> Result<(usize, usize), &'static str> {
        if len == 0 || (len % SECTOR_SIZE) != 0 {
            return Err("Invalid RamDisk I/O length (must be non-zero multiple of 512)");
        }
        let offset = (start_sector as usize)
            .checked_mul(SECTOR_SIZE)
            .ok_or("RamDisk sector offset overflow")?;
        let end = offset
            .checked_add(len)
            .ok_or("RamDisk sector range overflow")?;
        if end > self.buf.len() {
            return Err("RamDisk sector out of range");
        }
        Ok((offset, end))
    }
}

impl BlockDevice for RamDisk {
    fn capacity_sectors(&self) -> u64 {
        (self.buf.len() / SECTOR_SIZE) as u64
    }

    fn read_sector(&mut self, sector: u64, buf: &mut [u8; SECTOR_SIZE]) -> Result<(), &'static str> {
        self.read_sectors(sector, buf)
    }

    fn write_sector(&mut self, sector: u64, buf: &[u8; SECTOR_SIZE]) -> Result<(), &'static str> {
        self.write_sectors(sector, buf)
    }

    fn read_sectors(&mut self, start_sector: u64, buf: &mut [u8]) -> Result<(), &'static str> {
        let (start, end) = self.checked_range(start_sector, buf.len())?;
        buf.copy_from_slice(&self.buf[start..end]);
        Ok(())
    }

    fn write_sectors(&mut self, start_sector: u64, buf: &[u8]) -> Result<(), &'static str> {
        let (start, end) = self.checked_range(start_sector, buf.len())?;
        self.buf[start..end].copy_from_slice(buf);
        Ok(())
    }
}