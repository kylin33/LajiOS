use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use hal_aarch64::sync::SpinLock;
use lajios_abi::SysError;

use crate::blk::{self, BLOCK_SIZE};
use crate::kprintln;
use crate::vfs::VfsNode;

const MAGIC: &[u8; 8] = b"LAJIFS02";
const INODE_SIZE: usize = 128;
const DIRECT_BLOCKS: usize = 12;
const INDIRECT_PTRS: usize = BLOCK_SIZE / 4; // 1024
const MAX_FILE_BLOCKS: usize = DIRECT_BLOCKS + INDIRECT_PTRS;

#[derive(Clone)]
struct Inode {
    name: String,
    used: bool,
    size: u32,
    direct: [u32; DIRECT_BLOCKS],
    indirect: u32,
}

impl Inode {
    fn empty() -> Self {
        Self {
            name: String::new(),
            used: false,
            size: 0,
            direct: [0; DIRECT_BLOCKS],
            indirect: 0,
        }
    }

    fn decode(raw: &[u8]) -> Self {
        let used = u32::from_le_bytes(raw[64..68].try_into().unwrap()) != 0;
        let name_len = raw[0..64].iter().position(|&b| b == 0).unwrap_or(64);
        let name = if used {
            core::str::from_utf8(&raw[..name_len])
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        };
        let size = u32::from_le_bytes(raw[68..72].try_into().unwrap());
        let mut direct = [0u32; DIRECT_BLOCKS];
        for (i, slot) in direct.iter_mut().enumerate() {
            let p = 72 + i * 4;
            *slot = u32::from_le_bytes(raw[p..p + 4].try_into().unwrap());
        }
        let indirect = u32::from_le_bytes(raw[120..124].try_into().unwrap());
        Self {
            name,
            used,
            size,
            direct,
            indirect,
        }
    }

    fn encode(&self, out: &mut [u8]) {
        out.fill(0);
        if !self.used {
            return;
        }
        let bytes = self.name.as_bytes();
        let len = bytes.len().min(64);
        out[..len].copy_from_slice(&bytes[..len]);
        out[64..68].copy_from_slice(&1u32.to_le_bytes());
        out[68..72].copy_from_slice(&self.size.to_le_bytes());
        for (i, &b) in self.direct.iter().enumerate() {
            let p = 72 + i * 4;
            out[p..p + 4].copy_from_slice(&b.to_le_bytes());
        }
        out[120..124].copy_from_slice(&self.indirect.to_le_bytes());
    }
}

struct LajiFs {
    total_blocks: u32,
    bitmap_block: u32,
    inode_start: u32,
    inode_blocks: u32,
    data_start: u32,
    bitmap: Vec<u8>,
    inodes: Vec<Inode>,
}

impl LajiFs {
    fn is_allocated(&self, blk: u32) -> bool {
        let idx = blk as usize;
        (self.bitmap[idx / 8] & (1 << (idx % 8))) != 0
    }

    fn set_bit(&mut self, blk: u32, used: bool) {
        let idx = blk as usize;
        if used {
            self.bitmap[idx / 8] |= 1 << (idx % 8);
        } else {
            self.bitmap[idx / 8] &= !(1 << (idx % 8));
        }
    }

    fn flush_bitmap(&self) -> Result<(), SysError> {
        blk::write_block(self.bitmap_block, &self.bitmap).map_err(|_| SysError::NotSupported)
    }

    fn flush_inode(&self, inode_idx: usize) -> Result<(), SysError> {
        let per_blk = BLOCK_SIZE / INODE_SIZE;
        let blk_offset = (inode_idx / per_blk) as u32;
        let start_idx = (inode_idx / per_blk) * per_blk;
        let mut buf = vec![0u8; BLOCK_SIZE];
        for i in 0..per_blk {
            if let Some(inode) = self.inodes.get(start_idx + i) {
                inode.encode(&mut buf[i * INODE_SIZE..(i + 1) * INODE_SIZE]);
            }
        }
        blk::write_block(self.inode_start + blk_offset, &buf).map_err(|_| SysError::NotSupported)
    }

