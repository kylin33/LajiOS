use core::sync::atomic::{Ordering, fence};

use hal_aarch64::mmu::PhysAddr;

pub const SECTOR_SIZE: usize = 512;
pub const MAX_IO_BYTES: usize = 4096;

/// 统一块设备接口（后续文件系统仅依赖此 Trait）
pub trait BlockDevice: Send + Sync {
    fn capacity_sectors(&self) -> u64;
    fn read_sector(&mut self, sector: u64, buf: &mut [u8; SECTOR_SIZE]) -> Result<(), &'static str>;
    fn write_sector(&mut self, sector: u64, buf: &[u8; SECTOR_SIZE]) -> Result<(), &'static str>;
    fn read_sectors(&mut self, start_sector: u64, buf: &mut [u8]) -> Result<(), &'static str>;
    fn write_sectors(&mut self, start_sector: u64, buf: &[u8]) -> Result<(), &'static str>;
}

// VirtIO-MMIO Modern (v2) 寄存器偏移
const REG_MAGIC: usize = 0x000;
const REG_VERSION: usize = 0x004;
const REG_DEVICE_ID: usize = 0x008;
const REG_DRIVER_FEATURES: usize = 0x020;
const REG_DRIVER_FEATURES_SEL: usize = 0x024;
const REG_QUEUE_SEL: usize = 0x030;
const REG_QUEUE_NUM_MAX: usize = 0x034;
const REG_QUEUE_NUM: usize = 0x038;
const REG_QUEUE_READY: usize = 0x044;
const REG_QUEUE_NOTIFY: usize = 0x050;
const REG_INTERRUPT_STATUS: usize = 0x060;
const REG_INTERRUPT_ACK: usize = 0x064;
const REG_STATUS: usize = 0x070;
const REG_QUEUE_DESC_LOW: usize = 0x080;
const REG_QUEUE_DESC_HIGH: usize = 0x084;
const REG_QUEUE_DRIVER_LOW: usize = 0x090;
const REG_QUEUE_DRIVER_HIGH: usize = 0x094;
const REG_QUEUE_DEVICE_LOW: usize = 0x0a0;
const REG_QUEUE_DEVICE_HIGH: usize = 0x0a4;
const REG_CONFIG: usize = 0x100;

const VIRTIO_MAGIC: u32 = 0x7472_6976; // "virt"
const VIRTIO_DEV_BLK: u32 = 2;

const STATUS_ACK: u32 = 1;
const STATUS_DRIVER: u32 = 2;
const STATUS_DRIVER_OK: u32 = 4;
const STATUS_FEATURES_OK: u32 = 8;

const QUEUE_SIZE: usize = 16;
const VIRTQ_DESC_F_NEXT: u16 = 1;
const VIRTQ_DESC_F_WRITE: u16 = 2;

const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;

#[repr(C)]
struct VirtqDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C)]
struct VirtqAvail {
    flags: u16,
    idx: u16,
    ring: [u16; QUEUE_SIZE],
    used_event: u16,
}

#[repr(C)]
struct VirtqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C)]
struct VirtqUsed {
    flags: u16,
    idx: u16,
    ring: [VirtqUsedElem; QUEUE_SIZE],
    avail_event: u16,
}

#[repr(C)]
struct VirtioBlkReqHeader {
    req_type: u32,
    reserved: u32,
    sector: u64,
}

pub struct VirtioBlk {
    base: usize,
    capacity_sectors: u64,
    queue_pa: usize,
    meta_pa: usize,
    data_pa: usize,
    avail_idx: u16,
    last_used_idx: u16,
}

// 由内核 SpinLock 独占保护
unsafe impl Send for VirtioBlk {}
unsafe impl Sync for VirtioBlk {}

impl VirtioBlk {
    #[inline]
    fn read_reg(&self, off: usize) -> u32 {
        unsafe { ((self.base + off) as *const u32).read_volatile() }
    }

    #[inline]
    fn write_reg(&self, off: usize, val: u32) {
        unsafe { ((self.base + off) as *mut u32).write_volatile(val) }
    }

