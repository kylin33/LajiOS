use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

const BLOCK_SIZE: usize = 4096;
const BITMAP_BLK: u32 = 1;
const INODE_START_BLK: u32 = 2;
const INODE_BLOCKS: u32 = 2;
const DATA_START_BLK: u32 = INODE_START_BLK + INODE_BLOCKS; // 4

const INODE_SIZE: usize = 64;
const MAX_INODES: usize = (INODE_BLOCKS as usize * BLOCK_SIZE) / INODE_SIZE; // 128
const DIRENT_SIZE: usize = 64;
const DIRENTS_PER_BLOCK: usize = BLOCK_SIZE / DIRENT_SIZE; // 64
const DIRECT_BLOCKS: usize = 12;
const INDIRECT_PTRS: usize = BLOCK_SIZE / 4; // 1024
const MAX_FILE_BLOCKS: usize = DIRECT_BLOCKS + INDIRECT_PTRS;
const MAX_DISK_BLOCKS: usize = BLOCK_SIZE * 8;

const KIND_FILE: u8 = 1;
const KIND_DIR: u8 = 2;
const MAGIC: &[u8; 8] = b"LAJIFS03";

fn set_bit(bitmap: &mut [u8], blk: u32) {
    let idx = blk as usize;
    bitmap[idx / 8] |= 1 << (idx % 8);
}

fn encode_inode(
    table: &mut [u8],
    inode_id: usize,
    kind: u8,
    size: u32,
    direct: &[u32; DIRECT_BLOCKS],
    indirect: u32,
) {
    let off = inode_id * INODE_SIZE;
    table[off] = kind;
    table[off + 4..off + 8].copy_from_slice(&size.to_le_bytes());
    for (i, &b) in direct.iter().enumerate() {
        let p = off + 8 + i * 4;
        table[p..p + 4].copy_from_slice(&b.to_le_bytes());
    }
    table[off + 56..off + 60].copy_from_slice(&indirect.to_le_bytes());
}

fn encode_dirent(out: &mut [u8], inode_id: u32, kind: u8, name: &str) {
    out.fill(0);
    out[0] = 1; // used
    out[1] = kind;
    out[4..8].copy_from_slice(&inode_id.to_le_bytes());
    let bytes = name.as_bytes();
    out[8..8 + bytes.len()].copy_from_slice(bytes);
}

pub fn build_disk_image(out_path: &Path, entries: &[(&str, PathBuf)]) -> Result<(), String> {
    build_disk_image_sized(out_path, entries, 1024, 2048)
}

