use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

const SECTOR_SIZE: usize = 512;
const DIR_START_SECTOR: usize = 1;
const DIR_SECTORS: usize = 8;
const DATA_START_SECTOR: usize = DIR_START_SECTOR + DIR_SECTORS; // 9
const MAX_FILES: usize = (DIR_SECTORS * SECTOR_SIZE) / 64; // 64
const MAGIC: &[u8; 8] = b"LAJIFS01";

pub fn build_disk_image(out_path: &Path, entries: &[(&str, PathBuf)]) -> Result<(), String> {
    if entries.len() > MAX_FILES {
        return Err(format!("Too many files (max {})", MAX_FILES));
    }

    let mut dir_buf = vec![0u8; DIR_SECTORS * SECTOR_SIZE];
    let mut data_buf: Vec<u8> = Vec::new();
    let mut next_sector = DATA_START_SECTOR as u32;

    for (idx, (name, host_path)) in entries.iter().enumerate() {
        if name.is_empty() || name.len() > 48 {
            return Err(format!("Invalid file name '{}' (1..=48 bytes)", name));
        }

        let content = fs::read(host_path)
            .map_err(|e| format!("Failed to read '{}': {}", host_path.display(), e))?;
        let size = content.len() as u32;
        let sectors = content.len().div_ceil(SECTOR_SIZE);

        let off = idx * 64;
        dir_buf[off..off + name.len()].copy_from_slice(name.as_bytes());
        dir_buf[off + 48..off + 52].copy_from_slice(&next_sector.to_le_bytes());
        dir_buf[off + 52..off + 56].copy_from_slice(&size.to_le_bytes());

        data_buf.extend_from_slice(&content);
        let pad = sectors * SECTOR_SIZE - content.len();
        data_buf.resize(data_buf.len() + pad, 0);

        println!(
            "  packed {:<16} <- {} ({} bytes, sector {}..{})",
            name,
            host_path.display(),
            size,
            next_sector,
            next_sector + sectors as u32
        );
        next_sector += sectors as u32;
    }

    let mut superblock = [0u8; SECTOR_SIZE];
    superblock[0..8].copy_from_slice(MAGIC);
    superblock[8..12].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    superblock[12..16].copy_from_slice(&(DATA_START_SECTOR as u32).to_le_bytes());

    let mut out = File::create(out_path)
        .map_err(|e| format!("Failed to create '{}': {}", out_path.display(), e))?;
    out.write_all(&superblock).map_err(|e| e.to_string())?;
    out.write_all(&dir_buf).map_err(|e| e.to_string())?;
    out.write_all(&data_buf).map_err(|e| e.to_string())?;

    let written = SECTOR_SIZE + dir_buf.len() + data_buf.len();
    let min_size = 4 * 1024 * 1024;
    if written < min_size {
        out.write_all(&vec![0u8; min_size - written])
            .map_err(|e| e.to_string())?;
    }

    println!(
        "[xtask] Created {} ({} file(s), {} KiB).",
        out_path.display(),
        entries.len(),
        written.max(min_size) / 1024
    );
    Ok(())
}