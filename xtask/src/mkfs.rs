use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

const BLOCK_SIZE: usize = 4096;
const SUPERBLOCK_BLK: u32 = 0;
const BITMAP_BLK: u32 = 1;
const INODE_START_BLK: u32 = 2;
const INODE_BLOCKS: u32 = 2;
const DATA_START_BLK: u32 = INODE_START_BLK + INODE_BLOCKS; // 4

const INODE_SIZE: usize = 128;
const MAX_FILES: usize = (INODE_BLOCKS as usize * BLOCK_SIZE) / INODE_SIZE; // 64
const DIRECT_BLOCKS: usize = 12;
const INDIRECT_PTRS: usize = BLOCK_SIZE / 4; // 1024
const MAX_FILE_BLOCKS: usize = DIRECT_BLOCKS + INDIRECT_PTRS;
const MAX_DISK_BLOCKS: usize = BLOCK_SIZE * 8; // 32768 blocks = 128 MiB
const MAGIC: &[u8; 8] = b"LAJIFS02";

fn set_bit(bitmap: &mut [u8], blk: u32) {
    let idx = blk as usize;
    bitmap[idx / 8] |= 1 << (idx % 8);
}

pub fn build_disk_image(out_path: &Path, entries: &[(&str, PathBuf)]) -> Result<(), String> {
    if entries.len() > MAX_FILES {
        return Err(format!("Too many files (max {})", MAX_FILES));
    }

    let mut bitmap = vec![0u8; BLOCK_SIZE];
    let mut inode_table = vec![0u8; INODE_BLOCKS as usize * BLOCK_SIZE];
    let mut data_blocks: Vec<[u8; BLOCK_SIZE]> = Vec::new();

    // 标记元数据块 0..DATA_START_BLK 为已占用
    for b in 0..DATA_START_BLK {
        set_bit(&mut bitmap, b);
    }

    let mut next_block = DATA_START_BLK;

    for (idx, (name, host_path)) in entries.iter().enumerate() {
        if name.is_empty() || name.len() > 64 || name.contains('/') {
            return Err(format!("Invalid file name '{}' (1..=64 bytes, no '/')", name));
        }

        let content = fs::read(host_path)
            .map_err(|e| format!("Failed to read '{}': {}", host_path.display(), e))?;
        let blocks_needed = content.len().div_ceil(BLOCK_SIZE);
        if blocks_needed > MAX_FILE_BLOCKS {
            return Err(format!("File '{}' too large ({} blocks)", name, blocks_needed));
        }

        let mut direct = [0u32; DIRECT_BLOCKS];
        let mut indirect_blk: u32 = 0;
        let mut indirect_ptrs: Vec<u32> = Vec::new();

        // 若超过 12 个直接块，先分配 1 个一级间接索引块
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

        // 依次分配数据块并拷贝内容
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

        // 回填间接索引块内容
        if let Some(vec_idx) = indirect_vec_idx {
            let ind_buf = &mut data_blocks[vec_idx];
            for (i, &ptr) in indirect_ptrs.iter().enumerate() {
                ind_buf[i * 4..(i + 1) * 4].copy_from_slice(&ptr.to_le_bytes());
            }
        }

        // 写入 128 字节 Inode
        let off = idx * INODE_SIZE;
        inode_table[off..off + name.len()].copy_from_slice(name.as_bytes());
        inode_table[off + 64..off + 68].copy_from_slice(&1u32.to_le_bytes()); // used = 1
        inode_table[off + 68..off + 72].copy_from_slice(&(content.len() as u32).to_le_bytes());
        for (i, &b) in direct.iter().enumerate() {
            let p = off + 72 + i * 4;
            inode_table[p..p + 4].copy_from_slice(&b.to_le_bytes());
        }
        inode_table[off + 120..off + 124].copy_from_slice(&indirect_blk.to_le_bytes());

        println!(
            "  packed {:<16} <- {} ({} bytes, {} blocks)",
            name,
            host_path.display(),
            content.len(),
            blocks_needed
        );
    }

    // 额外预留 1024 个空闲块 (4 MiB) 供运行期写入
    let total_blocks = (next_block + 1024).max(2048);
    if total_blocks as usize > MAX_DISK_BLOCKS {
        return Err("Disk image exceeds 128 MiB bitmap limit".to_string());
    }

    // 构造 Superblock (Block 0)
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
        "[xtask] Created {} (LajiFS v2: {} file(s), {} KiB total, {} KiB free).",
        out_path.display(),
        entries.len(),
        (total_blocks as usize * BLOCK_SIZE) / 1024,
        (free_blocks as usize * BLOCK_SIZE) / 1024
    );
    Ok(())
}