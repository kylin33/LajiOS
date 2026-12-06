use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::process;

const SECTOR_SIZE: usize = 512;
const DIR_START_SECTOR: usize = 1;
const DIR_SECTORS: usize = 8;
const DATA_START_SECTOR: usize = DIR_START_SECTOR + DIR_SECTORS; // 9
const MAX_FILES: usize = (DIR_SECTORS * SECTOR_SIZE) / 64; // 64
const MAGIC: &[u8; 8] = b"LAJIFS01";

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: mkfs <output.img> <name=host_file> [...]");
        process::exit(1);
    }

    let out_path = &args[1];
    let entries_args = &args[2..];
    if entries_args.len() > MAX_FILES {
        eprintln!("Too many files (max {})", MAX_FILES);
        process::exit(1);
    }

    let mut dir_buf = vec![0u8; DIR_SECTORS * SECTOR_SIZE];
    let mut data_buf: Vec<u8> = Vec::new();
    let mut next_sector = DATA_START_SECTOR as u32;

    for (idx, spec) in entries_args.iter().enumerate() {
        let Some((name, host_path)) = spec.split_once('=') else {
            eprintln!("Invalid spec '{}', expected name=path", spec);
            process::exit(1);
        };
        if name.is_empty() || name.len() > 48 {
            eprintln!("Invalid file name '{}' (1..=48 bytes)", name);
            process::exit(1);
        }

        let content = fs::read(host_path).unwrap_or_else(|e| {
            eprintln!("Failed to read '{}': {}", host_path, e);
            process::exit(1);
        });
        let size = content.len() as u32;
        let sectors = (content.len() + SECTOR_SIZE - 1) / SECTOR_SIZE;

        // 写入 64 字节 DirEntry
        let off = idx * 64;
        dir_buf[off..off + name.len()].copy_from_slice(name.as_bytes());
        dir_buf[off + 48..off + 52].copy_from_slice(&next_sector.to_le_bytes());
        dir_buf[off + 52..off + 56].copy_from_slice(&size.to_le_bytes());

        // 追加文件数据并按 512 字节补零对齐
        data_buf.extend_from_slice(&content);
        let pad = sectors * SECTOR_SIZE - content.len();
        data_buf.resize(data_buf.len() + pad, 0);

        println!(
            "  packed {:<16} <- {} ({} bytes, sector {}..{})",
            name,
            host_path,
            size,
            next_sector,
            next_sector + sectors as u32
        );
        next_sector += sectors as u32;
    }

    // 写入 Sector 0 Superblock
    let mut superblock = [0u8; SECTOR_SIZE];
    superblock[0..8].copy_from_slice(MAGIC);
    superblock[8..12].copy_from_slice(&(entries_args.len() as u32).to_le_bytes());
    superblock[12..16].copy_from_slice(&(DATA_START_SECTOR as u32).to_le_bytes());

    let mut out = File::create(out_path).expect("Failed to create output image");
    out.write_all(&superblock).unwrap();
    out.write_all(&dir_buf).unwrap();
    out.write_all(&data_buf).unwrap();

    // 确保镜像至少 4 MiB，方便 QEMU 挂载
    let written = SECTOR_SIZE + dir_buf.len() + data_buf.len();
    let min_size = 4 * 1024 * 1024;
    if written < min_size {
        out.write_all(&vec![0u8; min_size - written]).unwrap();
    }

    println!("Created {} ({} file(s), {} KiB).", out_path, entries_args.len(), written.max(min_size) / 1024);
}