use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use hal_aarch64::sync::SpinLock;
use lajios_abi::SysError;

use crate::blk::{self, BLOCK_SIZE};
use crate::kprintln;
use crate::vfs::VfsNode;

const MAGIC: &[u8; 8] = b"LAJIFS03";
const INODE_SIZE: usize = 64;
const DIRENT_SIZE: usize = 64;
const DIRENTS_PER_BLOCK: usize = BLOCK_SIZE / DIRENT_SIZE;
const DIRECT_BLOCKS: usize = 12;
const INDIRECT_PTRS: usize = BLOCK_SIZE / 4; // 1024
const MAX_FILE_BLOCKS: usize = DIRECT_BLOCKS + INDIRECT_PTRS;
const ROOT_INODE: usize = 0;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InodeKind {
    Free = 0,
    File = 1,
    Dir = 2,
}

impl InodeKind {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::File,
            2 => Self::Dir,
            _ => Self::Free,
        }
    }
}

#[derive(Clone)]
struct Inode {
    kind: InodeKind,
    size: u32,
    direct: [u32; DIRECT_BLOCKS],
    indirect: u32,
}

impl Inode {
    fn empty() -> Self {
        Self {
            kind: InodeKind::Free,
            size: 0,
            direct: [0; DIRECT_BLOCKS],
            indirect: 0,
        }
    }

    fn decode(raw: &[u8]) -> Self {
        let kind = InodeKind::from_u8(raw[0]);
        let size = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let mut direct = [0u32; DIRECT_BLOCKS];
        for (i, slot) in direct.iter_mut().enumerate() {
            let p = 8 + i * 4;
            *slot = u32::from_le_bytes(raw[p..p + 4].try_into().unwrap());
        }
        let indirect = u32::from_le_bytes(raw[56..60].try_into().unwrap());
        Self {
            kind,
            size,
            direct,
            indirect,
        }
    }

    fn encode(&self, out: &mut [u8]) {
        out.fill(0);
        if self.kind == InodeKind::Free {
            return;
        }
        out[0] = self.kind as u8;
        out[4..8].copy_from_slice(&self.size.to_le_bytes());
        for (i, &b) in self.direct.iter().enumerate() {
            let p = 8 + i * 4;
            out[p..p + 4].copy_from_slice(&b.to_le_bytes());
        }
        out[56..60].copy_from_slice(&self.indirect.to_le_bytes());
    }
}

#[derive(Clone)]
struct DirEntry {
    inode_id: u32,
    kind: InodeKind,
    name: String,
}

impl DirEntry {
    fn decode(raw: &[u8]) -> Option<Self> {
        if raw[0] == 0 {
            return None;
        }
        let kind = InodeKind::from_u8(raw[1]);
        let inode_id = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let len = raw[8..64].iter().position(|&b| b == 0).unwrap_or(56);
        let name = core::str::from_utf8(&raw[8..8 + len]).ok()?.to_string();
        Some(Self {
            inode_id,
            kind,
            name,
        })
    }

    fn encode(out: &mut [u8], inode_id: u32, kind: InodeKind, name: &str) {
        out.fill(0);
        out[0] = 1;
        out[1] = kind as u8;
        out[4..8].copy_from_slice(&inode_id.to_le_bytes());
        let bytes = name.as_bytes();
        out[8..8 + bytes.len()].copy_from_slice(bytes);
    }
}

struct LajiFs {
    total_blocks: u32,
    bitmap_block: u32,
    inode_start: u32,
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

