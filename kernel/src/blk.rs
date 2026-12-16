use hal_aarch64::sync::SpinLock;
use lajios_drivers::dtb::{self, QEMU_VIRT_DTB_BASE};
use lajios_drivers::virtio_blk::{BlockDevice, SECTOR_SIZE, VirtioBlk};

use crate::kprintln;
use crate::mm::frame;

static ROOT_DISK: SpinLock<Option<VirtioBlk>> = SpinLock::new(None);

pub fn init() {
    match dtb::parse(QEMU_VIRT_DTB_BASE) {
        Ok(info) => {
            if let Some((base, size)) = info.memory {
                kprintln!(
                    "[DTB] Memory: {:#x}..{:#x} ({} MiB)",
                    base,
                    base + size,
                    size / (1024 * 1024)
                );
            }
            kprintln!("[DTB] Found {} virtio,mmio slot(s).", info.virtio_mmio.len());

            for base in info.virtio_mmio {
                if let Ok(dev) = VirtioBlk::probe(base, frame::alloc_frame) {
                    let sectors = dev.capacity_sectors();
                    kprintln!(
                        "[VIRTIO-BLK] Attached disk at {:#x} ({} sectors, {} KiB)",
                        dev.base_addr(),
                        sectors,
                        (sectors * SECTOR_SIZE as u64) / 1024
                    );
                    *ROOT_DISK.lock() = Some(dev);
                    break;
                }
            }
        }
        Err(e) => kprintln!("[DTB] Failed to parse DTB: {}", e),
    }
}

pub fn read_sector(sector: u64, buf: &mut [u8; SECTOR_SIZE]) -> Result<(), &'static str> {
    let mut guard = ROOT_DISK.lock();
    let dev = guard.as_mut().ok_or("No block device attached")?;
    dev.read_sector(sector, buf)
}

pub fn write_sector(sector: u64, buf: &[u8; SECTOR_SIZE]) -> Result<(), &'static str> {
    let mut guard = ROOT_DISK.lock();
    let dev = guard.as_mut().ok_or("No block device attached")?;
    dev.write_sector(sector, buf)
}

pub const BLOCK_SIZE: usize = 4096;
const SECTORS_PER_BLOCK: usize = BLOCK_SIZE / SECTOR_SIZE;

pub fn read_block(block_id: u32, buf: &mut [u8]) -> Result<(), &'static str> {
    assert_eq!(buf.len(), BLOCK_SIZE);
    let base_sector = block_id as u64 * SECTORS_PER_BLOCK as u64;
    let mut sec = [0u8; SECTOR_SIZE];
    for i in 0..SECTORS_PER_BLOCK {
        read_sector(base_sector + i as u64, &mut sec)?;
        buf[i * SECTOR_SIZE..(i + 1) * SECTOR_SIZE].copy_from_slice(&sec);
    }
    Ok(())
}

pub fn write_block(block_id: u32, buf: &[u8]) -> Result<(), &'static str> {
    assert_eq!(buf.len(), BLOCK_SIZE);
    let base_sector = block_id as u64 * SECTORS_PER_BLOCK as u64;
    let mut sec = [0u8; SECTOR_SIZE];
    for i in 0..SECTORS_PER_BLOCK {
        sec.copy_from_slice(&buf[i * SECTOR_SIZE..(i + 1) * SECTOR_SIZE]);
        write_sector(base_sector + i as u64, &sec)?;
    }
    Ok(())
}