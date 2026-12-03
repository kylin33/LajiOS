use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::arch::asm;

use hal_aarch64::mmu::{
    FLAGS_USER_CODE, FLAGS_USER_DATA, FLAGS_USER_RODATA, PAGE_SIZE, PhysAddr, VirtAddr,
};

use crate::mm;

const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const EM_AARCH64: u16 = 183;
const PT_LOAD: u32 = 1;

const PF_X: u32 = 1 << 0;
const PF_W: u32 = 1 << 1;

pub struct LoadedElf {
    pub entry: usize,
    /// 记录所有映射给用户态的虚拟地址区间 [start, end)
    pub mapped_ranges: Vec<(usize, usize)>,
}

fn read_u16(buf: &[u8], off: usize) -> Result<u16, &'static str> {
    let bytes: [u8; 2] = buf
        .get(off..off + 2)
        .ok_or("ELF truncated (u16)")?
        .try_into()
        .unwrap();
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32(buf: &[u8], off: usize) -> Result<u32, &'static str> {
    let bytes: [u8; 4] = buf
        .get(off..off + 4)
        .ok_or("ELF truncated (u32)")?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64(buf: &[u8], off: usize) -> Result<u64, &'static str> {
    let bytes: [u8; 8] = buf
        .get(off..off + 8)
        .ok_or("ELF truncated (u64)")?
        .try_into()
        .unwrap();
    Ok(u64::from_le_bytes(bytes))
}

/// 解析并加载 AArch64 ELF64 二进制到用户虚拟地址空间
pub fn load(elf: &[u8]) -> Result<LoadedElf, &'static str> {
    if elf.len() < 64 || elf[0..4] != ELF_MAGIC {
        return Err("Invalid ELF magic");
    }
    if elf[4] != ELFCLASS64 || elf[5] != ELFDATA2LSB {
        return Err("Only 64-bit little-endian ELF is supported");
    }
    if read_u16(elf, 18)? != EM_AARCH64 {
        return Err("Not an AArch64 ELF binary");
    }

    let entry = read_u64(elf, 24)? as usize;
    let phoff = read_u64(elf, 32)? as usize;
    let phentsize = read_u16(elf, 54)? as usize;
    let phnum = read_u16(elf, 56)? as usize;

    let mut allocated_pages: BTreeMap<usize, PhysAddr> = BTreeMap::new();
    let mut mapped_ranges = Vec::new();

    for i in 0..phnum {
        let base = phoff + i * phentsize;
        let p_type = read_u32(elf, base)?;
        if p_type != PT_LOAD {
            continue;
        }

        let p_flags = read_u32(elf, base + 4)?;
        let p_offset = read_u64(elf, base + 8)? as usize;
        let p_vaddr = read_u64(elf, base + 16)? as usize;
        let p_filesz = read_u64(elf, base + 32)? as usize;
        let p_memsz = read_u64(elf, base + 40)? as usize;

        if p_memsz == 0 {
            continue;
        }
        if p_filesz > p_memsz || p_offset + p_filesz > elf.len() {
            return Err("Invalid PT_LOAD segment bounds");
        }

        // 依据 ELF 段权限严格执行 W^X 映射
        let mmu_flags = if (p_flags & PF_W) != 0 {
            FLAGS_USER_DATA
        } else if (p_flags & PF_X) != 0 {
            FLAGS_USER_CODE
        } else {
            FLAGS_USER_RODATA
        };

        let start_page = p_vaddr & !(PAGE_SIZE - 1);
        let end_page = (p_vaddr + p_memsz + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
        mapped_ranges.push((start_page, end_page));

        let file_end_va = p_vaddr + p_filesz;
        let mut page_va = start_page;

        while page_va < end_page {
            // 若两个段恰好共享同一页，复用已分配页帧避免覆盖
            let pa = *allocated_pages.entry(page_va).or_insert_with(|| {
                mm::frame::alloc_frame().expect("OOM allocating ELF user page")
            });

            // 拷贝本页与 [p_vaddr, p_vaddr + p_filesz) 的交集；剩余 .bss 区域已由 alloc_frame 自动清零
            let copy_start_va = page_va.max(p_vaddr);
            let copy_end_va = (page_va + PAGE_SIZE).min(file_end_va);
            if copy_start_va < copy_end_va {
                let len = copy_end_va - copy_start_va;
                let dst_off = copy_start_va - page_va;
                let src_off = p_offset + (copy_start_va - p_vaddr);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        elf.as_ptr().add(src_off),
                        (pa.as_usize() + dst_off) as *mut u8,
                        len,
                    );
                }
            }

            mm::map_page(VirtAddr::new(page_va), pa, mmu_flags);
            page_va += PAGE_SIZE;
        }
    }

    // 刷新指令缓存，确保 CPU 取到刚加载进内存的用户指令
    unsafe {
        asm!("dsb ish", "ic iallu", "dsb ish", "isb", options(nomem, nostack));
    }

    Ok(LoadedElf {
        entry,
        mapped_ranges,
    })
}