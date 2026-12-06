use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use hal_aarch64::sync::SpinLock;
use lajios_abi::SysError;
use lajios_drivers::virtio_blk::SECTOR_SIZE;

use crate::blk;
use crate::kprintln;
use crate::vfs::VfsNode;

const MAGIC: &[u8; 8] = b"LAJIFS01";
const DIR_START_SECTOR: u64 = 1;
const DIR_SECTORS: usize = 8;

#[derive(Clone)]
struct FileMeta {
    start_sector: u64,
    size: usize,
}

pub struct DiskFile {
    meta: FileMeta,
}

impl VfsNode for DiskFile {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, SysError> {
        if offset >= self.meta.size || buf.is_empty() {
            return Ok(0);
        }

        let to_read = (self.meta.size - offset).min(buf.len());
        let mut copied = 0;
        let mut sector_buf = [0u8; SECTOR_SIZE];

        while copied < to_read {
            let cur_off = offset + copied;
            let sector_idx = self.meta.start_sector + (cur_off / SECTOR_SIZE) as u64;
            let in_sector_off = cur_off % SECTOR_SIZE;
            let chunk = (SECTOR_SIZE - in_sector_off).min(to_read - copied);

            blk::read_sector(sector_idx, &mut sector_buf).map_err(|_| SysError::NotFound)?;
            buf[copied..copied + chunk]
                .copy_from_slice(&sector_buf[in_sector_off..in_sector_off + chunk]);
            copied += chunk;
        }

        Ok(copied)
    }

    fn write_at(&self, _offset: usize, _data: &[u8]) -> Result<usize, SysError> {
        Err(SysError::PermissionDenied)
    }

    fn size(&self) -> usize {
        self.meta.size
    }
}

static DISK_INDEX: SpinLock<BTreeMap<String, FileMeta>> = SpinLock::new(BTreeMap::new());

pub fn init() {
    let mut sb = [0u8; SECTOR_SIZE];
    if let Err(e) = blk::read_sector(0, &mut sb) {
        kprintln!("[FS] Skip LajiFS mount ({})", e);
        return;
    }

    if &sb[0..8] != MAGIC {
        kprintln!("[FS] No LajiFS superblock found on disk (raw disk mode).");
        return;
    }

    let file_count = u32::from_le_bytes(sb[8..12].try_into().unwrap()) as usize;
    let mut index = DISK_INDEX.lock();
    index.clear();

    let mut sector_buf = [0u8; SECTOR_SIZE];
    let mut parsed = 0;

    for s in 0..DIR_SECTORS {
        if parsed >= file_count {
            break;
        }
        if blk::read_sector(DIR_START_SECTOR + s as u64, &mut sector_buf).is_err() {
            break;
        }
        for slot in 0..(SECTOR_SIZE / 64) {
            if parsed >= file_count {
                break;
            }
            let entry = &sector_buf[slot * 64..(slot + 1) * 64];
            let name_len = entry[0..48].iter().position(|&b| b == 0).unwrap_or(48);
            if let Ok(name) = core::str::from_utf8(&entry[..name_len]) {
                let start_sector = u32::from_le_bytes(entry[48..52].try_into().unwrap()) as u64;
                let size = u32::from_le_bytes(entry[52..56].try_into().unwrap()) as usize;
                index.insert(
                    name.to_string(),
                    FileMeta {
                        start_sector,
                        size,
                    },
                );
            }
            parsed += 1;
        }
    }

    kprintln!("[FS] Mounted LajiFS at /disk ({} file(s)).", index.len());
}

pub fn open(name: &str) -> Result<Arc<dyn VfsNode>, SysError> {
    let meta = DISK_INDEX
        .lock()
        .get(name)
        .cloned()
        .ok_or(SysError::NotFound)?;
    Ok(Arc::new(DiskFile { meta }))
}

/// 将磁盘上的完整文件一次性读入内存（用于 ELF 加载）
pub fn read_all(name: &str) -> Result<Vec<u8>, &'static str> {
    let meta = DISK_INDEX
        .lock()
        .get(name)
        .cloned()
        .ok_or("File not found on /disk")?;

    let mut out = Vec::with_capacity(meta.size);
    let mut remaining = meta.size;
    let mut sector = meta.start_sector;
    let mut sector_buf = [0u8; SECTOR_SIZE];

    while remaining > 0 {
        blk::read_sector(sector, &mut sector_buf)?;
        let take = remaining.min(SECTOR_SIZE);
        out.extend_from_slice(&sector_buf[..take]);
        remaining -= take;
        sector += 1;
    }

    Ok(out)
}

pub fn list_files() -> Vec<(String, usize)> {
    DISK_INDEX
        .lock()
        .iter()
        .map(|(k, v)| (k.clone(), v.size))
        .collect()
}