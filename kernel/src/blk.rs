use alloc::boxed::Box;
use alloc::vec::Vec;

use hal_aarch64::sync::SpinLock;
use lajios_drivers::dtb::{self};
use lajios_drivers::ramdisk::RamDisk;
use lajios_drivers::virtio_blk::{BlockDevice, SECTOR_SIZE, VirtioBlk};

use crate::kprintln;
use crate::mm::frame;

include!(concat!(env!("OUT_DIR"), "/ramdisk_embed.rs"));

unsafe extern "C" {
    static __ramdisk_start: u8;
    static __ramdisk_end: u8;
}

static ROOT_DISK: SpinLock<Option<Box<dyn BlockDevice>>> = SpinLock::new(None);

pub fn init(dtb_pa: usize) {
    let mut attached = false;

    if dtb_pa != 0 {
        match dtb::parse(dtb_pa) {
            Ok(info) => {
                if let Some((base, size)) = info.memory {
                    kprintln!(
                        "[DTB] Memory: {:#x}..{:#x} ({} MiB), CPUs={}, PSCI={:?}",
                        base,
                        base + size,
                        size / (1024 * 1024),
                        info.cpu_count,
                        info.psci_method
                    );
                }
                kprintln!("[DTB] Found {} virtio,mmio slot(s).", info.virtio_mmio.len());
                // 原 VirtioBlk::probe 循环保持不变
                for base in info.virtio_mmio {
                    if let Ok(dev) = VirtioBlk::probe(base, frame::alloc_frame) {
                        let sectors = dev.capacity_sectors();
                        kprintln!(
                            "[VIRTIO-BLK] Attached disk at {:#x} ({} sectors, {} KiB)",
                            dev.base_addr(),
                            sectors,
                            (sectors * SECTOR_SIZE as u64) / 1024
                        );
                        *ROOT_DISK.lock() = Some(Box::new(dev));
                        attached = true;
                        break;
                    }
                }
            }
            Err(e) => kprintln!("[DTB] Failed to parse DTB at {:#x}: {}", dtb_pa, e),
        }
    } else {
        kprintln!("[DTB] No DTB address provided; skipping VirtIO probe.");
    }

    if !attached {
        let start = &raw const __ramdisk_start as usize;
        let end = &raw const __ramdisk_end as usize;
        let len = end.saturating_sub(start);
        if let Some(ramdisk) = unsafe { RamDisk::from_raw_parts(start, len) } {
            let sectors = ramdisk.capacity_sectors();
            kprintln!(
                "[RAMDISK] Attached embedded ramdisk at {:#x} ({} sectors, {} KiB)",
                ramdisk.base_addr(),
                sectors,
                (sectors * SECTOR_SIZE as u64) / 1024
            );
            *ROOT_DISK.lock() = Some(Box::new(ramdisk));
        } else {
            kprintln!("[BLK] No VirtIO-blk or embedded RamDisk available.");
        }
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
const CACHE_CAPACITY: usize = 64; // 64 * 4 KiB = 256 KiB LRU 块缓存

struct CacheEntry {
    block_id: u32,
    dirty: bool,
    last_used: u64,
    data: Box<[u8; BLOCK_SIZE]>,
}

struct BlockCache {
    tick: u64,
    entries: Vec<CacheEntry>,
}

impl BlockCache {
    const fn new() -> Self {
        Self {
            tick: 0,
            entries: Vec::new(),
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn find_idx(&self, block_id: u32) -> Option<usize> {
        self.entries.iter().position(|e| e.block_id == block_id)
    }

    fn evict_lru_if_full(&mut self) -> Result<(), &'static str> {
        if self.entries.len() < CACHE_CAPACITY {
            return Ok(());
        }
        let victim_idx = self
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.last_used)
            .map(|(i, _)| i)
            .unwrap();
        let victim = self.entries.swap_remove(victim_idx);
        if victim.dirty {
            raw_write_block(victim.block_id, &*victim.data)?;
        }
        Ok(())
    }
}

static BLOCK_CACHE: SpinLock<BlockCache> = SpinLock::new(BlockCache::new());

fn raw_read_block(block_id: u32, buf: &mut [u8]) -> Result<(), &'static str> {
    let base_sector = block_id as u64 * SECTORS_PER_BLOCK as u64;
    let mut guard = ROOT_DISK.lock();
    let dev = guard.as_mut().ok_or("No block device attached")?;
    dev.read_sectors(base_sector, buf)
}

fn raw_write_block(block_id: u32, buf: &[u8]) -> Result<(), &'static str> {
    let base_sector = block_id as u64 * SECTORS_PER_BLOCK as u64;
    let mut guard = ROOT_DISK.lock();
    let dev = guard.as_mut().ok_or("No block device attached")?;
    dev.write_sectors(base_sector, buf)
}

pub fn read_block(block_id: u32, buf: &mut [u8]) -> Result<(), &'static str> {
    assert_eq!(buf.len(), BLOCK_SIZE);
    let mut cache = BLOCK_CACHE.lock();
    let now = cache.next_tick();

    if let Some(idx) = cache.find_idx(block_id) {
        cache.entries[idx].last_used = now;
        buf.copy_from_slice(&*cache.entries[idx].data);
        return Ok(());
    }

    cache.evict_lru_if_full()?;
    let mut data = Box::new([0u8; BLOCK_SIZE]);
    raw_read_block(block_id, &mut *data)?;
    buf.copy_from_slice(&*data);
    cache.entries.push(CacheEntry {
        block_id,
        dirty: false,
        last_used: now,
        data,
    });
    Ok(())
}

pub fn write_block(block_id: u32, buf: &[u8]) -> Result<(), &'static str> {
    assert_eq!(buf.len(), BLOCK_SIZE);
    let mut cache = BLOCK_CACHE.lock();
    let now = cache.next_tick();

    if let Some(idx) = cache.find_idx(block_id) {
        cache.entries[idx].last_used = now;
        cache.entries[idx].dirty = true;
        cache.entries[idx].data.copy_from_slice(buf);
        return Ok(());
    }

    cache.evict_lru_if_full()?;
    let mut data = Box::new([0u8; BLOCK_SIZE]);
    data.copy_from_slice(buf);
    cache.entries.push(CacheEntry {
        block_id,
        dirty: true,
        last_used: now,
        data,
    });
    Ok(())
}

/// 将缓存中所有脏块写回 VirtIO-blk 磁盘
pub fn sync() -> Result<(), &'static str> {
    let mut cache = BLOCK_CACHE.lock();
    for entry in &mut cache.entries {
        if entry.dirty {
            raw_write_block(entry.block_id, &*entry.data)?;
            entry.dirty = false;
        }
    }
    Ok(())
}