    /// 探测指定 MMIO 基址是否为 VirtIO-blk v2 设备并完成初始化
    pub fn probe(
        base: usize,
        mut alloc_frame: impl FnMut() -> Option<PhysAddr>,
    ) -> Result<Self, &'static str> {
        let magic = unsafe { ((base + REG_MAGIC) as *const u32).read_volatile() };
        let version = unsafe { ((base + REG_VERSION) as *const u32).read_volatile() };
        let device_id = unsafe { ((base + REG_DEVICE_ID) as *const u32).read_volatile() };

        if magic != VIRTIO_MAGIC || version != 2 || device_id != VIRTIO_DEV_BLK {
            return Err("Not a VirtIO-blk v2 device");
        }

        let queue_pa = alloc_frame().ok_or("OOM allocating VirtQueue frame")?.as_usize();
        let meta_pa = alloc_frame().ok_or("OOM allocating DMA meta frame")?.as_usize();
        let data_pa = alloc_frame().ok_or("OOM allocating DMA data frame")?.as_usize();

        let mut dev = Self {
            base,
            capacity_sectors: 0,
            queue_pa,
            meta_pa,
            data_pa,
            avail_idx: 0,
            last_used_idx: 0,
        };

        // 1. 复位设备并确认驱动接管
        dev.write_reg(REG_STATUS, 0);
        dev.write_reg(REG_STATUS, STATUS_ACK | STATUS_DRIVER);

        // 2. 协商特性：仅接受必需的 VIRTIO_F_VERSION_1 (bit 32)
        dev.write_reg(REG_DRIVER_FEATURES_SEL, 0);
        dev.write_reg(REG_DRIVER_FEATURES, 0);
        dev.write_reg(REG_DRIVER_FEATURES_SEL, 1);
        dev.write_reg(REG_DRIVER_FEATURES, 1);

        dev.write_reg(REG_STATUS, STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK);
        if (dev.read_reg(REG_STATUS) & STATUS_FEATURES_OK) == 0 {
            return Err("VirtIO-blk rejected feature negotiation");
        }

        // 3. 配置 Split Virtqueue 0
        dev.write_reg(REG_QUEUE_SEL, 0);
        let max_num = dev.read_reg(REG_QUEUE_NUM_MAX) as usize;
        if max_num < QUEUE_SIZE {
            return Err("VirtQueue too small");
        }
        dev.write_reg(REG_QUEUE_NUM, QUEUE_SIZE as u32);

        let desc_pa = queue_pa as u64;
        let avail_pa = (queue_pa + 0x100) as u64;
        let used_pa = (queue_pa + 0x800) as u64;

        dev.write_reg(REG_QUEUE_DESC_LOW, desc_pa as u32);
        dev.write_reg(REG_QUEUE_DESC_HIGH, (desc_pa >> 32) as u32);
        dev.write_reg(REG_QUEUE_DRIVER_LOW, avail_pa as u32);
        dev.write_reg(REG_QUEUE_DRIVER_HIGH, (avail_pa >> 32) as u32);
        dev.write_reg(REG_QUEUE_DEVICE_LOW, used_pa as u32);
        dev.write_reg(REG_QUEUE_DEVICE_HIGH, (used_pa >> 32) as u32);
        dev.write_reg(REG_QUEUE_READY, 1);

        // 4. 告知设备驱动已就绪并读取磁盘容量（扇区数）
        dev.write_reg(
            REG_STATUS,
            STATUS_ACK | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );

        let cap_lo = dev.read_reg(REG_CONFIG) as u64;
        let cap_hi = dev.read_reg(REG_CONFIG + 4) as u64;
        dev.capacity_sectors = cap_lo | (cap_hi << 32);