pub fn build_disk_image_sized(
    out_path: &Path,
    entries: &[(&str, PathBuf)],
    extra_free_blocks: u32,
    min_total_blocks: u32,
) -> Result<(), String> {
    // Inode 0 保留给根目录
    if entries.len() + 1 > MAX_INODES {
        return Err(format!("Too many files (max {})", MAX_INODES - 1));
    }

    let mut bitmap = vec![0u8; BLOCK_SIZE];
    let mut inode_table = vec![0u8; INODE_BLOCKS as usize * BLOCK_SIZE];
    let mut data_blocks: Vec<[u8; BLOCK_SIZE]> = Vec::new();

    for b in 0..DATA_START_BLK {
        set_bit(&mut bitmap, b);
    }

    let mut next_block = DATA_START_BLK;

    // 1. 为根目录 (Inode 0) 预分配所需目录项块
    let root_dir_blocks = entries.len().div_ceil(DIRENTS_PER_BLOCK).max(1);
    if root_dir_blocks > DIRECT_BLOCKS {
        return Err("Too many root directory entries for direct blocks".to_string());
    }
    let mut root_direct = [0u32; DIRECT_BLOCKS];
    for i in 0..root_dir_blocks {
        let blk = next_block;
        next_block += 1;
        set_bit(&mut bitmap, blk);
        root_direct[i] = blk;
        data_blocks.push([0u8; BLOCK_SIZE]);
    }

    // 2. 打包每个文件到 Inode 1..N，并登记到根目录数据块
    for (idx, (name, host_path)) in entries.iter().enumerate() {
        if name.is_empty() || name.len() > 56 || name.contains('/') {
            return Err(format!("Invalid file name '{}' (1..=56 bytes, no '/')", name));
        }

        let inode_id = idx + 1;
        let content = fs::read(host_path)
            .map_err(|e| format!("Failed to read '{}': {}", host_path.display(), e))?;
        let blocks_needed = content.len().div_ceil(BLOCK_SIZE);
        if blocks_needed > MAX_FILE_BLOCKS {
            return Err(format!("File '{}' too large ({} blocks)", name, blocks_needed));
        }

        let mut direct = [0u32; DIRECT_BLOCKS];
        let mut indirect_blk: u32 = 0;
        let mut indirect_ptrs: Vec<u32> = Vec::new();

        if blocks_needed > DIRECT_BLOCKS {
            indirect_blk = next_block;
            next_block += 1;
            set_bit(&mut bitmap, indirect_blk);
            data_blocks.push([0u8; BLOCK_SIZE]);
        }
        let indirect_vec_idx = if indirect_blk != 0 {
            Some((indirect_blk - DATA_START_BLK) as usize)
        } else {
            None
        };

        for i in 0..blocks_needed {
            let blk_id = next_block;
            next_block += 1;
            set_bit(&mut bitmap, blk_id);

            let mut blk_buf = [0u8; BLOCK_SIZE];
            let start = i * BLOCK_SIZE;
            let end = (start + BLOCK_SIZE).min(content.len());
            blk_buf[..(end - start)].copy_from_slice(&content[start..end]);
            data_blocks.push(blk_buf);

            if i < DIRECT_BLOCKS {
                direct[i] = blk_id;
            } else {
                indirect_ptrs.push(blk_id);
            }
        }

        if let Some(vec_idx) = indirect_vec_idx {
            let ind_buf = &mut data_blocks[vec_idx];
            for (i, &ptr) in indirect_ptrs.iter().enumerate() {
                ind_buf[i * 4..(i + 1) * 4].copy_from_slice(&ptr.to_le_bytes());
            }
        }

        encode_inode(
            &mut inode_table,
            inode_id,
            KIND_FILE,
            content.len() as u32,
            &direct,
            indirect_blk,
        );

        // 写入根目录对应 DirEntry 槽位
        let dir_blk_idx = idx / DIRENTS_PER_BLOCK;
        let slot = idx % DIRENTS_PER_BLOCK;
        let vec_idx = (root_direct[dir_blk_idx] - DATA_START_BLK) as usize;
        encode_dirent(
            &mut data_blocks[vec_idx][slot * DIRENT_SIZE..(slot + 1) * DIRENT_SIZE],
            inode_id as u32,
            KIND_FILE,
            name,
        );

        println!(
            "  packed {:<16} <- {} ({} bytes, {} blocks)",
            name,
            host_path.display(),
            content.len(),
            blocks_needed
        );
    }

    // 写入根目录 Inode 0
    encode_inode(
        &mut inode_table,
        0,
        KIND_DIR,
        (entries.len() * DIRENT_SIZE) as u32,
        &root_direct,
        0,
    );

    let total_blocks = (next_block + extra_free_blocks).max(min_total_blocks);
    if total_blocks as usize > MAX_DISK_BLOCKS {
        return Err("Disk image exceeds 128 MiB bitmap limit".to_string());
    }

    let mut superblock = [0u8; BLOCK_SIZE];
    superblock[0..8].copy_from_slice(MAGIC);
    superblock[8..12].copy_from_slice(&total_blocks.to_le_bytes());
    superblock[12..16].copy_from_slice(&BITMAP_BLK.to_le_bytes());
    superblock[16..20].copy_from_slice(&INODE_START_BLK.to_le_bytes());
    superblock[20..24].copy_from_slice(&INODE_BLOCKS.to_le_bytes());
    superblock[24..28].copy_from_slice(&DATA_START_BLK.to_le_bytes());

    let mut out = File::create(out_path)
        .map_err(|e| format!("Failed to create '{}': {}", out_path.display(), e))?;
    out.write_all(&superblock).map_err(|e| e.to_string())?;
    out.write_all(&bitmap).map_err(|e| e.to_string())?;
    out.write_all(&inode_table).map_err(|e| e.to_string())?;
    for blk in &data_blocks {
        out.write_all(blk).map_err(|e| e.to_string())?;
    }

    let free_blocks = total_blocks - next_block;
    let zero_block = [0u8; BLOCK_SIZE];
    for _ in 0..free_blocks {
        out.write_all(&zero_block).map_err(|e| e.to_string())?;
    }

    println!(
        "[xtask] Created {} (LajiFS v3: {} file(s), {} KiB total, {} KiB free).",
        out_path.display(),
        entries.len(),
        (total_blocks as usize * BLOCK_SIZE) / 1024,
        (free_blocks as usize * BLOCK_SIZE) / 1024
    );
    Ok(())
}