    fn alloc_block(&mut self) -> Result<u32, SysError> {
        for blk in self.data_start..self.total_blocks {
            if !self.is_allocated(blk) {
                self.set_bit(blk, true);
                let zero = vec![0u8; BLOCK_SIZE];
                blk::write_block(blk, &zero).map_err(|_| SysError::NotSupported)?;
                return Ok(blk);
            }
        }
        Err(SysError::NoSpace)
    }

    fn free_block(&mut self, blk: u32) {
        if blk >= self.data_start && blk < self.total_blocks {
            self.set_bit(blk, false);
        }
    }

    #[allow(dead_code)]
    fn get_block(&self, inode_idx: usize, logical_blk: usize) -> Result<u32, SysError> {
        let inode = &self.inodes[inode_idx];
        if logical_blk < DIRECT_BLOCKS {
            return Ok(inode.direct[logical_blk]);
        }
        let ind_idx = logical_blk - DIRECT_BLOCKS;
        if ind_idx >= INDIRECT_PTRS || inode.indirect == 0 {
            return Ok(0);
        }
        let mut ind_buf = vec![0u8; BLOCK_SIZE];
        blk::read_block(inode.indirect, &mut ind_buf).map_err(|_| SysError::NotSupported)?;
        let p = ind_idx * 4;
        Ok(u32::from_le_bytes(ind_buf[p..p + 4].try_into().unwrap()))
    }

    fn get_or_alloc_block(&mut self, inode_idx: usize, logical_blk: usize) -> Result<u32, SysError> {
        if logical_blk >= MAX_FILE_BLOCKS {
            return Err(SysError::NoSpace);
        }
        if logical_blk < DIRECT_BLOCKS {
            let cur = self.inodes[inode_idx].direct[logical_blk];
            if cur != 0 {
                return Ok(cur);
            }
            let new_blk = self.alloc_block()?;
            self.inodes[inode_idx].direct[logical_blk] = new_blk;
            return Ok(new_blk);
        }

        let ind_idx = logical_blk - DIRECT_BLOCKS;
        if self.inodes[inode_idx].indirect == 0 {
            let ind_blk = self.alloc_block()?;
            self.inodes[inode_idx].indirect = ind_blk;
        }
        let ind_blk = self.inodes[inode_idx].indirect;

        let mut ind_buf = vec![0u8; BLOCK_SIZE];
        blk::read_block(ind_blk, &mut ind_buf).map_err(|_| SysError::NotSupported)?;
        let p = ind_idx * 4;
        let cur = u32::from_le_bytes(ind_buf[p..p + 4].try_into().unwrap());
        if cur != 0 {
            return Ok(cur);
        }

        let new_blk = self.alloc_block()?;
        ind_buf[p..p + 4].copy_from_slice(&new_blk.to_le_bytes());
        blk::write_block(ind_blk, &ind_buf).map_err(|_| SysError::NotSupported)?;
        Ok(new_blk)
    }

    fn free_count(&self) -> u32 {
        (self.data_start..self.total_blocks)
            .filter(|&b| !self.is_allocated(b))
            .count() as u32
    }
}

static LAJIFS: SpinLock<Option<LajiFs>> = SpinLock::new(None);

pub struct DiskFile {
    inode_idx: usize,
}

impl VfsNode for DiskFile {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, SysError> {
        if buf.is_empty() {
            return Ok(0);
        }
        let guard = LAJIFS.lock();
        let fs = guard.as_ref().ok_or(SysError::NotFound)?;
        let inode = fs.inodes.get(self.inode_idx).ok_or(SysError::NotFound)?;
        if !inode.used {
            return Err(SysError::NotFound);
        }

        let size = inode.size as usize;
        if offset >= size {
            return Ok(0);
        }

        let to_read = (size - offset).min(buf.len());
        let mut copied = 0;
        let mut blk_buf = vec![0u8; BLOCK_SIZE];
        let mut ind_cache: Option<Vec<u8>> = None;