        Ok(dev)
    }

    pub fn base_addr(&self) -> usize {
        self.base
    }

    fn do_io_raw(
        &mut self,
        start_sector: u64,
        is_write: bool,
        buf_ptr: *mut u8,
        len: usize,
    ) -> Result<(), &'static str> {
        if len == 0 || len > MAX_IO_BYTES || (len % SECTOR_SIZE) != 0 {
            return Err("Invalid I/O length (must be 512..=4096, multiple of 512)");
        }
        let num_sectors = (len / SECTOR_SIZE) as u64;
        if start_sector
            .checked_add(num_sectors)
            .is_none_or(|end| end > self.capacity_sectors)
        {
            return Err("Sector out of range");
        }

        let hdr_pa = self.meta_pa;
        let status_pa = self.meta_pa + 0x100;
        let data_pa = self.data_pa;

        unsafe {
            (hdr_pa as *mut VirtioBlkReqHeader).write_volatile(VirtioBlkReqHeader {
                req_type: if is_write { VIRTIO_BLK_T_OUT } else { VIRTIO_BLK_T_IN },
                reserved: 0,
                sector: start_sector,
            });
            if is_write {
                core::ptr::copy_nonoverlapping(buf_ptr as *const u8, data_pa as *mut u8, len);
            }
            (status_pa as *mut u8).write_volatile(0xFF);

            let descs = self.queue_pa as *mut VirtqDesc;
            descs.add(0).write_volatile(VirtqDesc {
                addr: hdr_pa as u64,
                len: core::mem::size_of::<VirtioBlkReqHeader>() as u32,
                flags: VIRTQ_DESC_F_NEXT,
                next: 1,
            });
            descs.add(1).write_volatile(VirtqDesc {
                addr: data_pa as u64,
                len: len as u32,
                flags: VIRTQ_DESC_F_NEXT | if is_write { 0 } else { VIRTQ_DESC_F_WRITE },
                next: 2,
            });
            descs.add(2).write_volatile(VirtqDesc {
                addr: status_pa as u64,
                len: 1,
                flags: VIRTQ_DESC_F_WRITE,
                next: 0,
            });

            let avail = (self.queue_pa + 0x100) as *mut VirtqAvail;
            let slot = (self.avail_idx as usize) % QUEUE_SIZE;
            core::ptr::write_volatile(&mut (*avail).ring[slot], 0);
            fence(Ordering::SeqCst);
            self.avail_idx = self.avail_idx.wrapping_add(1);
            core::ptr::write_volatile(&mut (*avail).idx, self.avail_idx);
            fence(Ordering::SeqCst);
        }

        self.write_reg(REG_QUEUE_NOTIFY, 0);

        let used = (self.queue_pa + 0x800) as *const VirtqUsed;
        while unsafe { core::ptr::read_volatile(&(*used).idx) } == self.last_used_idx {
            core::hint::spin_loop();
        }
        fence(Ordering::SeqCst);
        self.last_used_idx = self.last_used_idx.wrapping_add(1);

        let isr = self.read_reg(REG_INTERRUPT_STATUS);
        if isr != 0 {
            self.write_reg(REG_INTERRUPT_ACK, isr);
        }

        let status = unsafe { (status_pa as *const u8).read_volatile() };
        if status != 0 {
            return Err("VirtIO-blk I/O error");
        }

        if !is_write {
            unsafe {
                core::ptr::copy_nonoverlapping(data_pa as *const u8, buf_ptr, len);
            }
        }
        Ok(())
    }
}

impl BlockDevice for VirtioBlk {
    fn capacity_sectors(&self) -> u64 {
        self.capacity_sectors
    }

    fn read_sector(&mut self, sector: u64, buf: &mut [u8; SECTOR_SIZE]) -> Result<(), &'static str> {
        self.do_io_raw(sector, false, buf.as_mut_ptr(), SECTOR_SIZE)
    }

    fn write_sector(&mut self, sector: u64, buf: &[u8; SECTOR_SIZE]) -> Result<(), &'static str> {
        self.do_io_raw(sector, true, buf.as_ptr() as *mut u8, SECTOR_SIZE)
    }

    fn read_sectors(&mut self, start_sector: u64, buf: &mut [u8]) -> Result<(), &'static str> {
        self.do_io_raw(start_sector, false, buf.as_mut_ptr(), buf.len())
    }

    fn write_sectors(&mut self, start_sector: u64, buf: &[u8]) -> Result<(), &'static str> {
        self.do_io_raw(start_sector, true, buf.as_ptr() as *mut u8, buf.len())
    }
}