    fn alloc_inode(&mut self, kind: InodeKind) -> Result<usize, SysError> {
        let idx = self
            .inodes
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, i)| i.kind == InodeKind::Free)
            .map(|(idx, _)| idx)
            .ok_or(SysError::NoSpace)?;
        let mut inode = Inode::empty();
        inode.kind = kind;
        self.inodes[idx] = inode;
        Ok(idx)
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

    fn read_dir_entries(&self, dir_inode: usize) -> Result<Vec<DirEntry>, SysError> {
        let inode = self.inodes.get(dir_inode).ok_or(SysError::NotFound)?;
        if inode.kind != InodeKind::Dir {
            return Err(SysError::NotDir);
        }
        let mut out = Vec::new();
        let mut blk_buf = vec![0u8; BLOCK_SIZE];
        for &blk_id in &inode.direct {
            if blk_id == 0 {
                continue;
            }
            blk::read_block(blk_id, &mut blk_buf).map_err(|_| SysError::NotSupported)?;
            for i in 0..DIRENTS_PER_BLOCK {
                if let Some(ent) = DirEntry::decode(&blk_buf[i * DIRENT_SIZE..(i + 1) * DIRENT_SIZE]) {
                    out.push(ent);
                }
            }
        }
        Ok(out)
    }

    fn lookup_in_dir(&self, dir_inode: usize, name: &str) -> Result<Option<usize>, SysError> {
        let entries = self.read_dir_entries(dir_inode)?;
        Ok(entries
            .into_iter()
            .find(|e| e.name == name)
            .map(|e| e.inode_id as usize))
    }

    fn add_dir_entry(
        &mut self,
        dir_inode: usize,
        name: &str,
        child_inode: usize,
        kind: InodeKind,
    ) -> Result<(), SysError> {
        let mut blk_buf = vec![0u8; BLOCK_SIZE];
        for i in 0..DIRECT_BLOCKS {
            let blk_id = self.inodes[dir_inode].direct[i];
            if blk_id == 0 {
                let new_blk = self.alloc_block()?;
                self.inodes[dir_inode].direct[i] = new_blk;
                blk_buf.fill(0);
                DirEntry::encode(&mut blk_buf[0..DIRENT_SIZE], child_inode as u32, kind, name);
                blk::write_block(new_blk, &blk_buf).map_err(|_| SysError::NotSupported)?;
                self.inodes[dir_inode].size += DIRENT_SIZE as u32;
                return Ok(());
            }

            blk::read_block(blk_id, &mut blk_buf).map_err(|_| SysError::NotSupported)?;
            for slot in 0..DIRENTS_PER_BLOCK {
                let off = slot * DIRENT_SIZE;
                if blk_buf[off] == 0 {
                    DirEntry::encode(&mut blk_buf[off..off + DIRENT_SIZE], child_inode as u32, kind, name);
                    blk::write_block(blk_id, &blk_buf).map_err(|_| SysError::NotSupported)?;
                    self.inodes[dir_inode].size += DIRENT_SIZE as u32;
                    return Ok(());
                }
            }
        }
        Err(SysError::NoSpace)
    }

    fn remove_dir_entry(&mut self, dir_inode: usize, name: &str) -> Result<(), SysError> {
        let mut blk_buf = vec![0u8; BLOCK_SIZE];
        for i in 0..DIRECT_BLOCKS {
            let blk_id = self.inodes[dir_inode].direct[i];
            if blk_id == 0 {
                continue;
            }
            blk::read_block(blk_id, &mut blk_buf).map_err(|_| SysError::NotSupported)?;
            for slot in 0..DIRENTS_PER_BLOCK {
                let off = slot * DIRENT_SIZE;
                if let Some(ent) = DirEntry::decode(&blk_buf[off..off + DIRENT_SIZE]) {
                    if ent.name == name {
                        blk_buf[off..off + DIRENT_SIZE].fill(0);
                        blk::write_block(blk_id, &blk_buf).map_err(|_| SysError::NotSupported)?;
                        self.inodes[dir_inode].size =
                            self.inodes[dir_inode].size.saturating_sub(DIRENT_SIZE as u32);
                        return Ok(());
                    }
                }
            }
        }
        Err(SysError::NotFound)
    }

    /// 解析相对 `/disk` 的路径，返回 (父目录 inode, 目标文件名)
    fn resolve_parent<'a>(&self, rel_path: &'a str) -> Result<(usize, &'a str), SysError> {
        let trimmed = rel_path.trim_matches('/');
        if trimmed.is_empty() {
            return Err(SysError::InvalidArg);
        }
        let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return Err(SysError::InvalidArg);
        }
        for &p in &parts {
            if p.len() > 56 || p == "." || p == ".." {
                return Err(SysError::InvalidArg);
            }
        }

        let mut cur_dir = ROOT_INODE;
        for &seg in &parts[..parts.len() - 1] {
            let next = self.lookup_in_dir(cur_dir, seg)?.ok_or(SysError::NotFound)?;
            if self.inodes[next].kind != InodeKind::Dir {
                return Err(SysError::NotDir);
            }
            cur_dir = next;
        }
        Ok((cur_dir, parts[parts.len() - 1]))
    }

    fn resolve_inode(&self, rel_path: &str) -> Result<usize, SysError> {
        let trimmed = rel_path.trim_matches('/');
        if trimmed.is_empty() {
            return Ok(ROOT_INODE);
        }
        let (parent, name) = self.resolve_parent(trimmed)?;
        self.lookup_in_dir(parent, name)?.ok_or(SysError::NotFound)
    }

    fn truncate_inode(&mut self, inode_idx: usize, new_size: usize) -> Result<(), SysError> {
        if new_size > MAX_FILE_BLOCKS * BLOCK_SIZE {
            return Err(SysError::NoSpace);
        }
        let old_size = self.inodes[inode_idx].size as usize;
        if new_size < old_size {
            let keep_blocks = new_size.div_ceil(BLOCK_SIZE);

            // 释放超出 keep_blocks 的直接块
            for i in keep_blocks.min(DIRECT_BLOCKS)..DIRECT_BLOCKS {
                let blk = self.inodes[inode_idx].direct[i];
                if blk != 0 {
                    self.free_block(blk);
                    self.inodes[inode_idx].direct[i] = 0;
                }
            }

            // 释放超出 keep_blocks 的一级间接块
            let ind_blk = self.inodes[inode_idx].indirect;
            if ind_blk != 0 {
                let mut ind_buf = vec![0u8; BLOCK_SIZE];
                blk::read_block(ind_blk, &mut ind_buf).map_err(|_| SysError::NotSupported)?;
                let keep_ind = keep_blocks.saturating_sub(DIRECT_BLOCKS);
                for i in keep_ind..INDIRECT_PTRS {
                    let p = i * 4;
                    let blk = u32::from_le_bytes(ind_buf[p..p + 4].try_into().unwrap());
                    if blk != 0 {
                        self.free_block(blk);
                        ind_buf[p..p + 4].copy_from_slice(&0u32.to_le_bytes());
                    }
                }
                if keep_ind == 0 {
                    self.free_block(ind_blk);
                    self.inodes[inode_idx].indirect = 0;
                } else {
                    blk::write_block(ind_blk, &ind_buf).map_err(|_| SysError::NotSupported)?;
                }
            }

            // 清理最后一个保留块的尾部残留字节
            let tail_off = new_size % BLOCK_SIZE;
            if tail_off != 0 && keep_blocks > 0 {
                let last_logical = keep_blocks - 1;
                let phys = if last_logical < DIRECT_BLOCKS {
                    self.inodes[inode_idx].direct[last_logical]
                } else if self.inodes[inode_idx].indirect != 0 {
                    let mut ind_buf = vec![0u8; BLOCK_SIZE];
                    blk::read_block(self.inodes[inode_idx].indirect, &mut ind_buf)
                        .map_err(|_| SysError::NotSupported)?;
                    let p = (last_logical - DIRECT_BLOCKS) * 4;
                    u32::from_le_bytes(ind_buf[p..p + 4].try_into().unwrap())
                } else {
                    0
                };
                if phys != 0 {
                    let mut blk_buf = vec![0u8; BLOCK_SIZE];
                    blk::read_block(phys, &mut blk_buf).map_err(|_| SysError::NotSupported)?;
                    blk_buf[tail_off..].fill(0);
                    blk::write_block(phys, &blk_buf).map_err(|_| SysError::NotSupported)?;
                }
            }
        }

        self.inodes[inode_idx].size = new_size as u32;
        self.flush_bitmap()?;
        self.flush_inode(inode_idx)?;
        Ok(())
    }

    fn free_all_inode_blocks(&mut self, inode_idx: usize) {
        let direct = self.inodes[inode_idx].direct;
        let indirect = self.inodes[inode_idx].indirect;
        for blk in direct {
            if blk != 0 {
                self.free_block(blk);
            }
        }
        if indirect != 0 {
            let mut ind_buf = vec![0u8; BLOCK_SIZE];
            if blk::read_block(indirect, &mut ind_buf).is_ok() {
                for i in 0..INDIRECT_PTRS {
                    let blk = u32::from_le_bytes(ind_buf[i * 4..(i + 1) * 4].try_into().unwrap());
                    if blk != 0 {
                        self.free_block(blk);
                    }
                }
            }
            self.free_block(indirect);
        }
    }

    fn free_count(&self) -> u32 {
        (self.data_start..self.total_blocks)
            .filter(|&b| !self.is_allocated(b))
            .count() as u32
    }

    fn walk_files(&self, dir_inode: usize, prefix: &str, out: &mut Vec<(String, usize)>) {
        let Ok(entries) = self.read_dir_entries(dir_inode) else {
            return;
        };
        for ent in entries {
            let full = if prefix.is_empty() {
                ent.name.clone()
            } else {
                alloc::format!("{}/{}", prefix, ent.name)
            };
            let idx = ent.inode_id as usize;
            if let Some(inode) = self.inodes.get(idx) {
                if inode.kind == InodeKind::Dir {
                    out.push((alloc::format!("{}/", full), 0));
                    self.walk_files(idx, &full, out);
                } else if inode.kind == InodeKind::File {
                    out.push((full, inode.size as usize));
                }
            }
        }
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
        if inode.kind != InodeKind::File {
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
        if !fs
            .inodes
            .get(self.inode_idx)
            .is_some_and(|i| i.kind == InodeKind::File)
        {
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
            .filter(|i| i.kind == InodeKind::File)
            .map(|i| i.size as usize)
            .unwrap_or(0)
    }

    fn truncate(&self, new_size: usize) -> Result<(), SysError> {
        let mut guard = LAJIFS.lock();
        let fs = guard.as_mut().ok_or(SysError::NotFound)?;
        if !fs
            .inodes
            .get(self.inode_idx)
            .is_some_and(|i| i.kind == InodeKind::File)
        {
            return Err(SysError::NotFound);
        }
        fs.truncate_inode(self.inode_idx, new_size)?;
        blk::sync().map_err(|_| SysError::NotSupported)
    }

    fn sync(&self) -> Result<(), SysError> {
        blk::sync().map_err(|_| SysError::NotSupported)
    }
}

pub fn init() {
    let mut sb = vec![0u8; BLOCK_SIZE];
    if let Err(e) = blk::read_block(0, &mut sb) {
        kprintln!("[FS] Skip LajiFS v3 mount ({})", e);
        return;
    }
    if &sb[0..8] != MAGIC {
        kprintln!("[FS] Unsupported disk superblock (expected LAJIFS03); refusing mount.");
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

    let file_count = inodes.iter().filter(|i| i.kind == InodeKind::File).count();
    let fs = LajiFs {
        total_blocks,
        bitmap_block,
        inode_start,
        data_start,
        bitmap,
        inodes,
    };
    let free_kib = (fs.free_count() as usize * BLOCK_SIZE) / 1024;
    kprintln!(
        "[FS] Mounted LajiFS v3 (rw, hierarchical, cached) at /disk ({} file(s), {} KiB free).",
        file_count,
        free_kib
    );
    *LAJIFS.lock() = Some(fs);
}

pub fn open(rel_path: &str, create: bool) -> Result<Arc<dyn VfsNode>, SysError> {
    let mut guard = LAJIFS.lock();
    let fs = guard.as_mut().ok_or(SysError::NotFound)?;

    let (parent_idx, name) = fs.resolve_parent(rel_path)?;
    if let Some(idx) = fs.lookup_in_dir(parent_idx, name)? {
        if fs.inodes[idx].kind == InodeKind::Dir {
            return Err(SysError::IsDir);
        }
        return Ok(Arc::new(DiskFile { inode_idx: idx }));
    }

    if !create {
        return Err(SysError::NotFound);
    }

    let new_idx = fs.alloc_inode(InodeKind::File)?;
    if let Err(e) = fs.add_dir_entry(parent_idx, name, new_idx, InodeKind::File) {
        fs.inodes[new_idx] = Inode::empty();
        return Err(e);
    }
    fs.flush_bitmap()?;
    fs.flush_inode(new_idx)?;
    fs.flush_inode(parent_idx)?;
    Ok(Arc::new(DiskFile { inode_idx: new_idx }))
}

pub fn mkdir(rel_path: &str) -> Result<(), SysError> {
    let mut guard = LAJIFS.lock();
    let fs = guard.as_mut().ok_or(SysError::NotFound)?;

    let (parent_idx, name) = fs.resolve_parent(rel_path)?;
    if fs.lookup_in_dir(parent_idx, name)?.is_some() {
        return Err(SysError::AlreadyExists);
    }

    let new_idx = fs.alloc_inode(InodeKind::Dir)?;
    if let Err(e) = fs.add_dir_entry(parent_idx, name, new_idx, InodeKind::Dir) {
        fs.inodes[new_idx] = Inode::empty();
        return Err(e);
    }
    fs.flush_bitmap()?;
    fs.flush_inode(new_idx)?;
    fs.flush_inode(parent_idx)?;
    blk::sync().map_err(|_| SysError::NotSupported)
}

pub fn remove(rel_path: &str) -> Result<(), SysError> {
    let mut guard = LAJIFS.lock();
    let fs = guard.as_mut().ok_or(SysError::NotFound)?;

    let (parent_idx, name) = fs.resolve_parent(rel_path)?;
    let idx = fs.lookup_in_dir(parent_idx, name)?.ok_or(SysError::NotFound)?;
    if idx == ROOT_INODE {
        return Err(SysError::PermissionDenied);
    }
    if fs.inodes[idx].kind == InodeKind::Dir && !fs.read_dir_entries(idx)?.is_empty() {
        return Err(SysError::NotEmpty);
    }

    fs.remove_dir_entry(parent_idx, name)?;
    fs.free_all_inode_blocks(idx);
    fs.inodes[idx] = Inode::empty();
    fs.flush_bitmap()?;
    fs.flush_inode(idx)?;
    fs.flush_inode(parent_idx)?;
    blk::sync().map_err(|_| SysError::NotSupported)
}

pub fn sync() -> Result<(), SysError> {
    blk::sync().map_err(|_| SysError::NotSupported)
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
    let mut out = Vec::new();
    fs.walk_files(ROOT_INODE, "", &mut out);
    out
}

/// 供 M6.3 `ReadDir` / `Stat` 使用：列出指定 `/disk` 目录的直接子项 (name, is_dir, size)
#[allow(dead_code)]
pub fn list_dir(rel_path: &str) -> Result<Vec<(String, bool, usize)>, SysError> {
    let guard = LAJIFS.lock();
    let fs = guard.as_ref().ok_or(SysError::NotFound)?;
    let dir_idx = fs.resolve_inode(rel_path)?;
    let entries = fs.read_dir_entries(dir_idx)?;
    Ok(entries
        .into_iter()
        .filter_map(|e| {
            let inode = fs.inodes.get(e.inode_id as usize)?;
            Some((e.name, inode.kind == InodeKind::Dir, inode.size as usize))
        })
        .collect())
}

/// 供 M6.3 `Stat` 使用：返回 (is_dir, size)
#[allow(dead_code)]
pub fn stat(rel_path: &str) -> Result<(bool, usize), SysError> {
    let guard = LAJIFS.lock();
    let fs = guard.as_ref().ok_or(SysError::NotFound)?;
    let idx = fs.resolve_inode(rel_path)?;
    let inode = &fs.inodes[idx];
    Ok((inode.kind == InodeKind::Dir, inode.size as usize))
}