        while copied < to_read {
            let cur_off = offset + copied;
            let logical_blk = cur_off / BLOCK_SIZE;
            let in_blk_off = cur_off % BLOCK_SIZE;
            let chunk = (BLOCK_SIZE - in_blk_off).min(to_read - copied);

            let phys_blk = if logical_blk < DIRECT_BLOCKS {
                inode.direct[logical_blk]
            } else {
                let ind_idx = logical_blk - DIRECT_BLOCKS;
                if ind_idx >= INDIRECT_PTRS || inode.indirect == 0 {
                    0
                } else {
                    if ind_cache.is_none() {
                        let mut tmp = vec![0u8; BLOCK_SIZE];
                        blk::read_block(inode.indirect, &mut tmp)
                            .map_err(|_| SysError::NotSupported)?;
                        ind_cache = Some(tmp);
                    }
                    let ind_buf = ind_cache.as_ref().unwrap();
                    let p = ind_idx * 4;
                    u32::from_le_bytes(ind_buf[p..p + 4].try_into().unwrap())
                }
            };

            if phys_blk == 0 {
                buf[copied..copied + chunk].fill(0);
            } else {
                blk::read_block(phys_blk, &mut blk_buf).map_err(|_| SysError::NotSupported)?;
                buf[copied..copied + chunk]
                    .copy_from_slice(&blk_buf[in_blk_off..in_blk_off + chunk]);
            }
            copied += chunk;
        }
        Ok(copied)
    }

    fn write_at(&self, offset: usize, src: &[u8]) -> Result<usize, SysError> {
        if src.is_empty() {
            return Ok(0);
        }
        let mut guard = LAJIFS.lock();
        let fs = guard.as_mut().ok_or(SysError::NotFound)?;
        if !fs.inodes.get(self.inode_idx).is_some_and(|i| i.used) {
            return Err(SysError::NotFound);
        }

        let end = offset.checked_add(src.len()).ok_or(SysError::NoSpace)?;
        if end > MAX_FILE_BLOCKS * BLOCK_SIZE {
            return Err(SysError::NoSpace);
        }

        let mut written = 0;
        let mut blk_buf = vec![0u8; BLOCK_SIZE];

        while written < src.len() {
            let cur_off = offset + written;
            let logical_blk = cur_off / BLOCK_SIZE;
            let in_blk_off = cur_off % BLOCK_SIZE;
            let chunk = (BLOCK_SIZE - in_blk_off).min(src.len() - written);

            let phys_blk = fs.get_or_alloc_block(self.inode_idx, logical_blk)?;
            if in_blk_off != 0 || chunk < BLOCK_SIZE {
                blk::read_block(phys_blk, &mut blk_buf).map_err(|_| SysError::NotSupported)?;
            }
            blk_buf[in_blk_off..in_blk_off + chunk]
                .copy_from_slice(&src[written..written + chunk]);
            blk::write_block(phys_blk, &blk_buf).map_err(|_| SysError::NotSupported)?;
            written += chunk;
        }

        let new_size = fs.inodes[self.inode_idx].size.max(end as u32);
        fs.inodes[self.inode_idx].size = new_size;
        fs.flush_bitmap()?;
        fs.flush_inode(self.inode_idx)?;
        Ok(written)
    }

    fn size(&self) -> usize {
        LAJIFS
            .lock()
            .as_ref()
            .and_then(|fs| fs.inodes.get(self.inode_idx))
            .filter(|i| i.used)
            .map(|i| i.size as usize)
            .unwrap_or(0)
    }
}

pub fn init() {
    let mut sb = vec![0u8; BLOCK_SIZE];
    if let Err(e) = blk::read_block(0, &mut sb) {
        kprintln!("[FS] Skip LajiFS v2 mount ({})", e);
        return;
    }
    if &sb[0..8] != MAGIC {
        kprintln!("[FS] No LajiFS v2 superblock found on disk.");
        return;
    }

    let total_blocks = u32::from_le_bytes(sb[8..12].try_into().unwrap());
    let bitmap_block = u32::from_le_bytes(sb[12..16].try_into().unwrap());
    let inode_start = u32::from_le_bytes(sb[16..20].try_into().unwrap());
    let inode_blocks = u32::from_le_bytes(sb[20..24].try_into().unwrap());
    let data_start = u32::from_le_bytes(sb[24..28].try_into().unwrap());

    let mut bitmap = vec![0u8; BLOCK_SIZE];
    if blk::read_block(bitmap_block, &mut bitmap).is_err() {
        kprintln!("[FS] Failed to read bitmap block");
        return;
    }

    let per_blk = BLOCK_SIZE / INODE_SIZE;
    let mut inodes = Vec::with_capacity(inode_blocks as usize * per_blk);
    let mut blk_buf = vec![0u8; BLOCK_SIZE];
    for b in 0..inode_blocks {
        if blk::read_block(inode_start + b, &mut blk_buf).is_err() {
            kprintln!("[FS] Failed to read inode block {}", b);
            return;
        }
        for i in 0..per_blk {
            inodes.push(Inode::decode(&blk_buf[i * INODE_SIZE..(i + 1) * INODE_SIZE]));
        }
    }

    let file_count = inodes.iter().filter(|i| i.used).count();
    let fs = LajiFs {
        total_blocks,
        bitmap_block,
        inode_start,
        inode_blocks,
        data_start,
        bitmap,
        inodes,
    };
    let free_kib = (fs.free_count() as usize * BLOCK_SIZE) / 1024;
    kprintln!(
        "[FS] Mounted LajiFS v2 (rw) at /disk ({} file(s), {} KiB free).",
        file_count,
        free_kib
    );
    *LAJIFS.lock() = Some(fs);
}

pub fn open(name: &str, create: bool) -> Result<Arc<dyn VfsNode>, SysError> {
    if name.is_empty() || name.len() > 64 || name.contains('/') {
        return Err(SysError::InvalidArg);
    }

    let mut guard = LAJIFS.lock();
    let fs = guard.as_mut().ok_or(SysError::NotFound)?;

    if let Some(idx) = fs.inodes.iter().position(|i| i.used && i.name == name) {
        return Ok(Arc::new(DiskFile { inode_idx: idx }));
    }

    if !create {
        return Err(SysError::NotFound);
    }

    let free_idx = fs
        .inodes
        .iter()
        .position(|i| !i.used)
        .ok_or(SysError::NoSpace)?;

    let mut inode = Inode::empty();
    inode.used = true;
    inode.name = name.to_string();
    fs.inodes[free_idx] = inode;
    fs.flush_inode(free_idx)?;

    Ok(Arc::new(DiskFile {
        inode_idx: free_idx,
    }))
}

pub fn remove(name: &str) -> Result<(), SysError> {
    let mut guard = LAJIFS.lock();
    let fs = guard.as_mut().ok_or(SysError::NotFound)?;

    let idx = fs
        .inodes
        .iter()
        .position(|i| i.used && i.name == name)
        .ok_or(SysError::NotFound)?;

    let direct = fs.inodes[idx].direct;
    let indirect = fs.inodes[idx].indirect;

    for blk in direct {
        if blk != 0 {
            fs.free_block(blk);
        }
    }
    if indirect != 0 {
        let mut ind_buf = vec![0u8; BLOCK_SIZE];
        if blk::read_block(indirect, &mut ind_buf).is_ok() {
            for i in 0..INDIRECT_PTRS {
                let blk = u32::from_le_bytes(ind_buf[i * 4..(i + 1) * 4].try_into().unwrap());
                if blk != 0 {
                    fs.free_block(blk);
                }
            }
        }
        fs.free_block(indirect);
    }

    fs.inodes[idx] = Inode::empty();
    fs.flush_bitmap()?;
    fs.flush_inode(idx)?;
    Ok(())
}

pub fn read_all(name: &str) -> Result<Vec<u8>, &'static str> {
    let node = open(name, false).map_err(|_| "File not found on /disk")?;
    let size = node.size();
    let mut out = vec![0u8; size];
    let n = node.read_at(0, &mut out).map_err(|_| "Disk read failed")?;
    out.truncate(n);
    Ok(out)
}

pub fn list_files() -> Vec<(String, usize)> {
    let guard = LAJIFS.lock();
    let Some(fs) = guard.as_ref() else {
        return Vec::new();
    };
    fs.inodes
        .iter()
        .filter(|i| i.used)
        .map(|i| (i.name.clone(), i.size as usize))
        .collect()
}